//! Perceus heap allocator, C-ABI runtime entry points, and immortal `StaticBox<T>`
//! for `avocet-rt` (Week 17).
//!
//! ## Heap Object Layout
//!
//! Every heap allocation guarantees that the 8-byte [`ObjHeader`] sits immediately
//! before `payload_ptr` (`header_ptr == payload_ptr - 8`), regardless of payload alignment:
//!
//! ```text
//!  align <= 8:  [ ObjHeader (8B) | Payload (payload_size B) ]
//!               ^base == ^header ^payload_ptr (base + 8)
//!
//!  align > 8:   [ pad (align - 8 B) | ObjHeader (8B) | Payload (payload_size B) ]
//!               ^base               ^header          ^payload_ptr (base + align)
//! ```
//!
//! For all standard structs and scalars (`align <= 8`), total heap overhead is **exactly 8 bytes**.

use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::{align_of, size_of};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};

use crate::deferred::avocet_drain_deferred_all;
use crate::header::{DropAction, DropOutcome, HeaderKind, ObjHeader};

/// Destructor callback invoked on `payload_ptr` immediately before deallocating a heap object.
pub type DropFn = unsafe extern "C" fn(*mut u8);

/// Thread-local allocation and Perceus reuse telemetry.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct AllocStats {
    pub alloc_count: u64,
    pub free_count: u64,
    pub reuse_hits: u64,
    pub cow_allocs: u64,
    pub live_objects: u64,
    pub live_bytes: u64,
}

/// Memory safety audit report produced by [`AuditScope`] or [`JitAllocScope`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct AuditReport {
    pub allocs: u64,
    pub frees: u64,
    pub reclaimed_on_teardown: usize,
    pub leaked_objects: usize,
    pub leaked_bytes: usize,
    pub double_free_attempts: u64,
    pub layout_mismatches: u64,
    pub reuse_hits: u64,
    pub cow_allocs: u64,
}

impl AuditReport {
    /// Returns `true` when zero leaks, zero double-free attempts, and zero layout mismatches occurred.
    pub const fn is_clean(&self) -> bool {
        self.leaked_objects == 0
            && self.leaked_bytes == 0
            && self.double_free_attempts == 0
            && self.layout_mismatches == 0
    }
}

#[derive(Copy, Clone)]
struct LiveAlloc {
    payload_size: usize,
    payload_align: usize,
    total_bytes: usize,
    dtor: Option<DropFn>,
}

static FOREIGN_ALLOCS: LazyLock<Mutex<HashMap<usize, LiveAlloc>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static FOREIGN_ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Audit scopes ([`AuditScope`], [`JitAllocScope`]) open on any thread. While it is `0`, no
/// thread's audit stack holds an open ledger, so allocation and release skip the thread-local
/// audit stack entirely and stay a plain `alloc`/`dealloc` whatever the optimizer inlines.
static OPEN_AUDIT_SCOPES: AtomicUsize = AtomicUsize::new(0);

#[inline(always)]
fn audit_scopes_open() -> bool {
    OPEN_AUDIT_SCOPES.load(Relaxed) != 0
}

fn open_audit_scope() {
    AUDIT_STACK.with(|stack| {
        stack
            .borrow_mut()
            .push(Arc::new(Mutex::new(AuditState::new())))
    });
    OPEN_AUDIT_SCOPES.fetch_add(1, Relaxed);
}

/// Transfers an audited allocation to reference-counted ownership when a foreign runtime
/// can retain it beyond the active scope or release it on a different thread.
pub(crate) fn export_audited_alloc(payload_ptr: *mut u8) {
    if !audit_scopes_open() {
        return;
    }
    let addr = payload_ptr as usize;
    AUDIT_STACK.with(|stack| {
        for scope in stack.borrow().iter().rev() {
            if let Some(entry) = scope.lock().unwrap().live.remove(&addr) {
                let mut foreign = FOREIGN_ALLOCS.lock().unwrap();
                foreign.insert(addr, entry);
                FOREIGN_ALLOC_COUNT.fetch_add(1, Relaxed);
                break;
            }
        }
    });
}

struct AuditState {
    live: HashMap<usize, LiveAlloc>,
    allocs: u64,
    frees: u64,
    double_free_attempts: u64,
    layout_mismatches: u64,
    start_reuse_hits: u64,
    start_cow_allocs: u64,
}

impl AuditState {
    fn new() -> Self {
        let stats = alloc_stats();
        Self {
            live: HashMap::new(),
            allocs: 0,
            frees: 0,
            double_free_attempts: 0,
            layout_mismatches: 0,
            start_reuse_hits: stats.reuse_hits,
            start_cow_allocs: stats.cow_allocs,
        }
    }
}

thread_local! {
    static STATS: Cell<AllocStats> = const { Cell::new(AllocStats {
        alloc_count: 0,
        free_count: 0,
        reuse_hits: 0,
        cow_allocs: 0,
        live_objects: 0,
        live_bytes: 0,
    }) };
    static AUDIT_STACK: RefCell<Vec<Arc<Mutex<AuditState>>>> = const { RefCell::new(Vec::new()) };
}

/// Inherits the active audit scopes for workers joined before the owner finishes its audit.
#[derive(Default)]
pub(crate) struct TaskAudit(Vec<Arc<Mutex<AuditState>>>);

impl TaskAudit {
    pub(crate) fn inherit() -> Self {
        Self(AUDIT_STACK.with(|stack| stack.borrow().clone()))
    }

