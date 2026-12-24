//! C callbacks (FFI-7, FFI-8, D3).
//!
//! The compiler generates, for every callback a C call receives, a *trampoline* with the C
//! signature of the callback and a *replay* function that runs the Avocet closure on argument
//! words. The trampoline stores its C arguments as 64-bit words and calls one of:
//!
//! - [`avocet_callback_sync`] for a function value passed straight to C: the user data is the
//!   closure itself, and C calls back on the calling thread before it returns.
//! - [`avocet_callback_dispatch`] for an `ffi.Callback<F>`: the user data is a slot/generation
//!   handle of the table below. A call on the thread that registered the callback runs at once;
//!   a call from another thread is queued for that thread, which runs it in
//!   [`avocet_callback_poll`] (`ffi.poll_callbacks()`). A queued call that returns a value
//!   blocks its C thread until it has run.
//!
//! A call through a released handle raises `E3022` on the registering thread instead of running
//! freed code. Native executables terminate there (`avocet_aot_trap`); the JIT installs hooks
//! that record the trap for the running test ([`set_trap_hooks`]).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, ThreadId};

use crate::alloc::avocet_dup;
use crate::aot::AotTrapKind;
use crate::values::{avocet_closure_drop, pin_closure_captures};

/// Maximum number of released callback handles whose per-call-site `E3022` trap operand is
/// retained for late C calls. Older released handles are evicted FIFO and fall back to a
/// generic `E3022` (`CallbackReleased`) trap so long-lived programs stay bounded in memory.
const MAX_RELEASED_TRAPS: usize = 4096;

/// Runs the closure on the argument words and stores the result word in `ret`.
type Replay = unsafe extern "C" fn(closure: *const u8, args: *const u64, ret: *mut u64);

struct Slot {
    generation: u32,
    /// The owned closure, `0` while the slot is free.
    closure: usize,
    /// The thread that registered the current (or last) callback of this slot.
    owner: Option<ThreadId>,
    /// The `E3022` trap operand for the live handle in this slot.
    trap: i64,
}

struct Table {
    slots: Vec<Slot>,
    free: Vec<usize>,
    /// Bounded FIFO map of recently released handles -> their `E3022` trap operands.
    released_traps: Option<HashMap<u64, i64>>,
    released_order: VecDeque<u64>,
}

static TABLE: Mutex<Table> = Mutex::new(Table {
    slots: Vec::new(),
    free: Vec::new(),
    released_traps: None,
    released_order: VecDeque::new(),
});

static TRAP_HOOK: AtomicUsize = AtomicUsize::new(0);
static HAS_TRAP_HOOK: AtomicUsize = AtomicUsize::new(0);

/// Makes callback traps call `trap` and lets [`avocet_callback_poll`] stop when `has_trap`
/// reports one, instead of terminating the process (the JIT's test runner).
pub fn set_trap_hooks(trap: extern "C" fn(i64), has_trap: extern "C" fn() -> i64) {
    TRAP_HOOK.store(trap as usize, Ordering::Relaxed);
    HAS_TRAP_HOOK.store(has_trap as usize, Ordering::Relaxed);
}

fn raise_trap(operand: i64) {
    match TRAP_HOOK.load(Ordering::Relaxed) {
        0 => crate::aot::avocet_aot_trap(operand),
        hook => {
            // SAFETY: `set_trap_hooks` stored an `extern "C" fn(i64)`.
            let hook: extern "C" fn(i64) = unsafe { std::mem::transmute(hook) };
            hook(operand);
        }
    }
}

fn has_trap() -> bool {
    match HAS_TRAP_HOOK.load(Ordering::Relaxed) {
        0 => false,
        hook => {
            // SAFETY: `set_trap_hooks` stored an `extern "C" fn() -> i64`.
            let hook: extern "C" fn() -> i64 = unsafe { std::mem::transmute(hook) };
            hook() != 0
        }
    }
}

struct Reply {
    word: Mutex<Option<u64>>,
    ready: Condvar,
}

impl Reply {
    fn send(&self, word: u64) {
        *lock(&self.word) = Some(word);
        self.ready.notify_all();
    }
}

struct Pending {
    handle: u64,
    owner: ThreadId,
    replay: Replay,
    args: Vec<u64>,
    reply: Option<Arc<Reply>>,
}

// SAFETY: `replay` is generated code that may run on any thread; the owner thread alone runs it.
unsafe impl Send for Pending {}

static QUEUE: Mutex<VecDeque<Pending>> = Mutex::new(VecDeque::new());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn split(handle: u64) -> Option<(usize, u32)> {
    let index = (handle & 0xffff_ffff).checked_sub(1)?;
    Some((index as usize, (handle >> 32) as u32))
}

