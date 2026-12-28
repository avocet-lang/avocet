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
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use crate::alloc::{avocet_alloc, avocet_drop_with_dtor};
use crate::values::{
    IndirectSlot, Inline8Slot, Inline16Slot, RawSlot, StoragePolicy, ValueDescriptorV1,
    ZeroSizedSlot,
};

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

/// Exhaustion cause defined by RFC-0023 (`E3026`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PoolExhaustionKind {
    /// No reusable free slot and no fresh `u32` slot index remain in `Pool.insert`.
    Slot,
    /// Process-wide nonzero `u64` pool identity space is exhausted in `Pool.new`/`with_capacity`.
    Pool,
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok())
}

fn test_pool_id_limit() -> Option<u64> {
    static LIMIT: OnceLock<Option<u64>> = OnceLock::new();
    *LIMIT.get_or_init(|| env_u64("AVOCET_TEST_POOL_ID_LIMIT"))
}

fn test_pool_max_slots() -> Option<u64> {
    static LIMIT: OnceLock<Option<u64>> = OnceLock::new();
    *LIMIT.get_or_init(|| env_u64("AVOCET_TEST_POOL_MAX_SLOTS"))
}

fn test_pool_initial_generation() -> u32 {
    static GEN: OnceLock<u32> = OnceLock::new();
    *GEN.get_or_init(|| {
        env_u64("AVOCET_TEST_POOL_INITIAL_GENERATION")
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v >= 1)
            .unwrap_or(1)
    })
}

fn try_allocate_pool_id_from(counter: &AtomicU64, limit: u64) -> Result<u64, PoolExhaustionKind> {
    let mut next = counter.load(AtomicOrdering::Relaxed);
    loop {
        if next == 0 || next > limit {
            return Err(PoolExhaustionKind::Pool);
        }
        let after = if next == u64::MAX { 0 } else { next + 1 };
        match counter.compare_exchange_weak(
            next,
            after,
            AtomicOrdering::Relaxed,
            AtomicOrdering::Relaxed,
        ) {
            Ok(_) => return Ok(next),
            Err(observed) => next = observed,
        }
    }
}

fn try_allocate_pool_id() -> Result<u64, PoolExhaustionKind> {
    let limit = test_pool_id_limit().unwrap_or(u64::MAX);
    try_allocate_pool_id_from(&NEXT_POOL_ID, limit)
}

fn allocate_pool_id() -> u64 {
    try_allocate_pool_id().expect("E3026 pool_identity_exhausted: pool identity space exhausted")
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
    /// `1..=u32::MAX` for `Live(g)` / `Free(g)`; `0` is the internal sentinel for `Retired`
    /// slots (RFC-0023) and is never issued in a live `Id<T>`.
    ///
    /// Invariant: a slot with generation `0` holds no value, because `remove` and `clear_with`
    /// take the value before retiring the slot. Lookups therefore need no separate check for a
    /// generation-`0` handle: it either names a `Retired` slot, whose value is `None`, or does
    /// not match the slot's generation.
    generation: u32,
    value: Option<T>,
}

/// Contiguous generational arena (`std.arena.Pool<T>`) for cycle-safe graphs, doubly-linked
/// lists, and DOM trees (RFC-0001 §5.1, RFC-0023).
#[derive(Clone, Debug)]
pub struct Pool<T> {
    pool_id: u64,
    slots: Vec<Slot<T>>,
    free_list: Vec<u32>,
    len: usize,
    max_slots: u64,
    initial_generation: u32,
}

impl<T> Default for Pool<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// Advances a live slot's generation on removal or `clear` (RFC-0023): returns `Some(g + 1)`
/// when `g < u32::MAX` (slot becomes `Free(g + 1)`), or `None` when `g == u32::MAX` (slot
/// becomes permanently `Retired` with sentinel generation `0` and is excluded from the free list).
#[inline]
fn next_generation_or_retire(gen_cur: u32) -> Option<u32> {
    gen_cur.checked_add(1)
}

impl<T> Pool<T> {
    fn default_max_slots() -> u64 {
        test_pool_max_slots().unwrap_or(u64::from(u32::MAX) + 1)
    }

    /// Creates an empty generational arena, failing with [`PoolExhaustionKind::Pool`] if the
    /// process-wide `u64` pool identity space is exhausted.
    pub fn try_new() -> Result<Self, PoolExhaustionKind> {
        Self::try_with_capacity(0)
    }

    /// Creates an empty generational arena with pre-allocated slot capacity, failing with
    /// [`PoolExhaustionKind::Pool`] if the process-wide `u64` pool identity space is exhausted.
    pub fn try_with_capacity(capacity: usize) -> Result<Self, PoolExhaustionKind> {
        let pool_id = try_allocate_pool_id()?;
        Ok(Self {
            pool_id,
            slots: Vec::with_capacity(capacity),
            free_list: Vec::new(),
            len: 0,
            max_slots: Self::default_max_slots(),
            initial_generation: test_pool_initial_generation(),
        })
    }

    /// Creates an empty generational arena.
    pub fn new() -> Self {
        Self {
            pool_id: allocate_pool_id(),
            slots: Vec::new(),
            free_list: Vec::new(),
            len: 0,
            max_slots: Self::default_max_slots(),
            initial_generation: test_pool_initial_generation(),
        }
    }

