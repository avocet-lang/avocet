//! Generational Arena (`std.arena.Pool<T>`) and Value Handle (`Id<T>`) for cyclic data structures
//! (Week 26, RFC-0001 §5.1).
//!
//! Because Avocet's second-class reference rules forbid heap pointer cycles, cyclic graphs,
//! doubly-linked lists, and DOM trees store nodes contiguously in a `Pool<T>` and connect
//! nodes using lightweight 128-bit value handles with a pool identity and generational index.
//!
//! ## Safety & Performance Properties
//!
//! - **Zero pointer cycles / zero memory leaks**: Dropping `Pool<T>` deterministically drops
//!   every live node in O(N) time regardless of graph cycles.
//! - **ABA / stale-handle protection**: Removing a node increments its slot's `generation`
//!   counter; reusing that slot for a later `insert` assigns the new generation, so any
//!   stale `Id<T>` returns `None` (`none`) instead of aliasing the new node.
//! - **Zero RC on `Id<T>`**: the handle is two 64-bit words, with no heap allocation.
//! - **Cache locality**: Nodes live in a contiguous `Vec<Slot<T>>`.

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::mem::{align_of, size_of};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use crate::alloc::{avocet_alloc, avocet_drop_with_dtor};
use crate::collections::ElemSizeFn;

/// Lightweight 128-bit generational value handle referencing a slot inside [`Pool<T>`].
///
/// Stores the issuing pool identity and `(index: u32, generation: u32)` with zero heap allocation
/// and zero RC overhead.
#[repr(C)]
pub struct Id<T> {
    pool_id: u64,
    index: u32,
    generation: u32,
    _marker: PhantomData<fn() -> T>,
}

const _: () = {
    assert!(size_of::<Id<u64>>() == 16);
    assert!(align_of::<Id<u64>>() == 8);
};

static NEXT_POOL_ID: AtomicU64 = AtomicU64::new(1);

fn allocate_pool_id() -> u64 {
    let mut next = NEXT_POOL_ID.load(AtomicOrdering::Relaxed);
    loop {
        assert!(
            next != 0 && next != u64::MAX,
            "std.arena.Pool: pool identity space exhausted"
        );
        match NEXT_POOL_ID.compare_exchange_weak(
            next,
            next + 1,
            AtomicOrdering::Relaxed,
            AtomicOrdering::Relaxed,
        ) {
            Ok(_) => return next,
            Err(observed) => next = observed,
        }
    }
}

impl<T> Copy for Id<T> {}

impl<T> Clone for Id<T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> PartialEq for Id<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.pool_id == other.pool_id
            && self.index == other.index
            && self.generation == other.generation
    }
}

impl<T> Eq for Id<T> {}

impl<T> PartialOrd for Id<T> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for Id<T> {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.pool_id
            .cmp(&other.pool_id)
            .then_with(|| self.index.cmp(&other.index))
            .then_with(|| self.generation.cmp(&other.generation))
    }
}

impl<T> Hash for Id<T> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.pool_id.hash(state);
        self.index.hash(state);
        self.generation.hash(state);
    }
}

impl<T> fmt::Debug for Id<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Id(pool={}, idx={}, gen={})",
            self.pool_id, self.index, self.generation
        )
    }
}

impl<T> Id<T> {
    /// Creates an [`Id<T>`] from raw `(index, generation)` fields.
    #[inline]
    pub const fn from_parts(pool_id: u64, index: u32, generation: u32) -> Self {
        Self {
            pool_id,
            index,
            generation,
            _marker: PhantomData,
        }
    }

    #[inline]
    pub const fn pool_id(self) -> u64 {
        self.pool_id
    }

    /// Returns the 0-based slot index within the owning [`Pool<T>`].
    #[inline]
    pub const fn index(self) -> u32 {
        self.index
    }

    /// Returns the ABA-protection generation tag of this handle.
    #[inline]
    pub const fn generation(self) -> u32 {
        self.generation
    }

    /// Packs this handle into a single 64-bit integer `(generation << 32) | index`.
    #[inline]
    pub const fn to_raw_u64(self) -> u64 {
        ((self.generation as u64) << 32) | (self.index as u64)
    }