impl Table {
    /// The closure and owner of a live handle.
    fn live(&self, handle: u64) -> Option<(usize, ThreadId)> {
        let (index, generation) = split(handle)?;
        let slot = self.slots.get(index)?;
        (slot.generation == generation && slot.closure != 0)
            .then(|| (slot.closure, slot.owner.expect("a live slot has an owner")))
    }

    /// The thread that registered the callback of `handle`, released or not.
    fn owner(&self, handle: u64) -> Option<ThreadId> {
        let (index, _) = split(handle)?;
        self.slots.get(index)?.owner
    }

    fn trap(&self, handle: u64) -> i64 {
        if let Some((index, generation)) = split(handle)
            && let Some(slot) = self.slots.get(index)
            && slot.generation == generation
            && slot.closure != 0
        {
            return slot.trap;
        }
        self.released_traps
            .as_ref()
            .and_then(|t| t.get(&handle))
            .copied()
            .unwrap_or_else(|| AotTrapKind::CallbackReleased.with_id(0))
    }

    fn record_released_trap(&mut self, handle: u64, trap: i64) {
        let traps = self.released_traps.get_or_insert_with(HashMap::new);
        let existed = traps.insert(handle, trap).is_some();
        if !existed {
            self.released_order.push_back(handle);
        }
        while traps.len() > MAX_RELEASED_TRAPS {
            let Some(oldest) = self.released_order.pop_front() else {
                break;
            };
            traps.remove(&oldest);
        }
        // Keep the eviction queue bounded if handles were re-inserted or removed on reuse.
        while self.released_order.len() > MAX_RELEASED_TRAPS {
            if let Some(front) = self.released_order.front()
                && !traps.contains_key(front)
            {
                self.released_order.pop_front();
            } else {
                break;
            }
        }
    }
}

/// `ffi.callback(f)`: registers `closure` for the current thread and returns its handle. The
/// table owns a reference to the closure until [`avocet_callback_release`]. `trap` is the
/// operand of the `E3022` raised when C calls the callback after its release.
///
/// # Safety
/// `closure` must be a live closure from [`crate::values::avocet_closure_new_v1`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_callback_new(closure: *mut u8, trap: i64) -> u64 {
    unsafe { avocet_dup(closure) };
    let mut table = lock(&TABLE);
    let owner = Some(thread::current().id());
    let index = match table.free.pop() {
        Some(index) => index,
        None => {
            table.slots.push(Slot {
                generation: 1,
                closure: 0,
                owner: None,
                trap: 0,
            });
            table.slots.len() - 1
        }
    };
    let slot = &mut table.slots[index];
    slot.closure = closure as usize;
    slot.owner = owner;
    slot.trap = trap;
    let handle = (u64::from(slot.generation) << 32) | (index as u64 + 1);
    if let Some(released) = table.released_traps.as_mut() {
        released.remove(&handle);
    }
    handle
}

/// `cb.release()`: first runs the calls other threads already queued for the callback, then
/// drops its closure. Later calls from C trap with `E3022`. Releasing again does nothing.
///
/// # Safety
/// Must run on a thread with an Avocet runtime; `handle` must come from
/// [`avocet_callback_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_callback_release(handle: u64) {
    unsafe { drain(Some(handle)) };
    let closure = {
        let mut table = lock(&TABLE);
        let Some((index, generation)) = split(handle) else {
            return;
        };
        let Some(slot) = table.slots.get_mut(index) else {
            return;
        };
        if slot.generation != generation || slot.closure == 0 {
            return;
        }
        let closure = slot.closure;
        let released_trap = slot.trap;
        slot.closure = 0;
        slot.trap = 0;
        slot.generation = slot.generation.checked_add(1).unwrap_or(1);
        table.free.push(index);
        table.record_released_trap(handle, released_trap);
        closure
    };
    unsafe { avocet_closure_drop(closure as *mut u8) };
}

/// Runs a synchronous callback: `closure` is the user data C passed back. Captured strings and
/// lists stay pinned while it runs.
///
/// # Safety
/// `closure` must be a live closure that `replay` was generated for; `args` must hold its
/// argument words and `ret` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_callback_sync(
    closure: *const u8,
    replay: Replay,
    args: *const u64,
    ret: *mut u64,
) {
    unsafe {
        pin_closure_captures(closure, true);
        replay(closure, args, ret);
        pin_closure_captures(closure, false);
    }
}