    /// Creates an empty generational arena with pre-allocated slot capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            pool_id: allocate_pool_id(),
            slots: Vec::with_capacity(capacity),
            free_list: Vec::new(),
            len: 0,
            max_slots: Self::default_max_slots(),
            initial_generation: test_pool_initial_generation(),
        }
    }

    /// Inserts `value` into the arena and returns its generational [`Id<T>`], or returns the
    /// untouched `value` with [`PoolExhaustionKind::Slot`] if no reusable free slot and no
    /// fresh `u32` slot index remain (RFC-0023).
    pub fn try_insert(&mut self, value: T) -> Result<Id<T>, (PoolExhaustionKind, T)> {
        if let Some(idx) = self.free_list.pop() {
            let slot = &mut self.slots[idx as usize];
            debug_assert!(slot.generation != 0 && slot.value.is_none());
            slot.value = Some(value);
            self.len += 1;
            Ok(Id::from_parts(self.pool_id, idx, slot.generation))
        } else {
            let cur_len = self.slots.len() as u64;
            if cur_len >= self.max_slots || u32::try_from(self.slots.len()).is_err() {
                return Err((PoolExhaustionKind::Slot, value));
            }
            let idx = self.slots.len() as u32;
            let generation = self.initial_generation;
            debug_assert!(generation != 0);
            self.slots.push(Slot {
                generation,
                value: Some(value),
            });
            self.len += 1;
            Ok(Id::from_parts(self.pool_id, idx, generation))
        }
    }

    /// Inserts `value` into the arena and returns its generational [`Id<T>`].
    ///
    /// Reuses a previously freed slot when available (never a retired slot).
    pub fn insert(&mut self, value: T) -> Id<T> {
        self.try_insert(value).unwrap_or_else(|_| {
            panic!("E3026 pool_slot_identity_exhausted: std.arena.Pool slot index overflow")
        })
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
    /// out-of-bounds, stale (removed/reused), or retired.
    #[inline]
    pub fn get(&self, id: Id<T>) -> Option<&T> {
        if id.pool_id != self.pool_id {
            return None;
        }
        let slot = self.slots.get(id.index as usize)?;
        debug_assert!(slot.generation != 0 || slot.value.is_none());
        if slot.generation == id.generation {
            slot.value.as_ref()
        } else {
            None
        }
    }

    /// Returns a mutable reference to the element identified by `id`, or `None` if stale or retired.
    #[inline]
    pub fn get_mut(&mut self, id: Id<T>) -> Option<&mut T> {
        if id.pool_id != self.pool_id {
            return None;
        }
        let slot = self.slots.get_mut(id.index as usize)?;
        debug_assert!(slot.generation != 0 || slot.value.is_none());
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

    /// Removes and returns the value at `id`, incrementing the slot's generation (or retiring
    /// it permanently at `u32::MAX`) so all existing copies of `id` immediately become stale.
    pub fn remove(&mut self, id: Id<T>) -> Option<T> {
        if id.pool_id != self.pool_id {
            return None;
        }
        let slot = self.slots.get_mut(id.index as usize)?;
        debug_assert!(slot.generation != 0 || slot.value.is_none());
        if slot.generation != id.generation {
            return None;
        }
        let val = slot.value.take()?;
        match next_generation_or_retire(slot.generation) {
            Some(next) => {
                slot.generation = next;
                self.free_list.push(id.index);
            }
            None => {
                // Permanently retired: generation sentinel 0 and excluded from free_list.
                slot.generation = 0;
            }
        }
        self.len -= 1;
        Some(val)
    }

    /// Removes all live elements from the pool while bumping generations of occupied slots
    /// (retiring any at `u32::MAX`) and leaving existing `Free` and `Retired` slots unchanged.
    pub fn clear(&mut self) {
        self.clear_with(drop);
    }

    /// [`Self::clear`], handing each removed value to `release`.
    fn clear_with(&mut self, mut release: impl FnMut(T)) {
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if let Some(value) = slot.value.take() {
                match next_generation_or_retire(slot.generation) {
                    Some(next) => {
                        slot.generation = next;
                        self.free_list.push(idx as u32);
                    }
                    None => {
                        slot.generation = 0;
                    }
                }
                release(value);
            }
        }
        self.len = 0;
    }

    /// An empty pool with the identity and limits of `self`, to be filled by
    /// [`Self::try_clone_into`]. It does not consume a pool identity.
    fn empty_copy(&self) -> Self {
        Self {
            pool_id: self.pool_id,
            slots: Vec::new(),
            free_list: Vec::new(),
            len: 0,
            max_slots: self.max_slots,
            initial_generation: self.initial_generation,
        }
    }

    /// Copies every slot, with its generation and retired state, into `copy` (from
    /// [`Self::empty_copy`]), cloning live values with `clone`. On an error `copy` holds the
    /// values cloned so far, which its owner releases.
    fn try_clone_into<E>(
        &self,
        copy: &mut Self,
        mut clone: impl FnMut(&T) -> Result<T, E>,
    ) -> Result<(), E> {
        copy.slots.reserve_exact(self.slots.len());
        for slot in &self.slots {
            let value = slot.value.as_ref().map(&mut clone).transpose()?;
            copy.len += usize::from(value.is_some());
            copy.slots.push(Slot {
                generation: slot.generation,
                value,
            });
        }
        copy.free_list.clone_from(&self.free_list);
        Ok(())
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
// Native `Pool<T>` runtime ABI over `ValueDescriptorV1` (RFC-0025 stage 3)
// ============================================================================

/// The operation succeeded; for a lookup, the handle is live.
pub const ARENA_OK: i32 = 0;
/// A null or misaligned argument, or an invalid descriptor: a code generation defect.
pub const ARENA_INVALID: i32 = 1;
/// Storage for the value could not be allocated.
pub const ARENA_ALLOC: i32 = 2;
/// The descriptor's `clone_into` failed.
pub const ARENA_CLONE: i32 = 3;
/// RFC-0023 `E3026`: no pool identity (creation) or slot identity (insertion) remains.
pub const ARENA_EXHAUSTED: i32 = 4;
/// The handle is stale, foreign or out of range. The operation changed nothing.
pub const ARENA_STALE: i32 = 5;

/// Copies one value representation. The sizes generated code uses avoid a call to `memcpy`.
#[inline(always)]
unsafe fn copy_value(src: *const u8, dst: *mut u8, size: usize) {
    unsafe {
        match size {
            0 => {}
            1 => dst.write(src.read()),
            4 => ptr::copy_nonoverlapping(src, dst, 4),
            8 => ptr::copy_nonoverlapping(src, dst, 8),
            16 => ptr::copy_nonoverlapping(src, dst, 16),
            _ => ptr::copy_nonoverlapping(src, dst, size),
        }
    }
}

/// Moves the value at `value` into a new slot. On failure the caller still owns `value`.
#[inline(always)]
unsafe fn slot_from<S: RawSlot>(
    descriptor: &ValueDescriptorV1,
    value: *const u8,
) -> Result<S, i32> {
    let mut slot = S::alloc_uninit(*descriptor).map_err(|_| ARENA_ALLOC)?;
    unsafe { copy_value(value, slot.as_mut_ptr(), descriptor.size) };
    Ok(slot)
}

/// [`clone_value`] of an 8-byte value between aligned words.
#[inline(always)]
unsafe fn clone_word(descriptor: &ValueDescriptorV1, src: *const u8, dst: *mut u8) -> i32 {
    match descriptor.clone_into {
        Some(clone_into) if unsafe { clone_into(dst, src) } != 0 => ARENA_CLONE,
        Some(_) => ARENA_OK,
        None => {
            unsafe { dst.cast::<u64>().write(src.cast::<u64>().read()) };
            ARENA_OK
        }
    }
}

/// Clones the value at `src` into the uninitialized `dst`.
#[inline(always)]
unsafe fn clone_value(descriptor: &ValueDescriptorV1, src: *const u8, dst: *mut u8) -> i32 {
    match descriptor.clone_into {
        Some(clone_into) if unsafe { clone_into(dst, src) } != 0 => ARENA_CLONE,
        Some(_) => ARENA_OK,
        None => {
            unsafe { copy_value(src, dst, descriptor.size) };
            ARENA_OK
        }
    }
}

fn clone_slot<S: RawSlot>(descriptor: &ValueDescriptorV1, source: &S) -> Result<S, i32> {
    let mut slot = S::alloc_uninit(*descriptor).map_err(|_| ARENA_ALLOC)?;
    match unsafe { clone_value(descriptor, source.as_ptr(), slot.as_mut_ptr()) } {
        ARENA_OK => Ok(slot),
        status => {
            unsafe { slot.dealloc_storage(*descriptor) };
            Err(status)
        }
    }
}

/// Releases the value in `slot` and its storage.
fn release_slot<S: RawSlot>(descriptor: &ValueDescriptorV1, mut slot: S) {
    if let Some(drop_at) = descriptor.drop_at {
        unsafe { drop_at(slot.as_mut_ptr()) };
    }
    unsafe { slot.dealloc_storage(*descriptor) };
}

/// The slots of a pool in the storage class of its values, chosen as a Map chooses its table.
/// The explicit tag keeps the class test of every operation to one comparison.
#[repr(u8)]
enum PoolStorage {
    Zero(Pool<ZeroSizedSlot>),
    Inline8(Pool<Inline8Slot>),
    Inline16(Pool<Inline16Slot>),
    Indirect(Pool<IndirectSlot>),
}

/// Evaluates `$body` with `$pool` bound to the typed pool of a [`PoolStorage`].
macro_rules! with_pool {
    ($storage:expr, $pool:ident => $body:expr) => {
        match $storage {
            PoolStorage::Zero($pool) => $body,
            PoolStorage::Inline8($pool) => $body,
            PoolStorage::Inline16($pool) => $body,
            PoolStorage::Indirect($pool) => $body,
        }
    };
}

/// Whether a value of an [`PoolStorage::Inline8`] pool is a whole word that `value` can point
/// to. Scalars and every managed value are, so their pools move a `u64` and skip the size and
/// class dispatch (ADR-0025 Q4).
#[inline(always)]
fn moves_word(descriptor: &ValueDescriptorV1, value: *const u8) -> bool {
    descriptor.size == 8 && !value.is_null() && value.cast::<u64>().is_aligned()
}

/// The payload of a generated `std.arena.Pool<T>`: it owns one reference to each live value and
/// clones and releases them only through `descriptor`.
struct NativePool {
    storage: PoolStorage,
    descriptor: ValueDescriptorV1,
    /// The width of a trivial one-word value (1, 2, 4 or 8) that `avocet_arena_set_word_v1`
    /// writes, or `0` when the values have a clone or release or are not stored in one word.
    /// Derived from `descriptor` once so the word entry checks one byte.
    word_size: u8,
}

/// [`NativePool::word_size`] for `descriptor`.
fn word_size(descriptor: &ValueDescriptorV1) -> u8 {
    let trivial = descriptor.clone_into.is_none() && descriptor.drop_at.is_none();
    match descriptor.size {
        1 | 2 | 4 | 8 if trivial && descriptor.storage_policy() == StoragePolicy::Inline8 => {
            descriptor.size as u8
        }
        _ => 0,
    }
}

impl NativePool {
    fn try_new(capacity: usize, descriptor: ValueDescriptorV1) -> Result<Self, PoolExhaustionKind> {
        Ok(Self {
            word_size: word_size(&descriptor),
            storage: match descriptor.storage_policy() {
                StoragePolicy::ZeroSized => PoolStorage::Zero(Pool::try_with_capacity(capacity)?),
                StoragePolicy::Inline8 => PoolStorage::Inline8(Pool::try_with_capacity(capacity)?),
                StoragePolicy::Inline16 => {
                    PoolStorage::Inline16(Pool::try_with_capacity(capacity)?)
                }
                StoragePolicy::Indirect => {
                    PoolStorage::Indirect(Pool::try_with_capacity(capacity)?)
                }
            },
            descriptor,
        })
    }

    /// A copy with the same identity, handles and slot history whose values are clones. A
    /// failed copy releases the values it already cloned.
    fn try_copy(&self) -> Result<Self, i32> {
        fn copy_into<S: RawSlot>(
            source: &Pool<S>,
            copy: &mut Pool<S>,
            descriptor: &ValueDescriptorV1,
        ) -> Result<(), i32> {
            source.try_clone_into(copy, |slot| clone_slot(descriptor, slot))
        }
        let mut copy = Self {
            storage: match &self.storage {
                PoolStorage::Zero(p) => PoolStorage::Zero(p.empty_copy()),
                PoolStorage::Inline8(p) => PoolStorage::Inline8(p.empty_copy()),
                PoolStorage::Inline16(p) => PoolStorage::Inline16(p.empty_copy()),
                PoolStorage::Indirect(p) => PoolStorage::Indirect(p.empty_copy()),
            },
            descriptor: self.descriptor,
            word_size: self.word_size,
        };
        match (&self.storage, &mut copy.storage) {
            (PoolStorage::Zero(s), PoolStorage::Zero(d)) => copy_into(s, d, &self.descriptor),
            (PoolStorage::Inline8(s), PoolStorage::Inline8(d)) => copy_into(s, d, &self.descriptor),
            (PoolStorage::Inline16(s), PoolStorage::Inline16(d)) => {
                copy_into(s, d, &self.descriptor)
            }
            (PoolStorage::Indirect(s), PoolStorage::Indirect(d)) => {
                copy_into(s, d, &self.descriptor)
            }
            _ => unreachable!("a copy has the storage class of its source"),
        }?;
        Ok(copy)
    }

    /// Whether `value` can point to a value of this pool.
    #[inline(always)]
    fn accepts(&self, value: *const u8) -> bool {
        (!value.is_null() || self.descriptor.size == 0)
            && (value as usize) & (self.descriptor.align - 1) == 0
    }

    /// Whether values need any work when the pool lets them go.
    fn releases_values(&self) -> bool {
        self.descriptor.drop_at.is_some() || matches!(self.storage, PoolStorage::Indirect(_))
    }
}

impl Drop for NativePool {
    fn drop(&mut self) {
        if !self.releases_values() {
            return;
        }
        let descriptor = self.descriptor;
        with_pool!(&mut self.storage, pool => {
            for slot in &mut pool.slots {
                if let Some(value) = slot.value.take() {
                    release_slot(&descriptor, value);
                }
            }
        });
    }
}

unsafe extern "C" fn drop_native_pool(payload: *mut u8) {
    unsafe { ptr::drop_in_place(payload.cast::<NativePool>()) };
}

fn alloc_pool(pool: NativePool) -> *mut u8 {
    let payload = avocet_alloc(size_of::<NativePool>(), align_of::<NativePool>());
    unsafe { payload.cast::<NativePool>().write(pool) };
    crate::alloc::register_alloc_dtor(payload, drop_native_pool);
    payload
}

fn valid_out(out: *mut *mut u8) -> bool {
    !out.is_null() && out.is_aligned()
}

/// Creates a `std.arena.Pool` of values described by `descriptor` and writes it to `out_arena`.
/// Returns [`ARENA_EXHAUSTED`] when no pool identity remains.
///
/// # Safety
/// `descriptor` must be null or point to a valid, aligned `ValueDescriptorV1` whose callbacks
/// (if any) outlive the pool. `out_arena` must be null or a valid writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_new_v1(
    initial_cap: usize,
    descriptor: *const ValueDescriptorV1,
    out_arena: *mut *mut u8,
) -> i32 {
    if descriptor.is_null() || !descriptor.is_aligned() || !valid_out(out_arena) {
        return ARENA_INVALID;
    }
    let descriptor = unsafe { *descriptor };
    if !descriptor.is_valid() {
        return ARENA_INVALID;
    }
    let Ok(pool) = NativePool::try_new(initial_cap, descriptor) else {
        return ARENA_EXHAUSTED;
    };
    unsafe { out_arena.write(alloc_pool(pool)) };
    ARENA_OK
}

/// Moves the value at `value` into `arena` and writes its handle to `out_id` as generated code
/// lays out an `Id<T>`: the slot word `(generation << 32) | index`, then the pool identity.
///
/// The value is consumed on every status except [`ARENA_INVALID`]: a failed insertion releases
/// it and leaves the pool and `out_id` unchanged. [`ARENA_EXHAUSTED`] is RFC-0023 slot
/// exhaustion.
///
/// # Safety
/// `arena` must be null or a uniquely owned pool from this ABI. `value` must point to an
/// initialized value of the pool's descriptor (or may be null when its size is 0). `out_id`
/// must be null or valid for writing two words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_insert_owned_v1(
    arena: *mut u8,
    value: *mut u8,
    out_id: *mut [u64; 2],
) -> i32 {
    if arena.is_null() || out_id.is_null() {
        return ARENA_INVALID;
    }
    let arena = unsafe { &mut *arena.cast::<NativePool>() };
    if let PoolStorage::Inline8(pool) = &mut arena.storage
        && moves_word(&arena.descriptor, value)
        && let Ok(id) = pool.try_insert(unsafe { value.cast::<Inline8Slot>().read() })
    {
        unsafe { out_id.write([id.to_raw_u64(), id.pool_id()]) };
        return ARENA_OK;
    }
    unsafe { insert_general(arena, value, out_id) }
}