    pub(crate) fn run<T>(&self, body: impl FnOnce() -> T) -> T {
        struct Restore(Vec<Arc<Mutex<AuditState>>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                AUDIT_STACK.replace(std::mem::take(&mut self.0));
            }
        }
        // A worker can run another job while waiting for a child. Flush the previous job's
        // deferred drops against its own ledger before replacing the active audit stack.
        avocet_drain_deferred_all();
        let _restore = Restore(AUDIT_STACK.replace(self.0.clone()));
        let result = body();
        avocet_drain_deferred_all();
        result
    }
}

/// Registers an optional destructor on a live allocation in the active thread-local audit scope
/// (used by `AvocetList` so scope teardown also frees its backing array buffer).
pub(crate) fn register_alloc_dtor(payload_ptr: *mut u8, dtor: DropFn) {
    if payload_ptr.is_null() || !audit_scopes_open() {
        return;
    }
    AUDIT_STACK.with(|stack| {
        let s = stack.borrow();
        if let Some(top) = s.last()
            && let Some(entry) = top.lock().unwrap().live.get_mut(&(payload_ptr as usize))
        {
            entry.dtor = Some(dtor);
        }
    });
}

#[cold]
#[inline(never)]
fn audit_on_alloc(
    payload_ptr: *mut u8,
    payload_size: usize,
    payload_align: usize,
    total_bytes: usize,
) {
    AUDIT_STACK.with(|stack| {
        let s = stack.borrow();
        if let Some(top) = s.last() {
            let mut top = top.lock().unwrap();
            top.allocs += 1;
            top.live.insert(
                payload_ptr as usize,
                LiveAlloc {
                    payload_size,
                    payload_align,
                    total_bytes,
                    dtor: None,
                },
            );
        }
    });
}

/// Checks a free against the active audit scope (if any).
/// Returns `Some((size, align))` to proceed with deallocation, or `None` if a double-free was caught!
#[cold]
#[inline(never)]
fn audit_on_free(
    payload_ptr: *mut u8,
    payload_size: usize,
    payload_align: usize,
) -> Option<(usize, usize)> {
    if FOREIGN_ALLOC_COUNT.load(Relaxed) != 0 {
        let mut foreign = FOREIGN_ALLOCS.lock().unwrap();
        if let Some(entry) = foreign.remove(&(payload_ptr as usize)) {
            FOREIGN_ALLOC_COUNT.fetch_sub(1, Relaxed);
            return Some((entry.payload_size, entry.payload_align));
        }
    }
    AUDIT_STACK.with(|stack| {
        let s = stack.borrow();
        if s.is_empty() {
            return Some((payload_size, payload_align));
        }
        for scope in s.iter().rev() {
            let mut scope = scope.lock().unwrap();
            if let Some(entry) = scope.live.remove(&(payload_ptr as usize)) {
                scope.frees += 1;
                if entry.payload_size != payload_size || entry.payload_align != payload_align {
                    scope.layout_mismatches += 1;
                    return Some((entry.payload_size, entry.payload_align));
                }
                return Some((payload_size, payload_align));
            }
        }
        if let Some(top) = s.last() {
            top.lock().unwrap().double_free_attempts += 1;
        }
        None
    })
}

/// Strict thread-local memory audit scope that tracks every `avocet_alloc`/`avocet_free`
/// without auto-reclaiming leaked objects, enabling exact zero-leak and UAF/double-free assertions.
pub struct AuditScope {
    finished: bool,
}

impl AuditScope {
    /// Begins a strict thread-local allocation audit scope.
    pub fn enter() -> Self {
        open_audit_scope();
        Self { finished: false }
    }

    /// Finishes the audit scope and returns the collected [`AuditReport`].
    pub fn finish(mut self) -> AuditReport {
        self.finished = true;
        finish_audit_scope(false)
    }
}

impl Drop for AuditScope {
    fn drop(&mut self) {
        if !self.finished {
            let _ = finish_audit_scope(false);
        }
    }
}

/// Reclaiming thread-local allocation scope for Cranelift JIT test execution.
///
/// Tracks all Perceus heap allocations during a JIT test run, catches any double-free or
/// layout-mismatch bug, and cleanly reclaims surviving allocations (including `AvocetList`
/// buffers and pending deferred drops) on teardown so ASAN/LSAN reports zero leaked bytes.
pub struct JitAllocScope {
    finished: bool,
}

impl JitAllocScope {
    /// Begins a reclaiming JIT allocation scope on the current thread.
    pub fn enter() -> Self {
        open_audit_scope();
        Self { finished: false }
    }

    /// Drains deferred drops, reclaims any surviving allocations in this scope, and returns
    /// the resulting [`AuditReport`].
    pub fn reclaim_and_finish(mut self) -> AuditReport {
        self.finished = true;
        finish_audit_scope(true)
    }
}

impl Drop for JitAllocScope {
    fn drop(&mut self) {
        if !self.finished {
            let _ = finish_audit_scope(true);
        }
    }
}