    /// Unpacks an [`Id<T>`] from a 64-bit integer produced by [`Self::to_raw_u64`].
    #[inline]
    pub const fn from_raw_parts(pool_id: u64, raw: u64) -> Self {
        Self::from_parts(pool_id, raw as u32, (raw >> 32) as u32)
    }
}

#[derive(Clone, Debug)]
struct Slot<T> {
    generation: u32,
    value: Option<T>,
}

/// Contiguous generational arena (`std.arena.Pool<T>`) for cycle-safe graphs, doubly-linked
/// lists, and DOM trees (RFC-0001 §5.1).
#[derive(Clone, Debug)]
pub struct Pool<T> {
    pool_id: u64,
    slots: Vec<Slot<T>>,
    free_list: Vec<u32>,
    len: usize,
}

impl<T> Default for Pool<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn next_generation(gen_cur: u32) -> u32 {
    let next = gen_cur.wrapping_add(1);
    if next == 0 { 1 } else { next }
}

impl<T> Pool<T> {
    /// Creates an empty generational arena.
    pub fn new() -> Self {
        Self {
            pool_id: allocate_pool_id(),
            slots: Vec::new(),
            free_list: Vec::new(),
            len: 0,
        }
    }

    /// Creates an empty generational arena with pre-allocated slot capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            pool_id: allocate_pool_id(),
            slots: Vec::with_capacity(capacity),
            free_list: Vec::new(),
            len: 0,
        }
    }

    /// Inserts `value` into the arena and returns its generational [`Id<T>`].
    ///
    /// Reuses a previously freed slot when available (with an incremented generation so
    /// stale handles can never alias the newly inserted element).
    pub fn insert(&mut self, value: T) -> Id<T> {
        self.len += 1;
        if let Some(idx) = self.free_list.pop() {
            let slot = &mut self.slots[idx as usize];
            debug_assert!(slot.value.is_none());
            slot.value = Some(value);
            Id::from_parts(self.pool_id, idx, slot.generation)
        } else {
            let idx = u32::try_from(self.slots.len()).expect("std.arena.Pool: slot index overflow");
            let generation = 1u32;
            self.slots.push(Slot {
                generation,
                value: Some(value),
            });
            Id::from_parts(self.pool_id, idx, generation)
        }
    }

    /// Returns `true` if `id` currently refers to a live element in this pool.
    #[inline]
    pub fn contains(&self, id: Id<T>) -> bool {
        id.pool_id == self.pool_id
            && self
                .slots
                .get(id.index as usize)
                .is_some_and(|slot| slot.generation == id.generation && slot.value.is_some())
    }

    /// Returns a shared reference to the element identified by `id`, or `None` if `id` is
    /// out-of-bounds or stale (removed/reused).
    #[inline]
    pub fn get(&self, id: Id<T>) -> Option<&T> {
        if id.pool_id != self.pool_id {
            return None;
        }
        let slot = self.slots.get(id.index as usize)?;
        if slot.generation == id.generation {
            slot.value.as_ref()
        } else {
            None
        }
    }

    /// Returns a mutable reference to the element identified by `id`, or `None` if stale.
    #[inline]
    pub fn get_mut(&mut self, id: Id<T>) -> Option<&mut T> {
        if id.pool_id != self.pool_id {
            return None;
        }
        let slot = self.slots.get_mut(id.index as usize)?;
        if slot.generation == id.generation {
            slot.value.as_mut()
        } else {
            None
        }
    }

    /// Replaces the live value at `id` in-place, returning `true` if `id` was valid.
    #[inline]
    pub fn set(&mut self, id: Id<T>, value: T) -> bool {
        if let Some(slot) = self.get_mut(id) {
            *slot = value;
            true
        } else {
            false
        }
    }

    /// Removes and returns the value at `id`, incrementing the slot's generation so all
    /// existing copies of `id` immediately become stale.
    pub fn remove(&mut self, id: Id<T>) -> Option<T> {
        if id.pool_id != self.pool_id {
            return None;
        }
        let slot = self.slots.get_mut(id.index as usize)?;
        if slot.generation != id.generation {
            return None;
        }
        let val = slot.value.take()?;
        slot.generation = next_generation(slot.generation);
        self.free_list.push(id.index);
        self.len -= 1;
        Some(val)
    }

    /// Removes all elements from the pool while bumping generations of occupied slots so
    /// every previously issued [`Id<T>`] becomes permanently invalid.
    pub fn clear(&mut self) {
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if slot.value.take().is_some() {
                slot.generation = next_generation(slot.generation);
                self.free_list.push(idx as u32);
            }
        }
        self.len = 0;
    }

    /// Returns the number of live elements currently stored in the pool.
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns the total allocated slot capacity of the pool.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.slots.capacity()
    }

    /// Returns `true` if the pool contains zero live elements.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Iterates over all live `(Id<T>, &T)` pairs in slot order.
    pub fn iter(&self) -> impl Iterator<Item = (Id<T>, &T)> {
        self.slots.iter().enumerate().filter_map(|(i, slot)| {
            slot.value
                .as_ref()
                .map(|v| (Id::from_parts(self.pool_id, i as u32, slot.generation), v))
        })
    }

    /// Iterates over all live [`Id<T>`] handles in slot order.
    pub fn ids(&self) -> impl Iterator<Item = Id<T>> + '_ {
        self.slots.iter().enumerate().filter_map(|(i, slot)| {
            slot.value
                .as_ref()
                .map(|_| Id::from_parts(self.pool_id, i as u32, slot.generation))
        })
    }

    /// Iterates over all live `(Id<T>, &mut T)` pairs in slot order.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (Id<T>, &mut T)> {
        self.slots.iter_mut().enumerate().filter_map(|(i, slot)| {
            let gen_id = slot.generation;
            slot.value
                .as_mut()
                .map(|v| (Id::from_parts(self.pool_id, i as u32, gen_id), v))
        })
    }
}