/// [`avocet_arena_insert_owned_v1`] for any descriptor and every failure, apart from the word
/// path so that path needs no large frame.
#[inline(never)]
unsafe fn insert_general(arena: &mut NativePool, value: *mut u8, out_id: *mut [u64; 2]) -> i32 {
    if !arena.accepts(value) {
        return ARENA_INVALID;
    }
    let descriptor = &arena.descriptor;
    let inserted = with_pool!(&mut arena.storage, pool => {
        match unsafe { slot_from(descriptor, value) } {
            Ok(slot) => pool.try_insert(slot).map(|id| [id.to_raw_u64(), id.pool_id()]).map_err(
                |(_, slot)| {
                    release_slot(descriptor, slot);
                    ARENA_EXHAUSTED
                },
            ),
            Err(status) => {
                if let Some(drop_at) = descriptor.drop_at {
                    unsafe { drop_at(value) };
                }
                Err(status)
            }
        }
    });
    match inserted {
        Ok(id) => {
            unsafe { out_id.write(id) };
            ARENA_OK
        }
        Err(status) => {
            crate::deferred::avocet_drain_deferred(usize::MAX);
            status
        }
    }
}

/// Returns `1` if the handle refers to a live value of `arena`, `0` otherwise.
///
/// # Safety
/// `arena` must be null or a live pool from this ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_contains(arena: *const u8, pool_id: u64, raw_id: u64) -> i64 {
    if arena.is_null() {
        return 0;
    }
    let arena = unsafe { &*arena.cast::<NativePool>() };
    i64::from(with_pool!(&arena.storage, pool => {
        pool.contains(Id::from_raw_parts(pool_id, raw_id))
    }))
}