fn finish_audit_scope(reclaim_survivors: bool) -> AuditReport {
    if reclaim_survivors {
        let _ = avocet_drain_deferred_all();
    }
    let state = AUDIT_STACK.with(|stack| stack.borrow_mut().pop());
    let Some(state) = state else {
        return AuditReport::default();
    };
    OPEN_AUDIT_SCOPES.fetch_sub(1, Relaxed);
    let mut state = std::mem::replace(&mut *state.lock().unwrap(), AuditState::new());

    let mut reclaimed = 0usize;
    if reclaim_survivors && !state.live.is_empty() {
        let survivors: Vec<(usize, LiveAlloc)> = state.live.drain().collect();
        for (addr, entry) in survivors {
            let ptr = addr as *mut u8;
            if let Some(dtor) = entry.dtor {
                unsafe { dtor(ptr) };
            }
            let (layout, payload_offset) = object_layout(entry.payload_size, entry.payload_align);
            let base = unsafe { ptr.sub(payload_offset) };
            unsafe { dealloc(base, layout) };
            record_free(layout.size());
            reclaimed += 1;
        }
    }

    let leaked_objects = state.live.len();
    let leaked_bytes: usize = state.live.values().map(|e| e.total_bytes).sum();
    let end_stats = alloc_stats();
    AuditReport {
        allocs: state.allocs,
        frees: state.frees,
        reclaimed_on_teardown: reclaimed,
        leaked_objects,
        leaked_bytes,
        double_free_attempts: state.double_free_attempts,
        layout_mismatches: state.layout_mismatches,
        reuse_hits: end_stats.reuse_hits.saturating_sub(state.start_reuse_hits),
        cow_allocs: end_stats.cow_allocs.saturating_sub(state.start_cow_allocs),
    }
}

/// Returns a snapshot of the current thread's allocation and FBIP reuse statistics.
pub fn alloc_stats() -> AllocStats {
    STATS.with(Cell::get)
}

/// Resets the current thread's allocation statistics to zero (useful in unit tests).
pub fn reset_alloc_stats() {
    STATS.with(|s| s.set(AllocStats::default()));
}

#[inline]
fn record_alloc(total_bytes: usize) {
    STATS.with(|s| {
        let mut cur = s.get();
        cur.alloc_count += 1;
        cur.live_objects += 1;
        cur.live_bytes += total_bytes as u64;
        s.set(cur);
    });
}

#[inline]
fn record_free(total_bytes: usize) {
    STATS.with(|s| {
        let mut cur = s.get();
        cur.free_count += 1;
        cur.live_objects = cur.live_objects.saturating_sub(1);
        cur.live_bytes = cur.live_bytes.saturating_sub(total_bytes as u64);
        s.set(cur);
    });
}

#[inline]
fn record_reuse_hit() {
    STATS.with(|s| {
        let mut cur = s.get();
        cur.reuse_hits += 1;
        s.set(cur);
    });
}

#[inline]
fn record_cow_alloc() {
    STATS.with(|s| {
        let mut cur = s.get();
        cur.cow_allocs += 1;
        s.set(cur);
    });
}

/// Computes `(Layout, payload_offset)` for a heap object with `(payload_size, payload_align)`.
///
/// Always satisfies:
/// - `eff_align = payload_align.max(8)` (power of two)
/// - `payload_offset = eff_align >= 8`
/// - `header_ptr = payload_ptr - 8` is 8-byte aligned.
#[inline]
pub fn object_layout(payload_size: usize, payload_align: usize) -> (Layout, usize) {
    let eff_align = payload_align.max(align_of::<ObjHeader>());
    assert!(
        eff_align.is_power_of_two(),
        "avocet-rt: payload_align ({payload_align}) must be a power of two"
    );
    let payload_offset = eff_align;
    let total_size = payload_offset
        .checked_add(payload_size)
        .expect("avocet-rt: allocation size overflow");
    let layout = Layout::from_size_align(total_size, eff_align)
        .expect("avocet-rt: invalid allocation layout");
    (layout, payload_offset)
}

/// Returns a pointer to the 8-byte [`ObjHeader`] immediately preceding `payload_ptr`.
///
/// # Safety
/// `payload_ptr` must be a non-null payload pointer created by [`avocet_alloc`] or [`StaticBox`].
#[inline]
pub unsafe fn header_ptr_const(payload_ptr: *const u8) -> *const ObjHeader {
    debug_assert!(!payload_ptr.is_null());
    // SAFETY: Every Avocet heap object and StaticBox places `ObjHeader` at `payload_ptr - 8`.
    unsafe { payload_ptr.sub(size_of::<ObjHeader>()) as *const ObjHeader }
}

/// Returns a mutable pointer to the 8-byte [`ObjHeader`] immediately preceding `payload_ptr`.
///
/// # Safety
/// `payload_ptr` must be a non-null payload pointer created by [`avocet_alloc`] or [`StaticBox`].
#[inline]
pub unsafe fn header_ptr_mut(payload_ptr: *mut u8) -> *mut ObjHeader {
    debug_assert!(!payload_ptr.is_null());
    // SAFETY: Every Avocet heap object and StaticBox places `ObjHeader` at `payload_ptr - 8`.
    unsafe { payload_ptr.sub(size_of::<ObjHeader>()) as *mut ObjHeader }
}

/// Allocates a thread-local (`kind = 00`, `ref_count = 0`, `flags = 00`) Avocet heap object
/// and returns a non-null pointer to its payload.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_alloc(payload_size: usize, payload_align: usize) -> *mut u8 {
    alloc_inline(payload_size, payload_align)
}

/// Inlinable allocation entry point for hot runtime constructors with constant layouts
/// (e.g. `avocet_tagged_new1`) so `object_layout` constant-folds without an extra call frame.
#[inline(always)]
pub(crate) fn alloc_inline(payload_size: usize, payload_align: usize) -> *mut u8 {
    let (layout, payload_offset) = object_layout(payload_size, payload_align);
    match try_alloc_with_layout(layout, payload_offset, payload_size, payload_align) {
        Some(payload) => payload.as_ptr(),
        None => alloc_oom(layout),
    }
}

#[cold]
#[inline(never)]
fn alloc_oom(layout: Layout) -> ! {
    handle_alloc_error(layout)
}