// ============================================================================
// C-ABI Perceus-Heap-Backed `Pool<i64>` Runtime Entry Points
// ============================================================================

struct AvocetArenaBox {
    pool: Pool<i64>,
    /// How the pool releases the values it owns (see [`avocet_arena_new_owned`]).
    release: ElemRelease,
}

/// The release of one pool value: nothing for plain words (and for pools the tree translator
/// creates, which never count references), the string drop, or a heap box of `size` bytes, or
/// of the size `sizer` measures, whose children `scan` releases on the deferred free-list.
#[derive(Clone, Copy)]
struct ElemRelease {
    kind: i64,
    size: usize,
    sizer: Option<ElemSizeFn>,
    scan: Option<crate::deferred::ChildScanFn>,
}

const RELEASE_NONE: i64 = 0;
const RELEASE_STR: i64 = 1;
const RELEASE_BOX: i64 = 2;

impl ElemRelease {
    const NONE: ElemRelease = ElemRelease {
        kind: RELEASE_NONE,
        size: 0,
        sizer: None,
        scan: None,
    };

    /// Drops the pool's reference to `value`; a box that dies waits on the deferred list.
    unsafe fn release(self, value: i64) {
        match self.kind {
            RELEASE_STR => unsafe {
                crate::collections::avocet_str_drop(value as *mut u8);
            },
            RELEASE_BOX if value != 0 => unsafe {
                let value = value as *mut u8;
                crate::deferred::avocet_enqueue_deferred_child(
                    value,
                    self.sizer.map_or(self.size, |sizer| sizer(value)),
                    8,
                    self.scan,
                );
            },
            _ => {}
        }
    }

    /// Releases every live value of `pool`.
    unsafe fn release_all(self, pool: &Pool<i64>) {
        if self.kind == RELEASE_NONE {
            return;
        }
        for (_, &value) in pool.iter() {
            unsafe { self.release(value) };
        }
    }
}

unsafe extern "C" fn drop_arena_box(payload: *mut u8) {
    let a = unsafe { &*(payload as *const AvocetArenaBox) };
    unsafe { a.release.release_all(&a.pool) };
    unsafe { ptr::drop_in_place(payload as *mut AvocetArenaBox) };
}