/// Initializes `out` with an independently owned clone of the value at the handle, or returns
/// [`ARENA_STALE`] and leaves `out` untouched.
///
/// # Safety
/// `arena` must be null or a live pool from this ABI. `out` must point to uninitialized storage
/// with the size and alignment of the pool's descriptor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_get_owned_v1(
    arena: *const u8,
    pool_id: u64,
    raw_id: u64,
    out: *mut u8,
) -> i32 {
    if arena.is_null() {
        return ARENA_INVALID;
    }
    let arena = unsafe { &*arena.cast::<NativePool>() };
    if let PoolStorage::Inline8(pool) = &arena.storage
        && moves_word(&arena.descriptor, out)
    {
        let Some(slot) = pool.get(Id::from_raw_parts(pool_id, raw_id)) else {
            return ARENA_STALE;
        };
        return unsafe { clone_word(&arena.descriptor, slot.as_ptr(), out) };
    }
    unsafe { get_general(arena, pool_id, raw_id, out) }
}

/// [`avocet_arena_get_owned_v1`] for any descriptor, apart from the word path so that path
/// needs no large frame.
#[inline(never)]
unsafe fn get_general(arena: &NativePool, pool_id: u64, raw_id: u64, out: *mut u8) -> i32 {
    if !arena.accepts(out) {
        return ARENA_INVALID;
    }
    with_pool!(&arena.storage, pool => {
        match pool.get(Id::from_raw_parts(pool_id, raw_id)) {
            Some(slot) => unsafe { clone_value(&arena.descriptor, slot.as_ptr(), out) },
            None => ARENA_STALE,
        }
    })
}

/// Exchanges the value at the handle with the one at `value`. On [`ARENA_OK`] `value` holds the
/// displaced value; on [`ARENA_STALE`] it still holds the caller's. The caller owns and
/// releases what `value` holds in both cases.
///
/// # Safety
/// `arena` must be null or a uniquely owned pool from this ABI. `value` must point to an
/// initialized, writable value of the pool's descriptor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_replace_owned_v1(
    arena: *mut u8,
    pool_id: u64,
    raw_id: u64,
    value: *mut u8,
) -> i32 {
    if arena.is_null() {
        return ARENA_INVALID;
    }
    let arena = unsafe { &mut *arena.cast::<NativePool>() };
    if let PoolStorage::Inline8(pool) = &mut arena.storage
        && moves_word(&arena.descriptor, value)
    {
        let Some(slot) = pool.get_mut(Id::from_raw_parts(pool_id, raw_id)) else {
            return ARENA_STALE;
        };
        let (slot, value) = (slot.as_mut_ptr().cast::<u64>(), value.cast::<u64>());
        unsafe { ptr::swap_nonoverlapping(slot, value, 1) };
        return ARENA_OK;
    }
    unsafe { replace_general(arena, pool_id, raw_id, value) }
}

/// [`avocet_arena_replace_owned_v1`] for any descriptor, apart from the word path so that path
/// needs no frame.
#[inline(never)]
unsafe fn replace_general(
    arena: &mut NativePool,
    pool_id: u64,
    raw_id: u64,
    value: *mut u8,
) -> i32 {
    if !arena.accepts(value) {
        return ARENA_INVALID;
    }
    let size = arena.descriptor.size;
    with_pool!(&mut arena.storage, pool => {
        match pool.get_mut(Id::from_raw_parts(pool_id, raw_id)) {
            Some(slot) => {
                unsafe { ptr::swap_nonoverlapping(slot.as_mut_ptr(), value, size) };
                ARENA_OK
            }
            None => ARENA_STALE,
        }
    })
}

/// Overwrites the value at the handle with `value`: the register form of
/// [`avocet_arena_replace_owned_v1`] for a pool of trivial values of at most one word, which
/// Cranelift calls (ADR-0025 Q4). Such a value has no clone or release, so the displaced one is
/// dropped in place rather than returned. `value` holds the element as an unsigned integer of its
/// width (`descriptor.size` bytes: 1, 2, 4 or 8). The slot, its generation and the handle checks
/// are those of the descriptor entry points: this is a calling convention, not another storage.
///
/// Returns [`ARENA_OK`], [`ARENA_STALE`] for a stale handle (the pool is unchanged), or
/// [`ARENA_INVALID`] when `arena` is null or its descriptor is not a trivial `Inline8` value.
///
/// # Safety
/// `arena` must be null or a uniquely owned pool from this ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_set_word_v1(
    arena: *mut u8,
    pool_id: u64,
    raw_id: u64,
    value: u64,
) -> i32 {
    if arena.is_null() {
        return ARENA_INVALID;
    }
    let arena = unsafe { &mut *arena.cast::<NativePool>() };
    if arena.word_size != 8 {
        return unsafe { set_narrow_word(arena, pool_id, raw_id, value) };
    }
    debug_assert!(matches!(arena.storage, PoolStorage::Inline8(_)));
    let PoolStorage::Inline8(pool) = &mut arena.storage else {
        // SAFETY: `word_size` is nonzero only for `Inline8` storage (`word_size`, `try_new`),
        // and neither changes after the pool is made.
        unsafe { std::hint::unreachable_unchecked() }
    };
    let Some(slot) = pool.get_mut(Id::from_raw_parts(pool_id, raw_id)) else {
        return ARENA_STALE;
    };
    // SAFETY: an `Inline8` slot is 8 bytes and 8-aligned.
    unsafe { slot.as_mut_ptr().cast::<u64>().write(value) };
    ARENA_OK
}

/// [`avocet_arena_set_word_v1`] for a value narrower than a word or a pool that takes no words,
/// apart from the `u64` path so that path checks one byte before the slot.
///
/// # Safety
/// As [`avocet_arena_set_word_v1`].
#[cold]
#[inline(never)]
unsafe fn set_narrow_word(arena: &mut NativePool, pool_id: u64, raw_id: u64, value: u64) -> i32 {
    let size = arena.word_size;
    let (1 | 2 | 4, PoolStorage::Inline8(pool)) = (size, &mut arena.storage) else {
        return ARENA_INVALID;
    };
    let Some(slot) = pool.get_mut(Id::from_raw_parts(pool_id, raw_id)) else {
        return ARENA_STALE;
    };
    let slot = slot.as_mut_ptr();
    // SAFETY: the slot is 8 bytes, 8-aligned, and holds a value of `size` bytes at its start.
    unsafe {
        match size {
            4 => slot.cast::<u32>().write(value as u32),
            2 => slot.cast::<u16>().write(value as u16),
            _ => slot.write(value as u8),
        }
    }
    ARENA_OK
}

/// Removes the value at the handle, which becomes stale, and moves it to `out`, or returns
/// [`ARENA_STALE`] and leaves `out` untouched.
///
/// # Safety
/// `arena` must be null or a uniquely owned pool from this ABI. `out` must point to
/// uninitialized storage with the size and alignment of the pool's descriptor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_remove_owned_v1(
    arena: *mut u8,
    pool_id: u64,
    raw_id: u64,
    out: *mut u8,
) -> i32 {
    if arena.is_null() {
        return ARENA_INVALID;
    }
    let arena = unsafe { &mut *arena.cast::<NativePool>() };
    if !arena.accepts(out) {
        return ARENA_INVALID;
    }
    let descriptor = &arena.descriptor;
    with_pool!(&mut arena.storage, pool => {
        match pool.remove(Id::from_raw_parts(pool_id, raw_id)) {
            Some(slot) => {
                unsafe {
                    copy_value(slot.as_ptr(), out, descriptor.size);
                    slot.dealloc_storage(*descriptor);
                }
                ARENA_OK
            }
            None => ARENA_STALE,
        }
    })
}