#[inline(always)]
fn try_alloc_with_layout(
    layout: Layout,
    payload_offset: usize,
    payload_size: usize,
    payload_align: usize,
) -> Option<NonNull<u8>> {
    // SAFETY: `layout.size()` is always >= 8 (`payload_offset >= 8`).
    let base = NonNull::new(unsafe { alloc(layout) })?;
    // SAFETY: `payload_offset <= layout.size()` and `header` sits at `payload_offset - 8`.
    let payload_ptr = unsafe { base.add(payload_offset) };
    // SAFETY: The new allocation has room and alignment for the header at payload - 8.
    unsafe {
        payload_ptr
            .sub(size_of::<ObjHeader>())
            .cast::<ObjHeader>()
            .write(ObjHeader::new_thread_local());
    }
    record_alloc(layout.size());
    if audit_scopes_open() {
        audit_on_alloc(
            payload_ptr.as_ptr(),
            payload_size,
            payload_align,
            layout.size(),
        );
    }
    Some(payload_ptr)
}

#[inline]
pub(crate) fn try_alloc_object(
    payload_size: usize,
    payload_align: usize,
) -> Result<NonNull<u8>, Layout> {
    let (layout, payload_offset) = object_layout(payload_size, payload_align);
    try_alloc_with_layout(layout, payload_offset, payload_size, payload_align).ok_or(layout)
}

/// Deallocates a heap object previously returned by [`avocet_alloc`].
///
/// # Safety
/// - `payload_ptr` must have been allocated via [`avocet_alloc`] with the same
///   `(payload_size, payload_align)` and must not be a [`StaticBox`].
/// - Caller must hold the sole remaining reference and must not use `payload_ptr` afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_free(
    payload_ptr: *mut u8,
    payload_size: usize,
    payload_align: usize,
) {
    unsafe { free_inline(payload_ptr, payload_size, payload_align) };
}

/// Inlinable deallocation entry point for hot runtime reclaim paths (e.g. deferred drop).
///
/// # Safety
/// Same safety contract as [`avocet_free`].
#[inline(always)]
pub(crate) unsafe fn free_inline(payload_ptr: *mut u8, payload_size: usize, payload_align: usize) {
    if payload_ptr.is_null() {
        return;
    }
    // An allocation exported from an audit scope keeps its ledger entry after the scope ends.
    let tracked = audit_scopes_open() || FOREIGN_ALLOC_COUNT.load(Relaxed) != 0;
    let (eff_size, eff_align) = if tracked {
        let Some(layout) = audit_on_free(payload_ptr, payload_size, payload_align) else {
            return;
        };
        layout
    } else {
        (payload_size, payload_align)
    };
    let (layout, payload_offset) = object_layout(eff_size, eff_align);
    // SAFETY: `payload_ptr` was constructed as `base + payload_offset`.
    let base = unsafe { payload_ptr.sub(payload_offset) };
    unsafe {
        dealloc(base, layout);
    }
    record_free(layout.size());
}

/// MVS copy-on-write of a record or tuple of `words` 8-byte words, for generated code that has
/// no layout of its own (the LLVM IR of the MLIR pipeline). Returns `payload_ptr` itself if it
/// is unique; otherwise a copy that takes a reference to each heap word (bit `i` of
/// `heap_mask` marks word `i`), after releasing the caller's reference to the original. A
/// pinned record whose only owner is the caller is not changed in place: its words and children
/// move to a fresh copy and the original is parked until its final unpin (RFC-0004 rule 2).
///
/// # Safety
/// `payload_ptr` must be null or a live record payload of at least `words` words whose marked
/// words are null or live Avocet payloads.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_cow_record(
    payload_ptr: *mut u8,
    words: usize,
    heap_mask: u64,
) -> *mut u8 {
    let children = (0..words.min(64))
        .filter(move |i| heap_mask & (1u64 << i) != 0)
        .map(|i| i * 8);
    // SAFETY: the caller passes a record of `words` words whose marked words are heap values.
    unsafe { cow_object(payload_ptr, words.max(1) * 8, 8, children) }
}

/// [`avocet_cow_record`] for a record without heap fields whose `size` is not a whole number
/// of words (Week 97): a copy of its `size` bytes allocated as `(size, align)`, as the record
/// itself was.
///
/// # Safety
/// `payload_ptr` must be null or a live record payload allocated as `(size, align)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_cow_bytes(
    payload_ptr: *mut u8,
    size: usize,
    align: usize,
) -> *mut u8 {
    // SAFETY: the caller passes a record allocated as `(size, align)`.
    unsafe { cow_object(payload_ptr, size, align, std::iter::empty()) }
}

/// [`avocet_cow_record`] for a record or tuple whose heap fields do not fit its 64-bit mask:
/// `rc_offsets` points to the byte offsets of the `rc_count` heap fields.
///
/// # Safety
/// `payload_ptr` must be null or a live record payload allocated as `(size, align)`.
/// `rc_offsets` must point to `rc_count` distinct offsets of fields inside the record, each
/// holding null or a live Avocet payload.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_cow_layout(
    payload_ptr: *mut u8,
    size: usize,
    align: usize,
    rc_offsets: *const u64,
    rc_count: usize,
) -> *mut u8 {
    let offsets = if rc_count == 0 {
        &[][..]
    } else {
        // SAFETY: the caller passes a table of `rc_count` offsets.
        unsafe { std::slice::from_raw_parts(rc_offsets, rc_count) }
    };
    let children = offsets.iter().map(|&offset| offset as usize);
    // SAFETY: the caller passes a record allocated as `(size, align)` with these heap fields.
    unsafe { cow_object(payload_ptr, size, align, children) }
}