/// Allocates a new Perceus-managed `std.arena.Pool` (carrying an 8-byte `ObjHeader`).
#[unsafe(no_mangle)]
pub extern "C" fn avocet_arena_new(initial_cap: usize) -> *mut u8 {
    let payload = avocet_alloc(size_of::<AvocetArenaBox>(), align_of::<AvocetArenaBox>());
    unsafe {
        ptr::write(
            payload as *mut AvocetArenaBox,
            AvocetArenaBox {
                pool: Pool::with_capacity(initial_cap),
                release: ElemRelease::NONE,
            },
        );
    }
    crate::alloc::register_alloc_dtor(payload, drop_arena_box);
    payload
}

/// Whether `arena` owns references to its values (see [`avocet_arena_new_owned`]). A pool the
/// tree translator created does not: native code that receives one must neither release a
/// value it replaces nor take over the reference of a value it removes.
///
/// # Safety
/// `arena` must be null or a valid pointer returned by [`avocet_arena_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_owns(arena: *mut u8) -> i64 {
    i64::from(
        !arena.is_null()
            && unsafe { (*(arena as *const AvocetArenaBox)).release.kind } != RELEASE_NONE,
    )
}

/// Allocates a `std.arena.Pool` that owns one reference to each value it holds, for native
/// code that counts references. `kind` is `0` for plain words, `1` for strings and `2` for
/// heap boxes of `size` bytes released through `scan`. Clearing or dropping the pool and
/// [`avocet_arena_replace`] release the values it lets go of.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_arena_new_owned(
    initial_cap: usize,
    kind: i64,
    size: usize,
    scan: Option<crate::deferred::ChildScanFn>,
) -> *mut u8 {
    let arena = avocet_arena_new(initial_cap);
    let a = unsafe { &mut *(arena as *mut AvocetArenaBox) };
    a.release = ElemRelease {
        kind,
        size,
        sizer: None,
        scan,
    };
    arena
}

/// [`avocet_arena_new_owned`] for heap boxes of varying size, such as enum boxes of variants
/// with different payload counts: `sizer` measures each value, as in
/// [`avocet_list_drop_sized`](crate::collections::avocet_list_drop_sized).
#[unsafe(no_mangle)]
pub extern "C" fn avocet_arena_new_sized(
    initial_cap: usize,
    sizer: ElemSizeFn,
    scan: Option<crate::deferred::ChildScanFn>,
) -> *mut u8 {
    let arena = avocet_arena_new(initial_cap);
    let a = unsafe { &mut *(arena as *mut AvocetArenaBox) };
    a.release = ElemRelease {
        kind: RELEASE_BOX,
        size: 0,
        sizer: Some(sizer),
        scan,
    };
    arena
}

/// Stores `val` at `raw_id` and returns the value it displaces, which the caller owns. A
/// stale handle stores nothing and returns `val` itself, so the caller releases the returned
/// word either way.
///
/// # Safety
/// `arena` must be null or a valid pointer returned by [`avocet_arena_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_replace(
    arena: *mut u8,
    pool_id: u64,
    raw_id: u64,
    val: i64,
) -> i64 {
    if arena.is_null() {
        return val;
    }
    let a = unsafe { &mut *(arena as *mut AvocetArenaBox) };
    match a.pool.get_mut(Id::from_raw_parts(pool_id, raw_id)) {
        Some(slot) => std::mem::replace(slot, val),
        None => val,
    }
}

/// Inserts a 64-bit slot value into `arena`, returns its packed slot word, and writes its pool
/// identity to `out_pool_id` when that pointer is non-null.
///
/// # Safety
/// `arena` must be a valid pointer returned by [`avocet_arena_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_insert(
    arena: *mut u8,
    val: i64,
    out_pool_id: *mut u64,
) -> u64 {
    if arena.is_null() {
        return 0;
    }
    let a = unsafe { &mut *(arena as *mut AvocetArenaBox) };
    let id = a.pool.insert(val);
    if !out_pool_id.is_null() {
        unsafe { *out_pool_id = id.pool_id() };
    }
    id.to_raw_u64()
}