/// Runs or queues a call of the retained callback `handle` (D3). On the registering thread the
/// call runs at once. From another thread it is queued with a copy of its `nargs` argument
/// words; when `wants_reply` is non-zero the C thread waits until the registering thread has
/// run it in [`avocet_callback_poll`] and receives its result in `ret`. A call through a
/// released handle on the registering thread traps (`E3022`); `ret` then keeps its value.
///
/// # Safety
/// `replay` must be generated for the callback's function type, `args` must hold `nargs` words
/// and `ret` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_callback_dispatch(
    handle: u64,
    replay: Replay,
    args: *const u64,
    nargs: u64,
    ret: *mut u64,
    wants_reply: i64,
) {
    let me = thread::current().id();
    let (live, owner, trap) = {
        let table = lock(&TABLE);
        match table.live(handle) {
            Some((closure, owner)) => {
                if owner == me {
                    // Keep the closure alive even if the callback releases itself.
                    unsafe { avocet_dup(closure as *mut u8) };
                }
                (Some(closure), Some(owner), 0)
            }
            None => (None, table.owner(handle), table.trap(handle)),
        }
    };
    match (live, owner) {
        (Some(closure), Some(owner)) if owner == me => unsafe {
            replay(closure as *const u8, args, ret);
            avocet_closure_drop(closure as *mut u8);
        },
        (_, Some(owner)) if owner != me => {
            let words = unsafe { std::slice::from_raw_parts(args, nargs as usize) }.to_vec();
            let reply = (wants_reply != 0).then(|| {
                Arc::new(Reply {
                    word: Mutex::new(None),
                    ready: Condvar::new(),
                })
            });
            lock(&QUEUE).push_back(Pending {
                handle,
                owner,
                replay,
                args: words,
                reply: reply.clone(),
            });
            if let Some(reply) = reply {
                let mut word = lock(&reply.word);
                while word.is_none() {
                    word = reply
                        .ready
                        .wait(word)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                unsafe { ret.write(word.unwrap_or(0)) };
            }
        }
        _ => raise_trap(trap),
    }
}

/// `ffi.poll_callbacks()`: runs, in arrival order, the calls other threads queued for this
/// thread's callbacks and returns how many ran. A call through a released handle traps
/// (`E3022`); draining stops at it and at a call that trapped.
///
/// # Safety
/// Must run on a thread with an Avocet runtime.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_callback_poll() -> i64 {
    unsafe { drain(None) }
}

/// Runs the queued calls of this thread, of `only` when given. See [`avocet_callback_poll`].
unsafe fn drain(only: Option<u64>) -> i64 {
    let me = thread::current().id();
    let mut ran = 0;
    loop {
        let next = {
            let mut queue = lock(&QUEUE);
            let at = queue
                .iter()
                .position(|p| p.owner == me && only.is_none_or(|h| h == p.handle));
            at.and_then(|i| queue.remove(i))
        };
        let Some(call) = next else {
            return ran;
        };
        let (closure, trap) = {
            let table = lock(&TABLE);
            let closure = table.live(call.handle).map(|(closure, _)| {
                unsafe { avocet_dup(closure as *mut u8) };
                closure
            });
            (closure, table.trap(call.handle))
        };
        let Some(closure) = closure else {
            if let Some(reply) = &call.reply {
                reply.send(0);
            }
            raise_trap(trap);
            return ran;
        };
        let mut word = 0u64;
        unsafe {
            (call.replay)(closure as *const u8, call.args.as_ptr(), &mut word);
            avocet_closure_drop(closure as *mut u8);
        }
        if let Some(reply) = &call.reply {
            reply.send(word);
        }
        ran += 1;
        if has_trap() {
            return ran;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::values::avocet_closure_new_v1;

    #[test]
    fn released_callback_traps_stay_bounded_across_one_million_cycles() {
        let closure = unsafe { avocet_closure_new_v1(0x1234, std::ptr::null(), std::ptr::null()) };
        let mut first_handle = 0u64;
        let mut last_handle = 0u64;
        let total = 1_000_000u64;
        for i in 0..total {
            let trap = AotTrapKind::CallbackReleased.with_id((i % 1000 + 1) as u32);
            let h = unsafe { avocet_callback_new(closure, trap) };
            if i == 0 {
                first_handle = h;
            }
            if i + 1 == total {
                last_handle = h;
            }
            unsafe { avocet_callback_release(h) };
        }
        unsafe { avocet_closure_drop(closure) };

        let table = lock(&TABLE);
        let trap_count = table.released_traps.as_ref().map_or(0, HashMap::len);
        assert!(
            trap_count <= MAX_RELEASED_TRAPS,
            "released trap metadata grew past cap: {trap_count} > {MAX_RELEASED_TRAPS}"
        );
        assert!(
            table.released_order.len() <= MAX_RELEASED_TRAPS,
            "released trap eviction queue grew past cap: {}",
            table.released_order.len()
        );
        // Most recently released handle preserves its exact call-site trap operand.
        assert_eq!(
            table.trap(last_handle),
            AotTrapKind::CallbackReleased.with_id(((total - 1) % 1000 + 1) as u32)
        );
        // Evicted old handle falls back to the generic E3022 CallbackReleased trap.
        assert_eq!(
            table.trap(first_handle),
            AotTrapKind::CallbackReleased.with_id(0)
        );
    }
}