/// Returns the number of live values in `arena` (`0` if null).
///
/// # Safety
/// `arena` must be null or a live pool from this ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_len(arena: *const u8) -> i64 {
    if arena.is_null() {
        return 0;
    }
    let arena = unsafe { &*arena.cast::<NativePool>() };
    with_pool!(&arena.storage, pool => pool.len()) as i64
}

/// Releases every value of `arena` and invalidates all handles issued so far.
///
/// # Safety
/// `arena` must be null or a uniquely owned pool from this ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_clear(arena: *mut u8) {
    if arena.is_null() {
        return;
    }
    let arena = unsafe { &mut *arena.cast::<NativePool>() };
    if !arena.releases_values() {
        with_pool!(&mut arena.storage, pool => pool.clear());
        return;
    }
    let descriptor = arena.descriptor;
    with_pool!(&mut arena.storage, pool => {
        pool.clear_with(|slot| release_slot(&descriptor, slot));
    });
    crate::deferred::avocet_drain_deferred(usize::MAX);
}

/// Writes a new pool with clones of the values of `arena` under the same handles to `out_copy`.
/// A failed copy releases what it cloned and leaves `out_copy` untouched.
///
/// # Safety
/// `arena` must be null or a live pool from this ABI. `out_copy` must be null or a valid
/// writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_copy_v1(arena: *const u8, out_copy: *mut *mut u8) -> i32 {
    if arena.is_null() || !valid_out(out_copy) {
        return ARENA_INVALID;
    }
    match unsafe { &*arena.cast::<NativePool>() }.try_copy() {
        Ok(copy) => {
            unsafe { out_copy.write(alloc_pool(copy)) };
            ARENA_OK
        }
        Err(status) => status,
    }
}

/// MVS copy-on-write of a pool: consumes one reference to `owned_arena` and writes a uniquely
/// owned pool to `out_arena`, the same object if it already was unique. A failed copy also
/// consumes the reference and leaves `out_arena` untouched, as `avocet_map_cow_owned_v1` does.
///
/// # Safety
/// `owned_arena` must be null or an owned pool from this ABI. `out_arena` must be null or a
/// valid writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_cow_owned_v1(
    owned_arena: *mut u8,
    out_arena: *mut *mut u8,
) -> i32 {
    if owned_arena.is_null() || !valid_out(out_arena) {
        return ARENA_INVALID;
    }
    if unsafe { &*crate::alloc::header_ptr_const(owned_arena) }.is_unique() {
        unsafe { out_arena.write(owned_arena) };
        return ARENA_OK;
    }
    let status = unsafe { avocet_arena_copy_v1(owned_arena, out_arena) };
    unsafe { avocet_arena_drop(owned_arena) };
    status
}

/// Releases one reference to `arena`; the last one releases its values and slots. Pools whose
/// elements carry a `drop_at` callback go through the common deferred free-list so nested pools
/// and mixed chains through closures, lists, maps, and boxes stay in O(1) stack depth.
///
/// # Safety
/// `arena` must be null or an owned pool from this ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_arena_drop(arena: *mut u8) -> bool {
    if arena.is_null() {
        return false;
    }
    let has_value_dtor = unsafe { (*arena.cast::<NativePool>()).descriptor.drop_at.is_some() };
    if has_value_dtor {
        unsafe {
            crate::deferred::drop_deferred_inline(
                arena,
                size_of::<NativePool>(),
                align_of::<NativePool>(),
                Some(drop_native_pool),
            )
        }
    } else {
        unsafe {
            avocet_drop_with_dtor(
                arena,
                size_of::<NativePool>(),
                align_of::<NativePool>(),
                Some(drop_native_pool),
            )
        }
    }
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
mod descriptor_tests {
    use super::*;
    use crate::alloc::{avocet_drop, avocet_dup, avocet_is_unique};
    use std::cell::Cell;

    thread_local! {
        /// Successful clones left before `clone_box` fails.
        static CLONES_LEFT: Cell<usize> = const { Cell::new(usize::MAX) };
    }

    /// A test box: its first word counts the words after it, as an enum tag selects a size.
    fn boxed(words: usize) -> *mut u8 {
        let payload = avocet_alloc(8 + 8 * words, 8);
        unsafe { payload.cast::<usize>().write(words) };
        payload
    }

    unsafe fn drop_box(value: *mut u8) -> bool {
        unsafe { avocet_drop(value, 8 + 8 * value.cast::<usize>().read(), 8) }
    }

    unsafe extern "C" fn clone_box(dst: *mut u8, src: *const u8) -> i32 {
        let left = CLONES_LEFT.with(Cell::get);
        if left == 0 {
            return 1;
        }
        CLONES_LEFT.with(|c| c.set(left - 1));
        unsafe {
            let value = src.cast::<*mut u8>().read();
            avocet_dup(value);
            dst.cast::<*mut u8>().write(value);
        }
        0
    }

    unsafe extern "C" fn drop_box_at(slot: *mut u8) {
        unsafe { drop_box(slot.cast::<*mut u8>().read()) };
    }

    const BOXES: ValueDescriptorV1 = ValueDescriptorV1 {
        clone_into: Some(clone_box),
        drop_at: Some(drop_box_at),
        ..ValueDescriptorV1::trivial(8, 8)
    };

    pub(super) fn new_pool(descriptor: &ValueDescriptorV1) -> *mut u8 {
        let mut pool = ptr::null_mut();
        assert_eq!(
            unsafe { avocet_arena_new_v1(0, descriptor, &mut pool) },
            ARENA_OK
        );
        pool
    }

    /// Moves `value` into `pool` and returns `(pool identity, slot word)`.
    pub(super) fn insert_ptr(pool: *mut u8, mut value: *mut u8) -> (u64, u64) {
        let mut id = [0; 2];
        assert_eq!(
            unsafe { avocet_arena_insert_owned_v1(pool, (&raw mut value).cast(), &mut id) },
            ARENA_OK
        );
        (id[1], id[0])
    }

    fn storage_round_trip<T: Copy + PartialEq + std::fmt::Debug>(values: [T; 3], filler: T) {
        let pool = new_pool(&ValueDescriptorV1::trivial(size_of::<T>(), align_of::<T>()));
        let insert = |pool, mut value: T| {
            let mut id = [0; 2];
            assert_eq!(
                unsafe { avocet_arena_insert_owned_v1(pool, (&raw mut value).cast(), &mut id) },
                ARENA_OK
            );
            (id[1], id[0])
        };
        let get = |pool, id: (u64, u64)| {
            let mut out = filler;
            let status =
                unsafe { avocet_arena_get_owned_v1(pool, id.0, id.1, (&raw mut out).cast()) };
            (status, out)
        };
        // Enough values to move the slot buffer.
        let ids: Vec<_> = (0..99).map(|i| insert(pool, values[i % 3])).collect();
        for (i, &id) in ids.iter().enumerate() {
            assert_eq!(get(pool, id), (ARENA_OK, values[i % 3]));
        }
        let mut copy = ptr::null_mut();
        unsafe {
            assert_eq!(avocet_arena_copy_v1(pool, &mut copy), ARENA_OK);
            let mut value = values[2];
            assert_eq!(
                avocet_arena_replace_owned_v1(pool, ids[0].0, ids[0].1, (&raw mut value).cast()),
                ARENA_OK
            );
            assert_eq!(value, values[0], "the displaced value goes to the caller");
            let mut out = filler;
            assert_eq!(
                avocet_arena_remove_owned_v1(pool, ids[1].0, ids[1].1, (&raw mut out).cast()),
                ARENA_OK
            );
            assert_eq!(out, values[1]);
        }
        assert_eq!(get(pool, ids[0]), (ARENA_OK, values[2]));
        assert_eq!(get(pool, ids[1]), (ARENA_STALE, filler), "out is untouched");
        assert_eq!(get(copy, ids[0]), (ARENA_OK, values[0]));
        assert_eq!(get(copy, ids[1]), (ARENA_OK, values[1]));
        unsafe {
            assert_eq!(avocet_arena_len(pool), 98);
            avocet_arena_clear(pool);
            assert_eq!(avocet_arena_len(pool), 0);
            assert_eq!(avocet_arena_len(copy), 99);
            assert!(avocet_arena_drop(pool));
            assert!(avocet_arena_drop(copy));
        }
    }

