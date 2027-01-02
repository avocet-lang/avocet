//! Thread-local free-list Deferred Drop for `avocet-rt` (Week 20, RFC-0001 §4.4).
//!
//! Dropping deeply nested heap structures (e.g., a 1,000,000-node linked list or deep tree)
//! recursively overflows the OS call stack. Instead, `avocet_drop_deferred` pushes dead objects
//! onto a thread-local worklist (`DEFERRED_FREE_LIST`) and reclaims them iteratively in **O(1)**
//! stack depth — either completely or incrementally within a per-frame node budget.

use std::cell::UnsafeCell;

use crate::alloc::{free_inline, header_ptr_const};
use crate::header::DropOutcome;

/// Type-specific child pointer scanner invoked right before freeing a deferred object.
///
/// The scanner inspects owned child pointers inside `payload_ptr` and calls
/// [`avocet_enqueue_deferred_child`] on each non-null child. Because enqueueing pushes onto
/// the thread-local free-list instead of recursing, stack depth remains strictly **O(1)**.
pub type ChildScanFn = unsafe extern "C" fn(payload_ptr: *mut u8);

#[derive(Copy, Clone)]
enum DeferredAction {
    /// Regular heap object: run optional `child_scan(payload_ptr)` and free `(size, align)`.
    Object {
        size: usize,
        align: usize,
        child_scan: Option<ChildScanFn>,
    },
    /// Generic `drop_at` list (`avocet_list_drop_with_drop_at`): run `drop_at` on each element
    /// slot, then free the list buffer and header.
    DropAtList(crate::collections::ElemDropAtFn),
}

#[derive(Copy, Clone)]
struct DeferredEntry {
    payload_ptr: *mut u8,
    action: DeferredAction,
}

/// Telemetry for thread-local deferred drop reclamation.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct DeferredDropStats {
    pub enqueued_total: u64,
    pub reclaimed_total: u64,
    pub max_queue_len: usize,
    pub pending_len: usize,
}

/// Drop-free thread-local state touched on every deferred drop fast path.
/// Kept separate from `DEFERRED_QUEUE` (`Vec`) so `thread_local! { ... = const { ... } }`
/// lowers to a direct TLS slot load with no lazy destructor registration or `LocalKey::with` call.
struct DeferredHot {
    draining: bool,
    pending: usize,
    enqueued_total: u64,
    reclaimed_total: u64,
    max_queue_len: usize,
}

thread_local! {
    static DEFERRED_HOT: UnsafeCell<DeferredHot> = const {
        UnsafeCell::new(DeferredHot {
            draining: false,
            pending: 0,
            enqueued_total: 0,
            reclaimed_total: 0,
            max_queue_len: 0,
        })
    };

    static DEFERRED_QUEUE: UnsafeCell<Vec<DeferredEntry>> = const {
        UnsafeCell::new(Vec::new())
    };
}

/// Returns current thread-local deferred drop statistics.
pub fn deferred_drop_stats() -> DeferredDropStats {
    DEFERRED_HOT.with(|cell| {
        // SAFETY: Short non-reentrant read of thread-local state.
        let s = unsafe { &*cell.get() };
        DeferredDropStats {
            enqueued_total: s.enqueued_total,
            reclaimed_total: s.reclaimed_total,
            max_queue_len: s.max_queue_len,
            pending_len: s.pending,
        }
    })
}

/// Resets thread-local deferred drop statistics (does not discard pending entries).
pub fn reset_deferred_drop_stats() {
    DEFERRED_HOT.with(|cell| {
        // SAFETY: Short non-reentrant mutation of thread-local state.
        let s = unsafe { &mut *cell.get() };
        s.enqueued_total = 0;
        s.reclaimed_total = 0;
        s.max_queue_len = 0;
    });
}

/// Returns the number of objects currently waiting in the thread-local deferred free-list.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_deferred_pending() -> usize {
    DEFERRED_HOT.with(|cell| {
        // SAFETY: Short non-reentrant read of thread-local state.
        unsafe { &*cell.get() }.pending
    })
}

/// Decrements RC of `child_ptr`; if it was the last owner, pushes it onto the thread-local
/// deferred free-list without recursing. A pinned child is parked instead (RFC-0004 rule 2)
/// and released by its final unpin.
///
/// # Safety
/// `child_ptr` must be null or a valid Avocet heap/static payload pointer matching
/// `(child_size, child_align)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_enqueue_deferred_child(
    child_ptr: *mut u8,
    child_size: usize,
    child_align: usize,
    child_scan: Option<ChildScanFn>,
) {
    if child_ptr.is_null() {
        return;
    }
    let hdr = unsafe { &*header_ptr_const(child_ptr) };
    match hdr.drop_ref_outcome() {
        DropOutcome::Alive => return,
        DropOutcome::FreeUnpinned => {}
        DropOutcome::FreeMaybePinned => {
            if hdr.is_pinned()
                && crate::pin::park_with_dtor(child_ptr, child_size, child_align, child_scan)
            {
                return;
            }
        }
    }
    push_deferred(DeferredEntry {
        payload_ptr: child_ptr,
        action: DeferredAction::Object {
            size: child_size,
            align: child_align,
            child_scan,
        },
    });
}