/// The copy-on-write of the `avocet_cow_*` functions of records: `children` yields the byte
/// offset of each heap field.
///
/// # Safety
/// `payload_ptr` must be null or a live payload allocated as `(size, align)` whose fields at
/// `children` are null or live Avocet payloads.
#[inline]
unsafe fn cow_object(
    payload_ptr: *mut u8,
    size: usize,
    align: usize,
    children: impl Iterator<Item = usize> + Clone,
) -> *mut u8 {
    if payload_ptr.is_null() {
        return payload_ptr;
    }
    // SAFETY: the caller passes a live payload.
    let hdr = unsafe { &*header_ptr_const(payload_ptr) };
    // Only a thread-local object with one owner and no pin has a zero header: the common case.
    if hdr.load_raw() == 0 {
        return payload_ptr;
    }
    unsafe { cow_object_slow(payload_ptr, size, align, children) }
}

/// Slow path of [`cow_object`] for non-zero headers (shared, atomic, or pinned objects).
#[cold]
#[inline(never)]
unsafe fn cow_object_slow(
    payload_ptr: *mut u8,
    size: usize,
    align: usize,
    children: impl Iterator<Item = usize> + Clone,
) -> *mut u8 {
    // SAFETY: the caller passes a live payload.
    let hdr = unsafe { &*header_ptr_const(payload_ptr) };
    if hdr.is_unique() {
        // RFC-0004 rule 2: a pinned record is not changed in place.
        if hdr.is_pinned()
            && let Some(fresh) = unsafe { move_out_of_pinned(payload_ptr, size, align) }
        {
            return fresh;
        }
        return payload_ptr;
    }
    let copy = avocet_alloc(size, align);
    // SAFETY: both payloads span `size` bytes and do not overlap; a child is null or live.
    unsafe {
        ptr::copy_nonoverlapping(payload_ptr, copy, size);
        for offset in children.clone() {
            avocet_dup(copy.add(offset).cast::<*mut u8>().read());
        }
        release_copied(payload_ptr, size, align, children);
    }
    copy
}

/// Releases the caller's reference to an object it has just copied. The other owners of a
/// shared-atomic object can release theirs while it is copied, so this may be the last one: the
/// object then gives up its references to its children, which the copy keeps alive, and is
/// freed, or parked without children while it is pinned.
///
/// # Safety
/// As [`cow_object`], and another live object must own a reference to each child.
#[inline]
unsafe fn release_copied(
    payload_ptr: *mut u8,
    size: usize,
    align: usize,
    children: impl Iterator<Item = usize>,
) {
    // SAFETY: the caller owns a reference to the live payload.
    if unsafe { &*header_ptr_const(payload_ptr) }.drop_ref() == DropAction::Alive {
        return;
    }
    for offset in children {
        // SAFETY: a child is null or live, and the copy's reference outlives this one.
        unsafe {
            let child = payload_ptr.add(offset).cast::<*mut u8>().read();
            if !child.is_null() {
                let action = (*header_ptr_const(child)).drop_ref();
                debug_assert!(action == DropAction::Alive, "the copy owns the child");
            }
        }
    }
    // SAFETY: this was the last reference, and the object owns no children any more.
    unsafe {
        if !(*header_ptr_const(payload_ptr)).is_pinned()
            || !crate::pin::park_with_dtor(payload_ptr, size, align, None)
        {
            avocet_free(payload_ptr, size, align);
        }
    }
}

/// Increments the reference count of `payload_ptr` (`Perceus dup`).
///
/// - Null pointer or `StaticConst` (`kind = 10`): no-op.
/// - `ThreadLocal` (`kind = 00`): plain non-atomic increment.
/// - `SharedAtomic` (`kind = 01`): atomic increment.
///
/// # Safety
/// `payload_ptr` must be null or a live Avocet payload pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_dup(payload_ptr: *mut u8) {
    if payload_ptr.is_null() {
        return;
    }
    // SAFETY: Caller guarantees `payload_ptr` is a valid Avocet object payload.
    let hdr = unsafe { &*header_ptr_const(payload_ptr) };
    hdr.dup();
}

/// Decrements the reference count of `payload_ptr`, freeing it when the last owner drops.
///
/// Returns `true` if the object was freed, or `false` if it remains alive (or is `StaticConst`).
///
/// # Safety
/// `payload_ptr` must be null or a live Avocet payload pointer matching `(payload_size, payload_align)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_drop(
    payload_ptr: *mut u8,
    payload_size: usize,
    payload_align: usize,
) -> bool {
    unsafe { avocet_drop_with_dtor(payload_ptr, payload_size, payload_align, None) }
}

/// Decrements the reference count of `payload_ptr`. If this was the last owner, invokes the
/// optional destructor `dtor(payload_ptr)` to release child fields before freeing the allocation.
///
/// # Safety
/// `payload_ptr` must be null or a live Avocet payload pointer matching `(payload_size, payload_align)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_drop_with_dtor(
    payload_ptr: *mut u8,
    payload_size: usize,
    payload_align: usize,
    dtor: Option<DropFn>,
) -> bool {
    if payload_ptr.is_null() {
        return false;
    }
    let hdr = unsafe { &*header_ptr_const(payload_ptr) };
    match hdr.drop_ref_outcome() {
        DropOutcome::Alive => return false,
        DropOutcome::FreeUnpinned => {}
        DropOutcome::FreeMaybePinned => {
            // RFC-0004 rule 2: foreign code may still read a pinned object; park it and let the
            // final `avocet_pin_exit` run the destructor and free it.
            if hdr.is_pinned()
                && crate::pin::park_with_dtor(payload_ptr, payload_size, payload_align, dtor)
            {
                return false;
            }
        }
    }
    if let Some(f) = dtor {
        unsafe { f(payload_ptr) };
    }
    unsafe { avocet_free(payload_ptr, payload_size, payload_align) };
    true
}