/// Returns `1` if `raw_id` currently points to a live slot in `arena`, `0` otherwise.
///
/// # Safety
/// `arena` must be null or a valid pointer returned by [`avocet_arena_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_contains(arena: *const u8, pool_id: u64, raw_id: u64) -> i64 {
    if arena.is_null() {
        return 0;
    }
    let a = unsafe { &*(arena as *const AvocetArenaBox) };
    i64::from(a.pool.contains(Id::from_raw_parts(pool_id, raw_id)))
}

/// Reads the 64-bit value at `raw_id` into `*out_val`, returning `1` if live or `0` if stale.
///
/// # Safety
/// `arena` must be null or a valid pointer returned by [`avocet_arena_new`]; if `out_val` is
/// non-null, it must be valid for writes of `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_get(
    arena: *const u8,
    pool_id: u64,
    raw_id: u64,
    out_val: *mut i64,
) -> i64 {
    if arena.is_null() {
        return 0;
    }
    let a = unsafe { &*(arena as *const AvocetArenaBox) };
    match a.pool.get(Id::from_raw_parts(pool_id, raw_id)) {
        Some(&v) => {
            if !out_val.is_null() {
                unsafe { *out_val = v };
            }
            1
        }
        None => 0,
    }
}

/// Updates the value at `raw_id` in-place, returning `1` on success or `0` if stale.
///
/// # Safety
/// `arena` must be null or a valid pointer returned by [`avocet_arena_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_set(
    arena: *mut u8,
    pool_id: u64,
    raw_id: u64,
    val: i64,
) -> i64 {
    if arena.is_null() {
        return 0;
    }
    let a = unsafe { &mut *(arena as *mut AvocetArenaBox) };
    i64::from(a.pool.set(Id::from_raw_parts(pool_id, raw_id), val))
}

/// Removes the slot at `raw_id` (bumping generation), writing the removed value to `*out_val`
/// and returning `1` if present or `0` if stale.
///
/// # Safety
/// `arena` must be null or a valid pointer returned by [`avocet_arena_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_remove(
    arena: *mut u8,
    pool_id: u64,
    raw_id: u64,
    out_val: *mut i64,
) -> i64 {
    if arena.is_null() {
        return 0;
    }
    let a = unsafe { &mut *(arena as *mut AvocetArenaBox) };
    match a.pool.remove(Id::from_raw_parts(pool_id, raw_id)) {
        Some(v) => {
            if !out_val.is_null() {
                unsafe { *out_val = v };
            }
            1
        }
        None => 0,
    }
}

/// Returns the number of live elements currently stored in `arena` (`0` if null).
///
/// # Safety
/// `arena` must be null or a valid pointer returned by [`avocet_arena_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_len(arena: *const u8) -> i64 {
    if arena.is_null() {
        return 0;
    }
    let a = unsafe { &*(arena as *const AvocetArenaBox) };
    a.pool.len() as i64
}

/// Clears all elements from `arena` while invalidating all previously issued handles.
///
/// # Safety
/// `arena` must be null or a valid pointer returned by [`avocet_arena_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_clear(arena: *mut u8) {
    if arena.is_null() {
        return;
    }
    let a = unsafe { &mut *(arena as *mut AvocetArenaBox) };
    unsafe { a.release.release_all(&a.pool) };
    a.pool.clear();
    crate::deferred::avocet_drain_deferred(usize::MAX);
}

/// A new pool holding the values of `arena` under the same handles, for MVS copy-on-write: an
/// update of a shared pool goes to a copy of its own. A pool that owns its values gives the
/// copy a reference to each.
///
/// # Safety
/// `arena` must be a valid pointer returned by [`avocet_arena_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_clone(arena: *const u8) -> *mut u8 {
    let copy = avocet_arena_new(0);
    if arena.is_null() {
        return copy;
    }
    let src = unsafe { &*(arena as *const AvocetArenaBox) };
    let dst = unsafe { &mut *(copy as *mut AvocetArenaBox) };
    dst.pool = src.pool.clone();
    dst.release = src.release;
    if src.release.kind != RELEASE_NONE {
        for (_, &value) in src.pool.iter() {
            unsafe { crate::alloc::avocet_dup(value as *mut u8) };
        }
    }
    copy
}