#[cold]
#[inline(never)]
fn push_deferred(entry: DeferredEntry) {
    let len = DEFERRED_QUEUE.with(|cell| {
        // SAFETY: Short non-reentrant mutation of thread-local queue; `Vec::push` cannot re-enter
        // Avocet destructors.
        let q = unsafe { &mut *cell.get() };
        q.push(entry);
        q.len()
    });
    DEFERRED_HOT.with(|cell| {
        let s = unsafe { &mut *cell.get() };
        s.pending = len;
        if len > s.max_queue_len {
            s.max_queue_len = len;
        }
        s.enqueued_total += 1;
    });
}

/// Drains up to `max_nodes` objects from the thread-local deferred free-list iteratively
/// in **O(1)** stack depth. Returns the number of objects freed in this call.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_drain_deferred(max_nodes: usize) -> usize {
    // Re-entrancy guard: if already inside a drain loop, return immediately so stack stays O(1).
    if max_nodes == 0 {
        return 0;
    }
    DEFERRED_HOT.with(|cell| {
        // SAFETY: `s` is dropped before `drain_pending` runs any destructor.
        {
            let s = unsafe { &mut *cell.get() };
            if s.draining || s.pending == 0 {
                return 0;
            }
            s.draining = true;
        }
        let freed = drain_pending(max_nodes);
        // SAFETY: No active borrows of `cell` remain after `drain_pending`.
        let s = unsafe { &mut *cell.get() };
        s.reclaimed_total += freed as u64;
        s.draining = false;
        freed
    })
}

/// Reclaims up to `max_nodes` queued objects. The caller holds the drain.
#[cold]
#[inline(never)]
fn drain_pending(max_nodes: usize) -> usize {
    let mut freed = 0usize;
    while freed < max_nodes {
        // SAFETY: Pop only, then release the mutable reference before running `reclaim`.
        let popped = DEFERRED_QUEUE.with(|cell| {
            let q = unsafe { &mut *cell.get() };
            q.pop().map(|entry| (entry, q.len()))
        });
        let Some((entry, remaining)) = popped else {
            break;
        };
        DEFERRED_HOT.with(|cell| {
            unsafe { &mut *cell.get() }.pending = remaining;
        });
        // SAFETY: the entry's RC reached 0, so it is uniquely owned and live until reclaimed.
        unsafe { reclaim(entry) };
        freed += 1;
    }
    freed
}

/// Scans `entry`'s children, which the scanner queues rather than releasing recursively, and
/// frees `entry`. A queued object cannot be pinned: its RC reached 0 and it was unpinned when
/// queued, so no owner is left to pin it.
///
/// # Safety
/// `entry.payload_ptr` must be uniquely owned (its RC reached 0) and not yet freed.
#[inline(always)]
unsafe fn reclaim(entry: DeferredEntry) {
    match entry.action {
        DeferredAction::Object {
            size,
            align,
            child_scan,
        } => {
            if let Some(scan) = child_scan {
                unsafe { scan(entry.payload_ptr) };
            }
            // SAFETY: All child references have been scanned/enqueued; now deallocate this node.
            unsafe { free_inline(entry.payload_ptr, size, align) };
        }
        DeferredAction::DropAtList(drop_at) => {
            // SAFETY: All elements are released via `drop_at` and the list buffer/header freed.
            unsafe { crate::collections::reclaim_drop_at_list(entry.payload_ptr, drop_at) };
        }
    }
}

/// Drains ALL pending objects from the thread-local deferred free-list iteratively.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_drain_deferred_all() -> usize {
    avocet_drain_deferred(usize::MAX)
}

/// Drops `payload_ptr` using the thread-local deferred free-list with an explicit per-call
/// reclamation budget (`max_nodes`).
///
/// - If `max_nodes == 0`, the object (if dead) is only enqueued for later incremental draining.
/// - A pinned object whose RC reaches zero is parked (RFC-0004 rule 2) and released by its
///   final unpin.
/// - Returns `true` if `payload_ptr`'s own RC reached zero and it was enqueued or freed,
///   `false` if it is still owned or was parked.
///
/// # Safety
/// `payload_ptr` must be null or a valid Avocet heap/static payload pointer matching
/// `(payload_size, payload_align)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_drop_deferred_budget(
    payload_ptr: *mut u8,
    payload_size: usize,
    payload_align: usize,
    child_scan: Option<ChildScanFn>,
    max_nodes: usize,
) -> bool {
    if payload_ptr.is_null() {
        return false;
    }
    let hdr = unsafe { &*header_ptr_const(payload_ptr) };
    match hdr.drop_ref_outcome() {
        DropOutcome::Alive => return false,
        DropOutcome::FreeUnpinned => {}
        DropOutcome::FreeMaybePinned => {
            if hdr.is_pinned()
                && crate::pin::park_with_dtor(payload_ptr, payload_size, payload_align, child_scan)
            {
                return false;
            }
        }
    }
    let entry = DeferredEntry {
        payload_ptr,
        action: DeferredAction::Object {
            size: payload_size,
            align: payload_align,
            child_scan,
        },
    };
    unsafe { release_dead(entry, max_nodes) };
    true
}