/// Moves the bytes of a pinned object whose caller is its only owner to a fresh allocation of
/// `(size, align)` and parks the original, without children to release, until its final unpin
/// (RFC-0004 rule 2). The fresh object owns the children; foreign code keeps reading the
/// original bytes. Returns `None`, changing nothing, if the object is no longer pinned.
///
/// # Safety
/// `payload_ptr` must be a live, uniquely owned payload allocated as `(size, align)`.
#[cold]
#[inline(never)]
unsafe fn move_out_of_pinned(payload_ptr: *mut u8, size: usize, align: usize) -> Option<*mut u8> {
    let fresh = avocet_alloc(size, align);
    // SAFETY: both payloads span `size` bytes and do not overlap.
    unsafe { ptr::copy_nonoverlapping(payload_ptr, fresh, size) };
    if crate::pin::park_with_dtor(payload_ptr, size, align, None) {
        return Some(fresh);
    }
    unsafe { avocet_free(fresh, size, align) };
    None
}

/// Perceus FBIP `drop_reuse(old)` primitive.
///
/// - If `payload_ptr` is uniquely owned (`rc == 0`), NOT `StaticConst`, and NOT pinned (`flags.pinned == 0`):
///   resets its header to a fresh thread-local object (`0`) and returns `payload_ptr` directly
///   as a live reuse token (zero `free` / `malloc` calls!).
/// - Otherwise (shared `rc > 0`, pinned across FFI, or `StaticConst`):
///   decrements the reference count if shared and returns `null` so [`avocet_alloc_at`]
///   allocates a fresh copy (Copy-on-Write slow path).
///
/// Every non-null token returned by `avocet_drop_reuse` or [`avocet_drop_reuse_sized`] already
/// has a zeroed thread-local unpinned header (`0`), so LLVM's in-place `alloc_at` fast path
/// does not rewrite the header word.
///
/// Note: if a uniquely owned object is **pinned** (`rc == 0 && pinned == 1`), its memory cannot
/// be reused or freed while pinned; `avocet_drop_reuse` returns `null` (forcing CoW allocation)
/// while leaving the pinned buffer intact for the FFI callee. Without the object's layout it
/// cannot park it, so the object is never freed: generated code calls
/// [`avocet_drop_reuse_sized`] instead.
///
/// # Safety
/// `payload_ptr` must be null or a live Avocet payload pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_drop_reuse(payload_ptr: *mut u8) -> *mut u8 {
    if payload_ptr.is_null() {
        return ptr::null_mut();
    }
    let hdr = unsafe { &*header_ptr_const(payload_ptr) };
    if hdr.is_reusable() {
        hdr.reset_for_reuse();
        return payload_ptr;
    }
    if hdr.kind() == HeaderKind::StaticConst {
        return ptr::null_mut();
    }
    if hdr.is_pinned() {
        if hdr.ref_count() > 0 {
            let _ = hdr.drop_ref();
        }
        return ptr::null_mut();
    }
    // Non-static, unpinned, and `is_reusable()` observed `rc > 0`:
    // decrement our reference; if sibling owners dropped concurrently so we became the sole
    // owner (`DropAction::Free`), return `payload_ptr` as a live reuse token to avoid leaking!
    if hdr.drop_ref() == DropAction::Free && !hdr.is_pinned() {
        hdr.reset_for_reuse();
        return payload_ptr;
    }
    ptr::null_mut()
}

/// [`avocet_drop_reuse`] for an object allocated as `(payload_size, payload_align)`, which
/// generated code calls. If the caller is the only owner of a **pinned** object, the object's
/// bytes and children move to a fresh allocation returned as the reuse token, and the
/// original is parked until its final unpin (RFC-0004 rule 2). The caller then treats the
/// token as the reused object: it releases the fields it replaces and overwrites them.
///
/// # Safety
/// `payload_ptr` must be null or a live Avocet payload allocated as
/// `(payload_size, payload_align)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_drop_reuse_sized(
    payload_ptr: *mut u8,
    payload_size: usize,
    payload_align: usize,
) -> *mut u8 {
    if payload_ptr.is_null() {
        return ptr::null_mut();
    }
    let hdr = unsafe { &*header_ptr_const(payload_ptr) };
    if hdr.is_pinned()
        && hdr.is_unique()
        && let Some(fresh) = unsafe { move_out_of_pinned(payload_ptr, payload_size, payload_align) }
    {
        record_reuse_hit();
        return fresh;
    }
    unsafe { avocet_drop_reuse(payload_ptr) }
}

/// Perceus FBIP `alloc_at(token, size, align)` primitive.
///
/// - If `reuse_token` is non-null: resets its header to a fresh thread-local object (`0`)
///   and returns `reuse_token` in-place (**0 `malloc` / `free` calls**).
/// - If `reuse_token` is null: allocates a fresh object via [`avocet_alloc`] (CoW slow path).
///
/// # Safety
/// `reuse_token` must be null or a reuse token returned by [`avocet_drop_reuse`] for an object
/// of identical `(payload_size, payload_align)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_alloc_at(
    reuse_token: *mut u8,
    payload_size: usize,
    payload_align: usize,
) -> *mut u8 {
    if !reuse_token.is_null() {
        let hdr = unsafe { &*header_ptr_const(reuse_token) };
        hdr.reset_for_reuse();
        record_reuse_hit();
        reuse_token
    } else {
        record_cow_alloc();
        avocet_alloc(payload_size, payload_align)
    }
}