/// MVS copy-on-write of a pool, for generated code without a pool layout of its own: `arena`
/// itself if it is unique, otherwise a copy ([`avocet_arena_clone`]), after releasing the
/// caller's reference to the original, which keeps its other owners.
///
/// # Safety
/// `arena` must be null or a valid pointer returned by [`avocet_arena_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_cow_pool(arena: *mut u8) -> *mut u8 {
    if arena.is_null() {
        return arena;
    }
    let hdr = unsafe { &*crate::alloc::header_ptr_const(arena) };
    if hdr.is_unique() {
        return arena;
    }
    let copy = unsafe { avocet_arena_clone(arena) };
    let _ = hdr.drop_ref();
    copy
}

/// Drops a Perceus-managed `std.arena.Pool`, freeing its backing slots when the last owner drops.
///
/// # Safety
/// `arena` must be null or a valid pointer returned by [`avocet_arena_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_drop(arena: *mut u8) -> bool {
    let freed = unsafe {
        avocet_drop_with_dtor(
            arena,
            size_of::<AvocetArenaBox>(),
            align_of::<AvocetArenaBox>(),
            Some(drop_arena_box),
        )
    };
    // The values the pool released wait on the deferred list.
    crate::deferred::avocet_drain_deferred(usize::MAX);
    freed
}

#[cfg(test)]
mod identity_tests {
    use super::Pool;

    #[test]
    fn pool_ids_are_distinct_and_foreign_ids_are_rejected() {
        let mut left = Pool::new();
        let mut right = Pool::new();
        let id = left.insert("left");
        let right_id = right.insert("right");

        assert_ne!(id.pool_id(), right_id.pool_id());
        assert_eq!(left.get(id), Some(&"left"));
        assert_eq!(right.get(id), None);
        assert!(!right.contains(id));
        assert!(!right.set(id, "wrong"));
        assert_eq!(right.remove(id), None);
    }

    #[test]
    fn pool_clone_preserves_identity_and_pre_copy_ids() {
        let mut original = Pool::new();
        let id = original.insert(10);
        let mut copy = original.clone();

        assert_eq!(copy.get(id), Some(&10));
        assert_eq!(original.pool_id, copy.pool_id);
        assert_eq!(original.insert(20).pool_id(), copy.insert(30).pool_id());
    }
}

#[cfg(test)]
mod release_tests {
    use super::*;
    use crate::alloc::{avocet_drop, avocet_dup};

    /// The size of a test box: its first word counts the words after it.
    unsafe extern "C" fn measure(value: *mut u8) -> usize {
        8 + 8 * unsafe { *(value as *const usize) }
    }

    fn boxed(words: usize) -> *mut u8 {
        let payload = avocet_alloc(8 + 8 * words, 8);
        unsafe { *(payload as *mut usize) = words };
        payload
    }

    #[test]
    fn a_sized_pool_releases_boxes_of_different_sizes() {
        let values = [boxed(0), boxed(1), boxed(3)];
        let pool = avocet_arena_new_sized(0, measure, None);
        unsafe {
            for value in values {
                avocet_dup(value);
                avocet_arena_insert(pool, value as i64, ptr::null_mut());
            }
            assert_eq!(avocet_arena_owns(pool), 1);
            let copy = avocet_arena_clone(pool);
            avocet_arena_clear(pool);
            assert!(avocet_arena_drop(pool));
            for value in values {
                assert!(
                    !crate::avocet_is_unique(value),
                    "the copy keeps its reference"
                );
            }
            assert!(avocet_arena_drop(copy));
            for (value, words) in values.into_iter().zip([0, 1, 3]) {
                assert!(crate::avocet_is_unique(value));
                assert!(avocet_drop(value, 8 + 8 * words, 8));
            }
        }
    }
}