/// Reclaims `entry`, whose RC reached zero, and up to `max_nodes - 1` queued objects.
///
/// # Safety
/// `entry.payload_ptr` must be uniquely owned, unpinned and not yet freed.
#[inline(always)]
unsafe fn release_dead(entry: DeferredEntry, max_nodes: usize) {
    if max_nodes == 0 {
        push_deferred(entry);
        return;
    }
    DEFERRED_HOT.with(|cell| {
        // SAFETY: Short non-reentrant mutation before calling `reclaim`.
        let already_draining = {
            let s = unsafe { &mut *cell.get() };
            if s.draining {
                true
            } else {
                s.draining = true;
                s.enqueued_total += 1;
                false
            }
        };
        if already_draining {
            push_deferred(entry);
            return;
        }
        // No drain is running, so the queue would hand this object straight back (it is LIFO):
        // reclaim it directly, then drain what its scan queued (if anything).
        unsafe { reclaim(entry) };
        let has_pending = unsafe { &*cell.get() }.pending != 0;
        let freed = if has_pending {
            1 + drain_pending(max_nodes - 1)
        } else {
            1
        };
        // SAFETY: No active borrows of `cell` remain.
        let s = unsafe { &mut *cell.get() };
        s.reclaimed_total += freed as u64;
        s.draining = false;
    });
}

/// Inlinable internal entry point for dropping an object through the common deferred worklist
/// without an extra `extern "C"` call frame.
///
/// # Safety
/// `payload_ptr` must be null or a valid Avocet heap/static payload pointer matching
/// `(payload_size, payload_align)`.
#[inline(always)]
pub(crate) unsafe fn drop_deferred_inline(
    payload_ptr: *mut u8,
    payload_size: usize,
    payload_align: usize,
    child_scan: Option<ChildScanFn>,
) -> bool {
    if payload_ptr.is_null() {
        return false;
    }
    let hdr = unsafe { &*header_ptr_const(payload_ptr) };
    match hdr.drop_ref_outcome() {
        DropOutcome::Alive => return false,
        DropOutcome::FreeUnpinned => {}
        DropOutcome::FreeMaybePinned => {
            if hdr.is_pinned()
                && crate::pin::park_with_dtor(payload_ptr, payload_size, payload_align, child_scan)
            {
                return false;
            }
        }
    }
    unsafe { release_dead_object(payload_ptr, payload_size, payload_align, child_scan) };
    true
}

/// Reclaims a dead, unpinned object through the common deferred worklist (directly when not
/// already draining, or queued when re-entrant).
///
/// # Safety
/// `payload_ptr` must be uniquely owned (its RC reached 0), unpinned, and not yet freed.
#[inline(always)]
pub(crate) unsafe fn release_dead_object(
    payload_ptr: *mut u8,
    payload_size: usize,
    payload_align: usize,
    child_scan: Option<ChildScanFn>,
) {
    let entry = DeferredEntry {
        payload_ptr,
        action: DeferredAction::Object {
            size: payload_size,
            align: payload_align,
            child_scan,
        },
    };
    unsafe { release_dead(entry, usize::MAX) };
}

/// Reclaims a dead, unpinned `avocet_list_drop_with_drop_at` list through the common deferred
/// worklist so nested `drop_at` lists never recurse on the call stack.
///
/// # Safety
/// `list` must be a uniquely owned, unpinned `AvocetList` whose slots `drop_at` can release.
#[inline(always)]
pub(crate) unsafe fn release_dead_drop_at_list(
    list: *mut u8,
    drop_at: crate::collections::ElemDropAtFn,
) {
    let entry = DeferredEntry {
        payload_ptr: list,
        action: DeferredAction::DropAtList(drop_at),
    };
    unsafe { release_dead(entry, usize::MAX) };
}

/// Releases an object parked while pinned, at its final unpin: `child_scan` releases its
/// children (a deferred scanner queues them) and the queue is drained, as
/// [`avocet_drop_deferred`] would have done when its last owner dropped.
///
/// # Safety
/// `payload_ptr` must be a parked object of `(payload_size, payload_align)` that is no longer
/// pinned and has no owner.
pub(crate) unsafe fn release_unpinned(
    payload_ptr: *mut u8,
    payload_size: usize,
    payload_align: usize,
    child_scan: Option<ChildScanFn>,
) {
    unsafe { release_dead_object(payload_ptr, payload_size, payload_align, child_scan) };
}

/// Drops `payload_ptr` and iteratively reclaims all unreachable descendants in **O(1)** stack depth
/// (zero stack overflow even for 1,000,000+ deep linked lists or trees).
///
/// # Safety
/// `payload_ptr` must be null or a valid Avocet heap/static payload pointer matching
/// `(payload_size, payload_align)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_drop_deferred(
    payload_ptr: *mut u8,
    payload_size: usize,
    payload_align: usize,
    child_scan: Option<ChildScanFn>,
) -> bool {
    unsafe { drop_deferred_inline(payload_ptr, payload_size, payload_align, child_scan) }
}