/// Promotes a thread-local (`kind = 00`) heap object to `SharedAtomic` (`kind = 01`).
///
/// # Safety
/// `payload_ptr` must be null or a live Avocet payload pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_promote_atomic(payload_ptr: *mut u8) {
    if payload_ptr.is_null() {
        return;
    }
    let hdr = unsafe { &*header_ptr_const(payload_ptr) };
    hdr.promote_to_atomic();
}

/// Sets the FFI pin flag (`flags.pinned = 1`, bit 62) on `payload_ptr`.
///
/// # Safety
/// `payload_ptr` must be null or a live Avocet payload pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_pin(payload_ptr: *mut u8) {
    if payload_ptr.is_null() {
        return;
    }
    let hdr = unsafe { &*header_ptr_const(payload_ptr) };
    hdr.set_pinned(true);
}

/// Clears the FFI pin flag (`flags.pinned = 0`, bit 62) on `payload_ptr`.
///
/// # Safety
/// `payload_ptr` must be null or a live Avocet payload pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_unpin(payload_ptr: *mut u8) {
    if payload_ptr.is_null() {
        return;
    }
    let hdr = unsafe { &*header_ptr_const(payload_ptr) };
    hdr.set_pinned(false);
}

/// Returns `true` if bit 62 (`FLAG_PINNED`) is set on `payload_ptr`.
///
/// # Safety
/// `payload_ptr` must be null or a live Avocet payload pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_is_pinned(payload_ptr: *const u8) -> bool {
    if payload_ptr.is_null() {
        return false;
    }
    let hdr = unsafe { &*header_ptr_const(payload_ptr) };
    hdr.is_pinned()
}

/// Returns `true` if `payload_ptr` is uniquely owned (`ref_count == 0` and not `StaticConst`).
///
/// # Safety
/// `payload_ptr` must be null or a live Avocet payload pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_is_unique(payload_ptr: *const u8) -> bool {
    if payload_ptr.is_null() {
        return false;
    }
    let hdr = unsafe { &*header_ptr_const(payload_ptr) };
    hdr.is_unique()
}

/// Returns the raw 64-bit header word for `payload_ptr` (or `0` if null).
///
/// # Safety
/// `payload_ptr` must be null or a live Avocet payload pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_header_raw(payload_ptr: *const u8) -> u64 {
    if payload_ptr.is_null() {
        return 0;
    }
    let hdr = unsafe { &*header_ptr_const(payload_ptr) };
    hdr.load_raw()
}

/// Immortal compile-time constant wrapper carrying an 8-byte `StaticConst` (`kind = 10`) header
/// immediately before `value`.
///
/// Can live in `static` (`.rodata`) memory and be passed safely to [`avocet_dup`], [`avocet_drop`],
/// and [`avocet_drop_reuse`] with zero memory writes.
///
/// Requires `align_of::<T>() <= 8` so `offset_of!(StaticBox<T>, value) == 8` (verified on access).
#[repr(C, align(8))]
pub struct StaticBox<T> {
    header: ObjHeader,
    value: T,
}

impl<T> StaticBox<T> {
    /// Creates a new compile-time immortal static box with `kind = 10` (`StaticConst`).
    pub const fn new(value: T) -> Self {
        assert!(
            align_of::<T>() <= align_of::<ObjHeader>(),
            "StaticBox<T> requires align_of::<T>() <= 8 so ObjHeader sits at payload_ptr - 8"
        );
        Self {
            header: ObjHeader::new_static_const(),
            value,
        }
    }

    /// Returns a reference to the immortal [`ObjHeader`].
    #[inline]
    pub const fn header(&self) -> &ObjHeader {
        &self.header
    }

    /// Returns a reference to the immutable constant payload.
    #[inline]
    pub const fn get(&self) -> &T {
        &self.value
    }

    /// Returns the raw payload pointer compatible with `avocet_dup`/`avocet_drop`/`avocet_drop_reuse`.
    ///
    /// Note: Because `header.kind == StaticConst`, runtime RC operations never write to this pointer.
    #[inline]
    pub const fn as_payload_ptr(&self) -> *const u8 {
        (&self.value as *const T) as *const u8
    }
}

// --- Ergonomic typed Rust wrappers for runtime internals and tests ---

/// Allocates a thread-local heap object containing `value` and returns its typed payload pointer.
pub fn alloc_typed<T>(value: T) -> NonNull<T> {
    let raw = avocet_alloc(size_of::<T>(), align_of::<T>()) as *mut T;
    unsafe {
        ptr::write(raw, value);
        NonNull::new_unchecked(raw)
    }
}

/// Allocates a typed object, dropping `value` if its heap allocation fails.
pub(crate) fn try_alloc_typed<T>(value: T) -> Result<NonNull<T>, Layout> {
    let raw = try_alloc_object(size_of::<T>(), align_of::<T>())?.cast::<T>();
    // SAFETY: The new allocation has writable space aligned for one T.
    unsafe { raw.write(value) };
    Ok(raw)
}

/// Increments RC on a typed heap payload pointer.
///
/// # Safety
/// `ptr` must point to a live Avocet object of type `T`.
pub unsafe fn dup_typed<T>(ptr: NonNull<T>) {
    unsafe { avocet_dup(ptr.as_ptr() as *mut u8) };
}