    #[test]
    fn slots_hold_values_of_every_descriptor_size() {
        #[repr(C, align(32))]
        #[derive(Clone, Copy, Debug, PartialEq)]
        struct Aligned([u64; 4]);

        storage_round_trip([(); 3], ());
        storage_round_trip([1u8, 2, 255], 9);
        storage_round_trip([-1i32, 2, i32::MIN], 9);
        storage_round_trip([1u64, 2, u64::MAX], 9);
        storage_round_trip([[1u64, 2], [3, 4], [u64::MAX, 0]], [9, 9]);
        storage_round_trip([[1u64, 2, 3], [4, 5, 6], [7, 8, 9]], [0; 3]);
        storage_round_trip(
            [Aligned([1; 4]), Aligned([2; 4]), Aligned([3; 4])],
            Aligned([9; 4]),
        );
    }

    /// `avocet_arena_set_word_v1` writes the same slot the descriptor entry points read, for
    /// every trivial width, and rejects a pool whose values are not trivial one-word values.
    fn word_set_round_trip<T: Copy + PartialEq + std::fmt::Debug>(first: T, next: T, bits: u64) {
        let pool = new_pool(&ValueDescriptorV1::trivial(size_of::<T>(), align_of::<T>()));
        let mut value = first;
        let mut id = [0; 2];
        unsafe {
            assert_eq!(
                avocet_arena_insert_owned_v1(pool, (&raw mut value).cast(), &mut id),
                ARENA_OK
            );
            let (pool_id, raw) = (id[1], id[0]);
            assert_eq!(avocet_arena_set_word_v1(pool, pool_id, raw, bits), ARENA_OK);
            let mut out = first;
            assert_eq!(
                avocet_arena_get_owned_v1(pool, pool_id, raw, (&raw mut out).cast()),
                ARENA_OK
            );
            assert_eq!(out, next);
            // The descriptor entry points see the word, and a stale handle changes nothing.
            let mut back = first;
            assert_eq!(
                avocet_arena_replace_owned_v1(pool, pool_id, raw, (&raw mut back).cast()),
                ARENA_OK
            );
            assert_eq!(back, next);
            let mut removed = next;
            assert_eq!(
                avocet_arena_remove_owned_v1(pool, pool_id, raw, (&raw mut removed).cast()),
                ARENA_OK
            );
            assert_eq!(removed, first);
            assert_eq!(
                avocet_arena_set_word_v1(pool, pool_id, raw, bits),
                ARENA_STALE
            );
            assert_eq!(avocet_arena_len(pool), 0);
            assert!(avocet_arena_drop(pool));
        }
    }

    #[test]
    fn word_set_shares_the_slot_and_handle_checks_of_the_descriptor_entry_points() {
        word_set_round_trip(false, true, 1);
        word_set_round_trip(1u8, 255u8, 255);
        word_set_round_trip(-3i16, i16::MIN, i16::MIN as u16 as u64);
        word_set_round_trip(7i32, -123_456i32, -123_456i32 as u32 as u64);
        word_set_round_trip(1.5f32, -2.25f32, u64::from((-2.25f32).to_bits()));
        word_set_round_trip(1u64, u64::MAX, u64::MAX);
        word_set_round_trip(1.0f64, -0.5f64, (-0.5f64).to_bits());
    }

    #[test]
    fn word_set_rejects_pools_of_values_that_are_not_trivial_words() {
        unsafe {
            assert_eq!(
                avocet_arena_set_word_v1(ptr::null_mut(), 0, 0, 0),
                ARENA_INVALID
            );
            let boxes = new_pool(&BOXES);
            let (pool_id, raw) = insert_ptr(boxes, boxed(0));
            assert_eq!(
                avocet_arena_set_word_v1(boxes, pool_id, raw, 0),
                ARENA_INVALID
            );
            assert_eq!(avocet_arena_len(boxes), 1, "the value is untouched");
            assert!(avocet_arena_drop(boxes));
            let pairs = new_pool(&ValueDescriptorV1::trivial(16, 8));
            let mut pair = [1u64, 2];
            let mut id = [0; 2];
            assert_eq!(
                avocet_arena_insert_owned_v1(pairs, (&raw mut pair).cast(), &mut id),
                ARENA_OK
            );
            assert_eq!(
                avocet_arena_set_word_v1(pairs, id[1], id[0], 0),
                ARENA_INVALID
            );
            assert!(avocet_arena_drop(pairs));
        }
    }

    #[test]
    fn a_pool_owns_one_reference_to_boxes_of_different_sizes() {
        let values = [boxed(0), boxed(1), boxed(3)];
        let pool = new_pool(&BOXES);
        unsafe {
            for value in values {
                avocet_dup(value);
                insert_ptr(pool, value);
            }
            let mut copy = ptr::null_mut();
            assert_eq!(avocet_arena_copy_v1(pool, &mut copy), ARENA_OK);
            avocet_arena_clear(pool);
            assert!(avocet_arena_drop(pool));
            for value in values {
                assert!(!avocet_is_unique(value), "the copy keeps its reference");
            }
            assert!(avocet_arena_drop(copy));
            for value in values {
                assert!(avocet_is_unique(value));
                assert!(drop_box(value));
            }
        }
    }

    #[test]
    fn replace_and_remove_hand_ownership_to_the_caller() {
        let (old, new) = (boxed(1), boxed(2));
        let pool = new_pool(&BOXES);
        let (pool_id, raw) = insert_ptr(pool, old);
        unsafe {
            let mut value = new;
            let slot = (&raw mut value).cast::<u8>();
            assert_eq!(
                avocet_arena_replace_owned_v1(pool, pool_id, raw, slot),
                ARENA_OK
            );
            assert_eq!(value, old);
            assert!(drop_box(old), "the caller holds the only reference");

            let mut out = ptr::null_mut::<u8>();
            let slot = (&raw mut out).cast::<u8>();
            assert_eq!(
                avocet_arena_get_owned_v1(pool, pool_id, raw, slot),
                ARENA_OK
            );
            assert_eq!(out, new);
            assert!(!drop_box(out), "a read clones the value");
            assert_eq!(
                avocet_arena_remove_owned_v1(pool, pool_id, raw, slot),
                ARENA_OK
            );
            assert_eq!(out, new);

            // A stale or foreign handle leaves the value with the caller.
            for (pool_id, raw) in [(pool_id, raw), (pool_id + 1, raw)] {
                assert_eq!(
                    avocet_arena_replace_owned_v1(pool, pool_id, raw, slot),
                    ARENA_STALE
                );
                assert_eq!(out, new);
                assert!(avocet_is_unique(new));
            }
            assert!(drop_box(new));
            assert!(avocet_arena_drop(pool));
        }
    }

    #[test]
    fn a_failed_clone_releases_the_partial_copy_and_keeps_the_source() {
        let values = [boxed(0), boxed(1), boxed(2)];
        let pool = new_pool(&BOXES);
        let ids = values.map(|value| insert_ptr(pool, value));
        unsafe {
            let sentinel = ptr::dangling_mut::<u8>();
            let mut copy = sentinel;
            CLONES_LEFT.with(|c| c.set(2));
            assert_eq!(avocet_arena_copy_v1(pool, &mut copy), ARENA_CLONE);
            assert_eq!(copy, sentinel);
            assert!(values.iter().all(|&value| avocet_is_unique(value)));

            // Copy-on-write consumes its reference even when the copy fails.
            avocet_dup(pool);
            assert_eq!(avocet_arena_cow_owned_v1(pool, &mut copy), ARENA_CLONE);
            assert_eq!(copy, sentinel);
            assert!(avocet_is_unique(pool));

            let mut out = ptr::null_mut::<u8>();
            let slot = (&raw mut out).cast::<u8>();
            assert_eq!(
                avocet_arena_get_owned_v1(pool, ids[0].0, ids[0].1, slot),
                ARENA_CLONE
            );
            CLONES_LEFT.with(|c| c.set(usize::MAX));
            assert_eq!(avocet_arena_len(pool), 3);
            assert!(avocet_arena_drop(pool));
        }
    }