/// Decrements RC on a typed heap payload pointer, dropping `T` in place and freeing memory
/// when the last owner is released. Returns `true` if freed.
///
/// # Safety
/// `ptr` must point to a live Avocet object of type `T`.
pub unsafe fn drop_typed<T>(ptr: NonNull<T>) -> bool {
    unsafe extern "C" fn drop_in_place_trampoline<T>(raw: *mut u8) {
        unsafe { ptr::drop_in_place(raw as *mut T) };
    }
    unsafe {
        avocet_drop_with_dtor(
            ptr.as_ptr() as *mut u8,
            size_of::<T>(),
            align_of::<T>(),
            Some(drop_in_place_trampoline::<T>),
        )
    }
}

/// Perceus FBIP `drop_reuse` for a typed heap object.
///
/// If uniquely owned and unpinned, returns `Some(token)` ready for [`alloc_at_typed`] without
/// calling `free` or `malloc` (caller is responsible for overwriting the payload via `alloc_at_typed`).
/// Otherwise drops one reference and returns `None`.
///
/// # Safety
/// `ptr` must point to a live Avocet object of type `T`.
pub unsafe fn drop_reuse_typed<T>(ptr: NonNull<T>) -> Option<NonNull<T>> {
    let token = unsafe { avocet_drop_reuse(ptr.as_ptr() as *mut u8) } as *mut T;
    NonNull::new(token)
}

/// Perceus FBIP `alloc_at` for a typed heap object: overwrites `token` in-place when `Some`,
/// or allocates a new heap object (CoW) when `None`.
///
/// # Safety
/// If `token` is `Some(p)`, `p` must be a live reuse token from [`drop_reuse_typed::<T>`].
pub unsafe fn alloc_at_typed<T>(token: Option<NonNull<T>>, value: T) -> NonNull<T> {
    let raw_token = token.map_or(ptr::null_mut(), |p| p.as_ptr() as *mut u8);
    let dst = unsafe { avocet_alloc_at(raw_token, size_of::<T>(), align_of::<T>()) } as *mut T;
    unsafe {
        ptr::write(dst, value);
        NonNull::new_unchecked(dst)
    }
}

#[cfg(test)]
mod copy_on_write_tests {
    use super::*;

    /// Copies a record of `words` words with a child in the first and last word, then lets the
    /// other owner release its reference before the copier does.
    fn release_after_the_other_owner(words: usize, pinned: bool) {
        let audit = AuditScope::enter();
        let size = words * 8;
        let children = [0, size - 8];
        // SAFETY: every object is live until its last release and allocated as `(size, 8)`.
        unsafe {
            let child = avocet_alloc(8, 8);
            avocet_dup(child);
            let record = avocet_alloc(size, 8);
            record.write_bytes(0, size);
            for offset in children {
                record.add(offset).cast::<*mut u8>().write(child);
            }
            if pinned {
                crate::avocet_pin_enter(record);
            }
            let copy = avocet_alloc(size, 8);
            ptr::copy_nonoverlapping(record, copy, size);
            avocet_dup(child);
            avocet_dup(child);

            release_copied(record, size, 8, children.into_iter());
            assert_eq!(avocet_header_raw(child), 1, "only the copy owns the child");
            if pinned {
                assert_eq!(record.cast::<*mut u8>().read(), child, "still readable");
                crate::avocet_pin_exit(record);
            }
            assert!(avocet_drop(copy, size, 8));
            assert!(!avocet_drop(child, 8, 8));
            assert!(avocet_drop(child, 8, 8));
        }
        let report = audit.finish();
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(report.allocs, report.frees, "{report:?}");
    }

    #[test]
    fn a_copied_original_is_freed_once_when_its_other_owner_is_gone() {
        for words in [2, 64, 65] {
            release_after_the_other_owner(words, false);
            release_after_the_other_owner(words, true);
        }
    }

    /// Issue #382: every non-null reuse token returned by `avocet_drop_reuse` /
    /// `avocet_drop_reuse_sized` must already have a zeroed thread-local unpinned header (`0`),
    /// even when the incoming object had `SharedAtomic` or `FLAG_DEBUG_INVARIANT` bits set.
    #[test]
    fn drop_reuse_resets_header_to_zero_before_returning_token() {
        let audit = AuditScope::enter();
        unsafe {
            // 1. Unique SharedAtomic object (`kind = 0b01`, `rc = 0`).
            let atomic_obj = avocet_alloc(24, 8);
            avocet_promote_atomic(atomic_obj);
            assert_ne!(avocet_header_raw(atomic_obj), 0);
            let tok = avocet_drop_reuse_sized(atomic_obj, 24, 8);
            assert_eq!(tok, atomic_obj);
            assert_eq!(
                avocet_header_raw(tok),
                0,
                "reused SharedAtomic token must have zeroed header"
            );
            assert!(avocet_drop(tok, 24, 8));

            // 2. Thread-local object with `FLAG_DEBUG_INVARIANT` set.
            let dbg_obj = avocet_alloc(24, 8);
            (*header_ptr_const(dbg_obj)).set_debug_invariant(true);
            assert_ne!(avocet_header_raw(dbg_obj), 0);
            let tok = avocet_drop_reuse(dbg_obj);
            assert_eq!(tok, dbg_obj);
            assert_eq!(
                avocet_header_raw(tok),
                0,
                "reused debug-flagged token must have zeroed header"
            );
            assert!(avocet_drop(tok, 24, 8));

            // 3. Shared object (`rc = 1`) must NOT be reused and retains one live owner.
            let shared = avocet_alloc(24, 8);
            avocet_dup(shared);
            let tok = avocet_drop_reuse_sized(shared, 24, 8);
            assert!(tok.is_null());
            assert_eq!(avocet_header_raw(shared), 0);
            assert!(avocet_drop(shared, 24, 8));
        }
        let report = audit.finish();
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(report.allocs, report.frees, "{report:?}");
    }
}