    #[test]
    fn invalid_arguments_are_rejected_without_consuming_the_value() {
        let word = ValueDescriptorV1::trivial(8, 8);
        let mut pool = ptr::null_mut();
        unsafe {
            assert_eq!(
                avocet_arena_new_v1(0, ptr::null(), &mut pool),
                ARENA_INVALID
            );
            assert_eq!(
                avocet_arena_new_v1(0, &word, ptr::null_mut()),
                ARENA_INVALID
            );
            let future = ValueDescriptorV1 {
                abi_version: 2,
                ..word
            };
            assert_eq!(avocet_arena_new_v1(0, &future, &mut pool), ARENA_INVALID);
            assert!(pool.is_null());

            let pool = new_pool(&BOXES);
            let value = boxed(0);
            let mut slot = value;
            let slot = (&raw mut slot).cast::<u8>();
            let mut id = [0; 2];
            assert_eq!(
                avocet_arena_insert_owned_v1(ptr::null_mut(), slot, &mut id),
                ARENA_INVALID
            );
            assert_eq!(
                avocet_arena_insert_owned_v1(pool, ptr::null_mut(), &mut id),
                ARENA_INVALID
            );
            assert_eq!(
                avocet_arena_insert_owned_v1(pool, slot.wrapping_add(4), &mut id),
                ARENA_INVALID
            );
            assert_eq!(avocet_arena_len(pool), 0);
            assert!(drop_box(value));
            assert!(avocet_arena_drop(pool));
        }
    }

    #[test]
    fn slot_exhaustion_releases_the_rejected_value_only() {
        let pool = new_pool(&BOXES);
        let (kept, rejected) = (boxed(1), boxed(2));
        unsafe {
            with_pool!(&mut (*pool.cast::<NativePool>()).storage, p => p.max_slots = 1);
            insert_ptr(pool, kept);
            avocet_dup(rejected);
            let mut value = rejected;
            let mut id = [7; 2];
            assert_eq!(
                avocet_arena_insert_owned_v1(pool, (&raw mut value).cast(), &mut id),
                ARENA_EXHAUSTED
            );
            assert_eq!(id, [7; 2]);
            assert_eq!(avocet_arena_len(pool), 1);
            assert!(avocet_is_unique(kept));
            assert!(avocet_is_unique(rejected), "its reference was released");
            assert!(drop_box(rejected));
            assert!(avocet_arena_drop(pool));
        }
    }
}

#[cfg(test)]
mod reentrancy_tests {
    use super::*;
    use crate::deferred::{
        avocet_deferred_pending, avocet_drain_deferred, avocet_drop_deferred, deferred_drop_stats,
        reset_deferred_drop_stats,
    };
    use std::cell::Cell;

    thread_local! {
        static NESTED_DRAINS: Cell<usize> = const { Cell::new(0) };
        static SCAN_DEPTH: Cell<usize> = const { Cell::new(0) };
    }

    const NODE_SIZE: usize = 8;

    /// The child scanner of a one-word node box that owns a `Pool<Node>` (or null): the shape
    /// generated code gives `struct Node { kids: Pool<Node> }`.
    unsafe extern "C" fn scan_node(node: *mut u8) {
        SCAN_DEPTH.with(|d| {
            assert_eq!(d.get(), 0, "a node scan must not run inside another scan");
            d.set(1);
        });
        unsafe { avocet_arena_drop(node.cast::<*mut u8>().read()) };
        // The pool only queued its values: a nested drain defers to the outer one.
        assert_eq!(avocet_drain_deferred(usize::MAX), 0);
        NESTED_DRAINS.with(|n| n.set(n.get() + 1));
        SCAN_DEPTH.with(|d| d.set(0));
    }

    fn node(kids: *mut u8) -> *mut u8 {
        let node = avocet_alloc(NODE_SIZE, 8);
        unsafe { node.cast::<*mut u8>().write(kids) };
        node
    }

    /// The `drop_at` callback of `Node` as code generators emit it.
    unsafe extern "C" fn drop_node_at(slot: *mut u8) {
        let node = unsafe { slot.cast::<*mut u8>().read() };
        unsafe { avocet_drop_deferred(node, NODE_SIZE, 8, Some(scan_node)) };
    }

    unsafe extern "C" fn clone_node(dst: *mut u8, src: *const u8) -> i32 {
        unsafe {
            let node = src.cast::<*mut u8>().read();
            crate::alloc::avocet_dup(node);
            dst.cast::<*mut u8>().write(node);
        }
        0
    }

    fn node_pool() -> *mut u8 {
        super::descriptor_tests::new_pool(&ValueDescriptorV1 {
            clone_into: Some(clone_node),
            drop_at: Some(drop_node_at),
            ..ValueDescriptorV1::trivial(8, 8)
        })
    }

    fn insert_node(pool: *mut u8, node: *mut u8) {
        super::descriptor_tests::insert_ptr(pool, node);
    }

    #[test]
    fn a_pool_released_as_a_child_defers_to_the_outer_drain_without_recursing() {
        const DEPTH: usize = 100_000;
        // One native frame per level would overflow this stack.
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let mut pool = node_pool();
                insert_node(pool, node(ptr::null_mut()));
                for _ in 1..DEPTH {
                    let outer = node_pool();
                    insert_node(outer, node(pool));
                    pool = outer;
                }
                reset_deferred_drop_stats();
                assert!(unsafe { avocet_arena_drop(pool) });
                assert_eq!(NESTED_DRAINS.with(Cell::get), DEPTH);
                assert_eq!(deferred_drop_stats().reclaimed_total, (2 * DEPTH) as u64);
                assert_eq!(avocet_deferred_pending(), 0);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn directly_nested_pools_drop_within_256kib_stack() {
        unsafe extern "C" fn drop_pool_at(slot: *mut u8) {
            unsafe { avocet_arena_drop(slot.cast::<*mut u8>().read()) };
        }

        const DEPTH: usize = 100_000;
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let desc = ValueDescriptorV1 {
                    drop_at: Some(drop_pool_at),
                    ..ValueDescriptorV1::trivial(8, 8)
                };
                let audit = crate::alloc::AuditScope::enter();
                let mut pool = super::descriptor_tests::new_pool(&desc);
                for _ in 1..DEPTH {
                    let outer = super::descriptor_tests::new_pool(&desc);
                    super::descriptor_tests::insert_ptr(outer, pool);
                    pool = outer;
                }
                reset_deferred_drop_stats();
                assert!(unsafe { avocet_arena_drop(pool) });
                assert_eq!(deferred_drop_stats().reclaimed_total, DEPTH as u64);
                assert_eq!(avocet_deferred_pending(), 0);
                let report = audit.finish();
                assert!(report.is_clean(), "{report:?}");
                assert_eq!(report.allocs, report.frees, "{report:?}");
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn a_wide_pool_released_as_a_child_queues_every_value_once() {
        const WIDTH: usize = 1000;
        let kids = node_pool();
        for _ in 0..WIDTH {
            insert_node(kids, node(ptr::null_mut()));
        }
        reset_deferred_drop_stats();
        let root = node(kids);
        assert!(unsafe { avocet_drop_deferred(root, NODE_SIZE, 8, Some(scan_node)) });
        let stats = deferred_drop_stats();
        assert_eq!(stats.reclaimed_total, WIDTH as u64 + 2);
        assert_eq!(
            stats.max_queue_len, WIDTH,
            "values wait for the outer drain"
        );
        assert_eq!(avocet_deferred_pending(), 0);
    }
}

#[cfg(test)]
mod rfc0023_tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Arc;

    fn assert_invariants<T>(pool: &Pool<T>) {
        let mut live_count = 0usize;
        let mut free_slots = HashSet::new();
        for (idx, slot) in pool.slots.iter().enumerate() {
            if slot.value.is_some() {
                assert_ne!(slot.generation, 0, "live slot {idx} must have nonzero gen");
                live_count += 1;
            } else if slot.generation != 0 {
                free_slots.insert(idx as u32);
            }
        }
        assert_eq!(pool.len, live_count);
        let free_list_set: HashSet<u32> = pool.free_list.iter().copied().collect();
        assert_eq!(
            free_list_set.len(),
            pool.free_list.len(),
            "free_list must not contain duplicates"
        );
        assert_eq!(
            free_list_set, free_slots,
            "free_list must match Free slots exactly (no Live or Retired slots)"
        );
    }

    #[test]
    fn generation_boundary_transitions_retire_at_u32_max_and_preserve_invariants() {
        let mut pool = Pool::new();
        // Normal generation 1 -> 2 reuse
        let id1 = pool.insert(10);
        assert_eq!(id1.index(), 0);
        assert_eq!(id1.generation(), 1);
        assert_eq!(pool.remove(id1), Some(10));
        assert_invariants(&pool);

        let id2 = pool.insert(20);
        assert_eq!(id2.index(), 0);
        assert_eq!(id2.generation(), 2);
        assert_ne!(id1, id2);
        assert_eq!(id1, id1);
        assert_eq!(pool.get(id1), None);
        assert!(!pool.contains(id1));
        assert!(!pool.set(id1, 99));
        assert_eq!(pool.remove(id1), None);
        assert_invariants(&pool);

        // Advance slot 0 to u32::MAX - 1 -> u32::MAX -> Retired
        pool.slots[0].generation = u32::MAX - 1;
        let id_penult = Id::from_parts(pool.pool_id, 0, u32::MAX - 1);
        assert_eq!(pool.remove(id_penult), Some(20));
        assert_eq!(pool.slots[0].generation, u32::MAX);
        assert_invariants(&pool);

        let id_max = pool.insert(30);
        assert_eq!(id_max.index(), 0);
        assert_eq!(id_max.generation(), u32::MAX);
        assert_eq!(pool.remove(id_max), Some(30));
        assert_eq!(
            pool.slots[0].generation, 0,
            "slot 0 must be Retired (gen 0)"
        );
        assert!(
            pool.free_list.is_empty(),
            "retired slot must not enter free_list"
        );
        assert_invariants(&pool);

        // Retired stale ID and generation-0 forged ID stay invalid while preserving value equality
        let id_max_copy = id_max;
        assert_eq!(id_max, id_max_copy);
        assert_eq!(pool.get(id_max), None);
        assert!(!pool.contains(id_max));
        assert!(!pool.set(id_max, 40));
        assert_eq!(pool.remove(id_max), None);
        let forged_zero = Id::from_parts(pool.pool_id, 0, 0);
        assert_eq!(pool.get(forged_zero), None);
        assert_eq!(pool.get_mut(forged_zero), None);
        assert!(!pool.contains(forged_zero));
        assert!(!pool.set(forged_zero, 41));
        assert_eq!(pool.remove(forged_zero), None);

        // Next insert must allocate a fresh slot index (1), never reusing retired slot 0
        let id_fresh = pool.insert(50);
        assert_eq!(id_fresh.index(), 1);
        assert_eq!(id_fresh.generation(), 1);

        // A generation-0 handle to a live slot is invalid too: generations never match 0
        let forged_live = Id::from_parts(pool.pool_id, 1, 0);
        assert_eq!(pool.get(forged_live), None);
        assert!(!pool.contains(forged_live));
        assert!(!pool.set(forged_live, 51));
        assert_eq!(pool.remove(forged_live), None);
        assert_eq!(pool.get(id_fresh), Some(&50));
        assert_invariants(&pool);

        // clear() retires Live(u32::MAX), advances Live(g < u32::MAX), and leaves Free/Retired untouched
        let id_live_normal = pool.insert(60); // slot 2, gen 1
        let id_free_slot = pool.insert(70); // slot 3, gen 1
        assert_eq!(pool.remove(id_free_slot), Some(70)); // slot 3 is Free(2)
        pool.slots[1].generation = u32::MAX; // slot 1 is Live(u32::MAX)
        assert_invariants(&pool);

        pool.clear();
        assert_eq!(pool.len(), 0);
        assert_eq!(pool.slots[0].generation, 0); // stayed Retired
        assert_eq!(pool.slots[1].generation, 0); // Live(u32::MAX) -> Retired
        assert_eq!(pool.slots[2].generation, 2); // Live(1) -> Free(2)
        assert_eq!(pool.slots[3].generation, 2); // Free(2) unchanged
        assert_eq!(pool.get(id_live_normal), None);
        assert_invariants(&pool);
    }

    #[test]
    fn clone_cow_and_relocation_preserve_retired_slots_and_pool_id() {
        let mut pool = Pool::with_capacity(2);
        pool.initial_generation = u32::MAX;
        let r0 = pool.insert(1);
        assert_eq!(pool.remove(r0), Some(1));
        assert_eq!(pool.slots[0].generation, 0);

        pool.initial_generation = 1;
        let mut live_ids = Vec::new();
        for i in 0..64 {
            live_ids.push(pool.insert(i));
        }
        // Relocation occurred, yet slot 0 stays Retired and pool_id is unchanged
        assert_eq!(pool.slots[0].generation, 0);
        assert_eq!(pool.get(r0), None);
        assert!(
            live_ids
                .iter()
                .all(|id| id.index() != 0 && id.pool_id() == r0.pool_id())
        );
        assert_invariants(&pool);

        // Clone preserves pool_id, live handles, and retired slot state
        let mut copy = pool.clone();
        assert_eq!(copy.pool_id, pool.pool_id);
        assert_eq!(copy.slots[0].generation, 0);
        assert_eq!(copy.get(live_ids[0]), Some(&0));
        assert_eq!(copy.get(r0), None);
        let copy_new = copy.insert(999);
        assert_ne!(copy_new.index(), 0);
        assert_invariants(&copy);
    }

    #[test]
    fn slot_exhaustion_leaves_pool_and_owned_input_untouched() {
        let mut pool = Pool::new();
        pool.max_slots = 2;
        pool.initial_generation = u32::MAX;
        let a = pool.insert(100);
        let b = pool.insert(200);
        assert_eq!(pool.remove(a), Some(100)); // slot 0 Retired
        assert_invariants(&pool);

        // Pool still has 1 live element (b) and 1 retired slot; no free or fresh slots remain.
        let err = pool.try_insert(300);
        assert_eq!(err, Err((PoolExhaustionKind::Slot, 300)));
        assert_eq!(pool.len(), 1);
        assert_eq!(pool.get(b), Some(&200));
        assert!(pool.free_list.is_empty());
        assert_invariants(&pool);
    }

    #[test]
    fn concurrent_pool_id_allocator_exhausts_at_u64_max_without_duplicates_or_wraparound() {
        let counter = Arc::new(AtomicU64::new(u64::MAX - 99));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let c = Arc::clone(&counter);
            handles.push(std::thread::spawn(move || {
                let mut ids = Vec::new();
                while let Ok(id) = try_allocate_pool_id_from(&c, u64::MAX) {
                    ids.push(id);
                }
                ids
            }));
        }
        let mut all = Vec::new();
        for h in handles {
            all.extend(h.join().unwrap());
        }
        all.sort_unstable();
        assert_eq!(all.len(), 100);
        assert_eq!(all[0], u64::MAX - 99);
        assert_eq!(all[99], u64::MAX);
        let unique: HashSet<u64> = all.iter().copied().collect();
        assert_eq!(unique.len(), 100);
        assert!(!unique.contains(&0));
        assert_eq!(counter.load(AtomicOrdering::Relaxed), 0);
        assert_eq!(
            try_allocate_pool_id_from(&counter, u64::MAX),
            Err(PoolExhaustionKind::Pool)
        );
    }
}
