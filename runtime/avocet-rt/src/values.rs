//! Reference-counted map and closure payloads shared by native code generators.

use std::alloc::{Layout, alloc, dealloc};
use std::borrow::Borrow;
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::mem::{ManuallyDrop, MaybeUninit};
use std::ptr::NonNull;

use hashbrown::{HashMap as SwissMap, hash_map::Iter as HashMapIter, raw::RawTable};

use crate::alloc::{
    alloc_typed, avocet_alloc, avocet_dup, avocet_free, drop_typed, try_alloc_typed,
};
use crate::collections::{
    avocet_list_drop, avocet_list_drop_str, avocet_list_new_layout, avocet_list_push_bytes,
    avocet_str_bytes, avocet_str_drop, avocet_str_new,
};
use crate::header::HeaderKind;

type HashMap<K, V> = SwissMap<K, V, RandomState>;

#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    Scalar = 0,
    String = 1,
    List = 2,
    StringList = 3,
    Map = 4,
    Closure = 5,
    PythonObject = 6,
    PythonError = 7,
}

/// Key representation accepted by the Map ABI. This is separate from `ValueKind`, which
/// describes legacy owned runtime payloads and is not part of the generic value descriptor ABI.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapKeyKind {
    Scalar = 0,
    String = 1,
}

pub type CloneIntoV1 = unsafe extern "C" fn(dst: *mut u8, src: *const u8) -> i32;
pub type DropAtV1 = unsafe extern "C" fn(slot: *mut u8);

/// Stable, type-neutral description of a stored value representation. The pointed-to descriptor
/// and callback code must outlive every map, pool and closure that uses them.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ValueDescriptorV1 {
    pub abi_version: u32,
    pub flags: u32,
    pub size: usize,
    pub align: usize,
    pub clone_into: Option<CloneIntoV1>,
    pub drop_at: Option<DropAtV1>,
}

impl ValueDescriptorV1 {
    pub const fn trivial(size: usize, align: usize) -> Self {
        Self {
            abi_version: 1,
            flags: 0,
            size,
            align,
            clone_into: None,
            drop_at: None,
        }
    }

    pub(crate) fn is_valid(&self) -> bool {
        self.abi_version == 1
            && self.flags == 0
            && self.align.is_power_of_two()
            && self.align != 0
            && (self.size != 0 || self.align == 1)
            && Layout::from_size_align(self.size.max(1), self.align).is_ok()
    }

    fn layout(&self) -> Layout {
        Layout::from_size_align(self.size.max(1), self.align)
            .expect("validated value descriptor layout")
    }
}

/// Checks whether `addr` is aligned to `align`, where `align` is a validated non-zero power of two.
/// Avoids a hardware integer division on hot Map entry points.
#[inline(always)]
fn is_aligned_pow2(addr: usize, align: usize) -> bool {
    debug_assert!(align.is_power_of_two());
    (addr & (align - 1)) == 0
}

const MAP_OK: i32 = 0;
const MAP_INVALID: i32 = 1;
const MAP_ALLOC: i32 = 2;
const MAP_CLONE: i32 = 3;

/// Whether `avocet-rt` was compiled with the test-only `map-counters` feature.
pub const MAP_COUNTERS_FEATURE: bool = cfg!(feature = "map-counters");

/// Thread-local Map ownership counters used by test suites to verify exact clone, drop,
/// raw-move, COW, and Indirect allocation counts across runtime and generated code.
/// When the `map-counters` feature is disabled in release builds, recording compiles to a no-op.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct MapOwnershipStats {
    pub clone_callbacks: u64,
    pub trivial_clones: u64,
    pub drop_callbacks: u64,
    pub raw_moves: u64,
    pub map_news: u64,
    pub map_copies: u64,
    pub cow_unique_hits: u64,
    pub cow_shared_copies: u64,
    pub cow_failed_copies: u64,
    pub map_drop_calls: u64,
    pub map_final_drops: u64,
    pub duplicate_replacements: u64,
    pub get_hits: u64,
    pub get_misses: u64,
    pub remove_hits: u64,
    pub remove_misses: u64,
    pub contains_calls: u64,
    pub borrowed_lookups: u64,
    pub indirect_allocs: u64,
    pub indirect_frees: u64,
}

#[cfg(feature = "map-counters")]
#[unsafe(no_mangle)]
pub static AVOCET_RT_FEAT_MAP_COUNTERS_V1: u8 = 1;

#[cfg(any(test, feature = "map-counters"))]
mod map_counters {
    use super::MapOwnershipStats;
    use std::cell::Cell;

    thread_local! {
        static MAP_STATS: Cell<MapOwnershipStats> = const { Cell::new(MapOwnershipStats {
            clone_callbacks: 0,
            trivial_clones: 0,
            drop_callbacks: 0,
            raw_moves: 0,
            map_news: 0,
            map_copies: 0,
            cow_unique_hits: 0,
            cow_shared_copies: 0,
            cow_failed_copies: 0,
            map_drop_calls: 0,
            map_final_drops: 0,
            duplicate_replacements: 0,
            get_hits: 0,
            get_misses: 0,
            remove_hits: 0,
            remove_misses: 0,
            contains_calls: 0,
            borrowed_lookups: 0,
            indirect_allocs: 0,
            indirect_frees: 0,
        }) };
    }

    pub fn stats() -> MapOwnershipStats {
        MAP_STATS.try_with(Cell::get).unwrap_or_default()
    }

    pub fn reset() {
        MAP_STATS.with(|s| s.set(MapOwnershipStats::default()));
    }

    #[inline]
    pub fn record(f: impl FnOnce(&mut MapOwnershipStats)) {
        #[cfg(feature = "map-counters")]
        ensure_atexit_registered();
        MAP_STATS.with(|s| {
            let mut cur = s.get();
            f(&mut cur);
            s.set(cur);
        });
    }

    #[cfg(feature = "map-counters")]
    use std::sync::{
        Once, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    };

    // A cancelled task may end its iterator on a worker, while the CLI dumps on the main thread.
    #[cfg(feature = "map-counters")]
    pub static ITER_BEGINS: AtomicU64 = AtomicU64::new(0);
    #[cfg(feature = "map-counters")]
    pub static ITER_ENDS: AtomicU64 = AtomicU64::new(0);

    #[cfg(feature = "map-counters")]
    static DUMP_REQUESTED: OnceLock<bool> = OnceLock::new();
    #[cfg(feature = "map-counters")]
    static ATEXIT_REGISTERED: Once = Once::new();
    #[cfg(feature = "map-counters")]
    static ALREADY_DUMPED: AtomicBool = AtomicBool::new(false);

    #[cfg(feature = "map-counters")]
    fn dump_requested() -> bool {
        *DUMP_REQUESTED.get_or_init(|| {
            std::env::var("AVOCET_DUMP_MAP_COUNTERS").is_ok_and(|v| !v.is_empty() && v != "0")
        })
    }

    #[cfg(feature = "map-counters")]
    fn ensure_atexit_registered() {
        if !dump_requested() {
            return;
        }
        ATEXIT_REGISTERED.call_once(|| {
            unsafe extern "C" {
                fn atexit(cb: extern "C" fn()) -> i32;
            }
            extern "C" fn on_process_exit() {
                if !ALREADY_DUMPED.swap(true, Ordering::SeqCst) {
                    emit_dump(None);
                }
            }
            let _ = unsafe { atexit(on_process_exit) };
        });
    }

    #[cfg(feature = "map-counters")]
    fn emit_dump(label: Option<&str>) {
        let _ = crate::deferred::avocet_drain_deferred_all();
        let m = stats();
        let a = crate::alloc::alloc_stats();
        let label_json = match label {
            Some(l) => serde_json::to_string(l).unwrap_or_else(|_| "\"\"".to_string()),
            None => "null".to_string(),
        };
        eprintln!(
            "AVOCET_MAP_COUNTERS {{\"label\":{label_json},\
            \"clone_callbacks\":{},\"trivial_clones\":{},\"drop_callbacks\":{},\"raw_moves\":{},\
            \"map_news\":{},\"map_copies\":{},\"cow_unique_hits\":{},\"cow_shared_copies\":{},\
            \"cow_failed_copies\":{},\"map_drop_calls\":{},\"map_final_drops\":{},\
            \"duplicate_replacements\":{},\"get_hits\":{},\"get_misses\":{},\
            \"remove_hits\":{},\"remove_misses\":{},\"contains_calls\":{},\"borrowed_lookups\":{},\
            \"iter_begins\":{},\"iter_ends\":{},\"indirect_allocs\":{},\"indirect_frees\":{},\
            \"alloc_count\":{},\"free_count\":{},\"live_objects\":{},\"live_bytes\":{}}}",
            m.clone_callbacks,
            m.trivial_clones,
            m.drop_callbacks,
            m.raw_moves,
            m.map_news,
            m.map_copies,
            m.cow_unique_hits,
            m.cow_shared_copies,
            m.cow_failed_copies,
            m.map_drop_calls,
            m.map_final_drops,
            m.duplicate_replacements,
            m.get_hits,
            m.get_misses,
            m.remove_hits,
            m.remove_misses,
            m.contains_calls,
            m.borrowed_lookups,
            ITER_BEGINS.load(Ordering::Relaxed),
            ITER_ENDS.load(Ordering::Relaxed),
            m.indirect_allocs,
            m.indirect_frees,
            a.alloc_count,
            a.free_count,
            a.live_objects,
            a.live_bytes,
        );
    }

    #[cfg(feature = "map-counters")]
    pub fn prepare_for_jit_test() {
        if dump_requested() {
            reset();
            ITER_BEGINS.store(0, Ordering::Relaxed);
            ITER_ENDS.store(0, Ordering::Relaxed);
            crate::alloc::reset_alloc_stats();
            ALREADY_DUMPED.store(true, Ordering::SeqCst);
        }
    }

    #[cfg(feature = "map-counters")]
    pub fn dump_if_requested(label: Option<&str>) {
        if dump_requested() {
            ALREADY_DUMPED.store(true, Ordering::SeqCst);
            emit_dump(label);
        }
    }

    #[cfg(not(feature = "map-counters"))]
    pub fn prepare_for_jit_test() {}

    #[cfg(not(feature = "map-counters"))]
    pub fn dump_if_requested(_label: Option<&str>) {}
}

#[cfg(not(any(test, feature = "map-counters")))]
mod map_counters {
    use super::MapOwnershipStats;

    #[inline(always)]
    pub fn stats() -> MapOwnershipStats {
        MapOwnershipStats::default()
    }

    #[inline(always)]
    pub fn reset() {}

    #[inline(always)]
    pub fn record(_f: impl FnOnce(&mut MapOwnershipStats)) {}

    #[inline(always)]
    pub fn prepare_for_jit_test() {}

    #[inline(always)]
    pub fn dump_if_requested(_label: Option<&str>) {}
}

/// Returns the current thread's Map ownership counters (all zero when `map-counters` is off).
pub fn map_ownership_stats() -> MapOwnershipStats {
    map_counters::stats()
}

/// Resets the current thread's Map ownership counters to zero.
pub fn reset_map_ownership_stats() {
    map_counters::reset();
}

/// Resets counters before executing a JIT `test` block when `AVOCET_DUMP_MAP_COUNTERS=1`.
pub fn prepare_map_counters_for_jit_test() {
    map_counters::prepare_for_jit_test();
}

/// Emits the JSON `AVOCET_MAP_COUNTERS` summary line to stderr if requested by the environment.
pub fn dump_map_counters_if_requested(label: Option<&str>) {
    map_counters::dump_if_requested(label);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoragePolicy {
    ZeroSized,
    Inline8,
    Inline16,
    Indirect,
}

impl ValueDescriptorV1 {
    pub(crate) fn storage_policy(&self) -> StoragePolicy {
        if self.size == 0 {
            StoragePolicy::ZeroSized
        } else if self.size <= 8 && self.align <= 8 {
            StoragePolicy::Inline8
        } else if self.size <= 16 && self.align <= 8 {
            StoragePolicy::Inline16
        } else {
            StoragePolicy::Indirect
        }
    }
}

/// Raw, initialized value bytes stored inside a Map's `HashMap` or a `std.arena.Pool`.
///
/// Implementations intentionally have no `Drop`: the container (`NativeMap`, `NativePool`) owns
/// the single `ValueDescriptorV1` and every entry inside its table is initialized, while temporary values outside the table are
/// owned by [`OwnedSlot`]. This prevents Rust's container moves/rehashes from fighting typed
/// `drop_at` callbacks.
pub(crate) trait RawSlot: Sized {
    const NEEDS_DEALLOC: bool = false;

    fn alloc_uninit(descriptor: ValueDescriptorV1) -> Result<Self, i32>;
    fn as_ptr(&self) -> *const u8;
    fn as_mut_ptr(&mut self) -> *mut u8;
    unsafe fn dealloc_storage(self, descriptor: ValueDescriptorV1);
}

#[derive(Clone, Copy)]
pub(crate) struct ZeroSizedSlot;

impl RawSlot for ZeroSizedSlot {
    fn alloc_uninit(_descriptor: ValueDescriptorV1) -> Result<Self, i32> {
        Ok(Self)
    }

    fn as_ptr(&self) -> *const u8 {
        NonNull::<u8>::dangling().as_ptr()
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        NonNull::<u8>::dangling().as_ptr()
    }

    unsafe fn dealloc_storage(self, _descriptor: ValueDescriptorV1) {}
}

#[repr(align(8))]
#[derive(Clone, Copy)]
pub(crate) struct Inline8Slot([MaybeUninit<u8>; 8]);

impl RawSlot for Inline8Slot {
    fn alloc_uninit(_descriptor: ValueDescriptorV1) -> Result<Self, i32> {
        Ok(Self([MaybeUninit::uninit(); 8]))
    }

    fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr().cast()
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr().cast()
    }

    unsafe fn dealloc_storage(self, _descriptor: ValueDescriptorV1) {}
}

#[repr(align(8))]
#[derive(Clone, Copy)]
pub(crate) struct Inline16Slot([MaybeUninit<u8>; 16]);

impl RawSlot for Inline16Slot {
    fn alloc_uninit(_descriptor: ValueDescriptorV1) -> Result<Self, i32> {
        Ok(Self([MaybeUninit::uninit(); 16]))
    }

    fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr().cast()
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr().cast()
    }

    unsafe fn dealloc_storage(self, _descriptor: ValueDescriptorV1) {}
}

pub(crate) struct IndirectSlot(NonNull<u8>);

impl RawSlot for IndirectSlot {
    const NEEDS_DEALLOC: bool = true;

    fn alloc_uninit(descriptor: ValueDescriptorV1) -> Result<Self, i32> {
        let layout = descriptor.layout();
        let ptr = NonNull::new(unsafe { alloc(layout) }).ok_or(MAP_ALLOC)?;
        map_counters::record(|s| s.indirect_allocs += 1);
        Ok(Self(ptr))
    }

    fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_ptr()
    }

    unsafe fn dealloc_storage(self, descriptor: ValueDescriptorV1) {
        map_counters::record(|s| s.indirect_frees += 1);
        unsafe { dealloc(self.0.as_ptr(), descriptor.layout()) };
    }
}

/// RAII owner of a single slot outside a `HashMap`, tracking initialization state and descriptor
/// so early returns and clone/allocation failures drop initialized values and free Indirect
/// storage exactly once.
struct OwnedSlot<'d, S: RawSlot> {
    descriptor: &'d ValueDescriptorV1,
    storage: ManuallyDrop<S>,
    initialized: bool,
}

impl<'d, S: RawSlot> OwnedSlot<'d, S> {
    fn uninitialized(descriptor: &'d ValueDescriptorV1) -> Result<Self, i32> {
        Ok(Self {
            descriptor,
            storage: ManuallyDrop::new(S::alloc_uninit(*descriptor)?),
            initialized: false,
        })
    }

    /// Takes ownership of an already-initialized slot removed or displaced from a table.
    fn from_initialized(descriptor: &'d ValueDescriptorV1, storage: S) -> Self {
        Self {
            descriptor,
            storage: ManuallyDrop::new(storage),
            initialized: true,
        }
    }

    /// Moves an initialized representation out of `source` without cloning it. On storage
    /// allocation failure the callee consumes and drops `source`, matching the owned v1 ABI.
    unsafe fn move_from(descriptor: &'d ValueDescriptorV1, source: *mut u8) -> Result<Self, i32> {
        let mut slot = match Self::uninitialized(descriptor) {
            Ok(slot) => slot,
            Err(status) => {
                if let Some(drop_at) = descriptor.drop_at {
                    map_counters::record(|s| s.drop_callbacks += 1);
                    unsafe { drop_at(source) };
                }
                return Err(status);
            }
        };
        if descriptor.size != 0 {
            unsafe { std::ptr::copy_nonoverlapping(source, slot.as_mut_ptr(), descriptor.size) };
        }
        map_counters::record(|s| s.raw_moves += 1);
        slot.initialized = true;
        Ok(slot)
    }

    fn try_clone_from(descriptor: &'d ValueDescriptorV1, source: &S) -> Result<Self, i32> {
        let mut copy = Self::uninitialized(descriptor)?;
        let status = if let Some(clone_into) = descriptor.clone_into {
            map_counters::record(|s| s.clone_callbacks += 1);
            unsafe { clone_into(copy.as_mut_ptr(), source.as_ptr()) }
        } else {
            map_counters::record(|s| s.trivial_clones += 1);
            if descriptor.size != 0 {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        source.as_ptr(),
                        copy.as_mut_ptr(),
                        descriptor.size,
                    )
                };
            }
            0
        };
        if status != 0 {
            return Err(MAP_CLONE);
        }
        copy.initialized = true;
        Ok(copy)
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.storage.as_mut_ptr()
    }

    /// Transfers sole ownership of this initialized slot into a `HashMap`.
    fn into_raw(mut self) -> S {
        debug_assert!(self.initialized);
        self.initialized = false;
        let raw = unsafe { ManuallyDrop::take(&mut self.storage) };
        std::mem::forget(self);
        raw
    }

    /// Moves the initialized bytes out to `dst`, leaving `self` uninitialized so `Drop` only
    /// frees any Indirect backing allocation without calling `drop_at`.
    unsafe fn move_out_to(mut self, dst: *mut u8) {
        debug_assert!(self.initialized);
        if self.descriptor.size != 0 {
            unsafe {
                std::ptr::copy_nonoverlapping(self.storage.as_ptr(), dst, self.descriptor.size)
            };
        }
        map_counters::record(|s| s.raw_moves += 1);
        self.initialized = false;
    }
}

impl<S: RawSlot> Drop for OwnedSlot<'_, S> {
    fn drop(&mut self) {
        if self.initialized {
            if let Some(drop_at) = self.descriptor.drop_at {
                map_counters::record(|s| s.drop_callbacks += 1);
                unsafe { drop_at(self.as_mut_ptr()) };
            }
            self.initialized = false;
        }
        let storage = unsafe { ManuallyDrop::take(&mut self.storage) };
        unsafe { storage.dealloc_storage(*self.descriptor) };
    }
}

fn read_slot_word<S: RawSlot>(slot: &S, descriptor: &ValueDescriptorV1) -> u64 {
    debug_assert!(descriptor.size <= 8);
    let mut word = 0u64;
    if descriptor.size != 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(
                slot.as_ptr(),
                (&mut word as *mut u64).cast(),
                descriptor.size,
            )
        };
    }
    word
}

unsafe fn copy_value_out<S: RawSlot>(
    slot: &S,
    descriptor: &ValueDescriptorV1,
    out: *mut u8,
) -> i32 {
    if let Some(clone_into) = descriptor.clone_into {
        map_counters::record(|s| s.clone_callbacks += 1);
        if unsafe { clone_into(out, slot.as_ptr()) } != 0 {
            return MAP_CLONE;
        }
    } else {
        map_counters::record(|s| s.trivial_clones += 1);
        if descriptor.size != 0 {
            unsafe { std::ptr::copy_nonoverlapping(slot.as_ptr(), out, descriptor.size) };
        }
    }
    MAP_OK
}

#[inline]
fn lookup_entry<'a, K, S, Q>(table: &'a HashMap<K, S>, key: &Q) -> Option<&'a S>
where
    K: Borrow<Q>,
    Q: Hash + Eq + ?Sized,
{
    // Use the standard RandomState one-shot path, also used by std::collections::HashMap.
    let hash = table.hasher().hash_one(key);
    table
        .raw_table()
        .get(hash, |(stored, _)| key == stored.borrow())
        .map(|(_, slot)| slot)
}

/// Immutable, atomically shared string payload owned by the native Map.
struct MapStringKey {
    payload: NonNull<u8>,
    len: usize,
}

impl MapStringKey {
    fn new(bytes: &[u8]) -> Result<Self, i32> {
        let payload = crate::collections::try_str_new(bytes).ok_or(MAP_ALLOC)?;
        unsafe { crate::alloc::avocet_promote_atomic(payload.as_ptr()) };
        Ok(Self {
            payload,
            len: bytes.len(),
        })
    }

    /// Stores the reference that the caller hands over. Compiled code often keeps another one,
    /// so the string may be shared: nothing changes a shared or atomic string in place.
    fn from_owned(key: OwnedKey) -> Result<Self, i32> {
        let Some(payload) = NonNull::new(key.0 as *mut u8) else {
            return Self::new(&[]);
        };
        let bytes = unsafe { avocet_str_bytes(payload.as_ptr()) };
        let header = unsafe { &*crate::alloc::header_ptr_const(payload.as_ptr()) };
        // Static strings can belong to code that is unloaded before the map, and pinned ones to
        // foreign code.
        if header.is_pinned()
            || !matches!(
                header.kind(),
                HeaderKind::ThreadLocal | HeaderKind::SharedAtomic
            )
        {
            return Self::new(bytes);
        }
        header.promote_to_atomic();
        std::mem::forget(key);
        Ok(Self {
            payload,
            len: bytes.len(),
        })
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: The map owns the immutable payload, including the trailing NUL.
        unsafe { std::slice::from_raw_parts(self.payload.as_ptr().add(size_of::<u64>()), self.len) }
    }
}

impl Clone for MapStringKey {
    fn clone(&self) -> Self {
        unsafe { crate::alloc::avocet_dup(self.payload.as_ptr()) };
        Self {
            payload: self.payload,
            len: self.len,
        }
    }
}

impl Drop for MapStringKey {
    fn drop(&mut self) {
        unsafe { crate::collections::avocet_str_drop(self.payload.as_ptr()) };
    }
}

impl Borrow<[u8]> for MapStringKey {
    fn borrow(&self) -> &[u8] {
        self.bytes()
    }
}

impl PartialEq for MapStringKey {
    fn eq(&self, other: &Self) -> bool {
        self.bytes() == other.bytes()
    }
}

impl Eq for MapStringKey {}

impl Hash for MapStringKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.bytes().hash(state);
    }
}

fn drop_table_values<K, S: RawSlot>(map: &mut HashMap<K, S>, descriptor: &ValueDescriptorV1) {
    if descriptor.drop_at.is_none() && !S::NEEDS_DEALLOC {
        return;
    }
    for (_, slot) in map.drain() {
        drop(OwnedSlot::from_initialized(descriptor, slot));
    }
}

/// Tables below this size keep their keys in the processor cache, where batches only add work.
const BATCHED_KEY_DROP_MIN: usize = 1 << 14;

/// Drops the keys of a large string table in batches. The keys lie scattered in memory, so reading
/// the headers of a batch first lets the processor load them at the same time.
fn drop_string_keys<S>(map: &mut HashMap<MapStringKey, S>) {
    if map.len() < BATCHED_KEY_DROP_MIN {
        return map.clear();
    }
    let mut keys = map.drain().map(|(key, _)| key);
    loop {
        let batch: [Option<MapStringKey>; 16] = std::array::from_fn(|_| keys.next());
        if batch[0].is_none() {
            return;
        }
        let headers = batch.iter().flatten().fold(0, |seen, key| {
            seen ^ unsafe { (*crate::alloc::header_ptr_const(key.payload.as_ptr())).load_raw() }
        });
        std::hint::black_box(headers);
    }
}

unsafe fn insert_scalar_entry<S: RawSlot>(
    map: &mut HashMap<u64, S>,
    descriptor: &ValueDescriptorV1,
    key: u64,
    value: *mut u8,
) -> i32 {
    let incoming = match unsafe { OwnedSlot::<S>::move_from(descriptor, value) } {
        Ok(slot) => slot,
        Err(status) => return status,
    };
    if let Some(existing) = map.get_mut(&key) {
        map_counters::record(|s| s.duplicate_replacements += 1);
        let old = std::mem::replace(existing, incoming.into_raw());
        drop(OwnedSlot::from_initialized(descriptor, old));
        return MAP_OK;
    }
    if map.try_reserve(1).is_err() {
        return MAP_ALLOC;
    }
    let old = map.insert(key, incoming.into_raw());
    if let Some(old) = old {
        drop(OwnedSlot::from_initialized(descriptor, old));
    }
    MAP_OK
}

unsafe fn insert_string_entry<S: RawSlot>(
    map: &mut HashMap<MapStringKey, S>,
    descriptor: &ValueDescriptorV1,
    key_word: u64,
    value: *mut u8,
) -> i32 {
    let owned_key = OwnedKey(key_word);
    let incoming = match unsafe { OwnedSlot::<S>::move_from(descriptor, value) } {
        Ok(slot) => slot,
        Err(status) => return status,
    };
    let bytes = unsafe { avocet_str_bytes(key_word as *const u8) };
    // Duplicate string keys preserve the stored key without allocating a new key buffer.
    let hasher = map.hasher().clone();
    let hash = hasher.hash_one(bytes);
    let table = map.raw_table_mut();
    if let Some((_, existing)) = table.get_mut(hash, |(stored, _)| stored.bytes() == bytes) {
        map_counters::record(|s| s.duplicate_replacements += 1);
        let old = std::mem::replace(existing, incoming.into_raw());
        drop(OwnedSlot::from_initialized(descriptor, old));
        return MAP_OK;
    }
    let key = match MapStringKey::from_owned(owned_key) {
        Ok(key) => key,
        Err(status) => return status,
    };
    let rehash = |(stored, _): &(MapStringKey, S)| hasher.hash_one(stored.bytes());
    if table.try_reserve(1, rehash).is_err() {
        return MAP_ALLOC;
    }
    // The key is absent, so the hash of the search above also places the new entry.
    table.insert(hash, (key, incoming.into_raw()), rehash);
    MAP_OK
}

fn copy_scalar_table<S: RawSlot>(
    src: &HashMap<u64, S>,
    dst: &mut HashMap<u64, S>,
    descriptor: &ValueDescriptorV1,
) -> i32 {
    if dst.try_reserve(src.len()).is_err() {
        return MAP_ALLOC;
    }
    for (&key, slot) in src {
        let copy = match OwnedSlot::try_clone_from(descriptor, slot) {
            Ok(copy) => copy,
            Err(status) => return status,
        };
        dst.insert(key, copy.into_raw());
    }
    MAP_OK
}

fn copy_string_table<S: RawSlot>(
    src: &HashMap<MapStringKey, S>,
    dst: &mut HashMap<MapStringKey, S>,
    descriptor: &ValueDescriptorV1,
) -> i32 {
    if dst.try_reserve(src.len()).is_err() {
        return MAP_ALLOC;
    }
    for (key, slot) in src {
        let key_copy = match MapStringKey::new(key.bytes()) {
            Ok(key) => key,
            Err(status) => return status,
        };
        let copy = match OwnedSlot::try_clone_from(descriptor, slot) {
            Ok(copy) => copy,
            Err(status) => return status,
        };
        dst.insert(key_copy, copy.into_raw());
    }
    MAP_OK
}

fn copy_trivial_table<K: Clone, S: Copy>(src: &HashMap<K, S>) -> Result<HashMap<K, S>, i32> {
    // For the pinned SwissTable version, requesting half the bucket count gives exactly
    // that bucket count (including the 1-bucket empty singleton and the 4/8-bucket tables).
    // Using src.capacity() here would lose buckets when tombstones consume capacity.
    let buckets = src.raw_table().buckets();
    let mut table = RawTable::try_with_capacity(buckets / 2).map_err(|_| MAP_ALLOC)?;
    if table.buckets() != buckets {
        return Err(MAP_ALLOC);
    }
    // Equal bucket counts make clone_from allocation-free. It copies control bytes and
    // clones initialized entries at their original indices. Key Clone only retains.
    table.clone_from(src.raw_table());
    let mut dst = HashMap::with_hasher(src.hasher().clone());
    *dst.raw_table_mut() = table;
    map_counters::record(|s| s.trivial_clones += src.len() as u64);
    Ok(dst)
}

#[cfg(test)]
mod cow_trivial_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn cow_trivial_preserves_buckets_order_and_seed_without_hashing() {
        #[derive(Clone, PartialEq, Eq)]
        struct Key<'a>(u64, &'a Cell<bool>);

        impl Hash for Key<'_> {
            fn hash<H: Hasher>(&self, state: &mut H) {
                assert!(!self.1.get(), "COW must not hash keys");
                self.0.hash(state);
            }
        }

        let cloning = Cell::new(false);
        for len in [0, 1, 3, 4, 7, 8, 256, 2048] {
            let mut source = HashMap::default();
            for i in 0..len {
                source.insert(Key(i, &cloning), i * 17);
            }
            if len == 2048 {
                for i in 0..len {
                    if i % 16 != 0 {
                        source.remove(&Key(i, &cloning));
                    }
                }
            }
            if len == 256 {
                for i in 0..len {
                    source.remove(&Key(i, &cloning));
                }
            }
            cloning.set(true);
            let mut fork = copy_trivial_table(&source).unwrap();
            cloning.set(false);
            assert_eq!(source.raw_table().buckets(), fork.raw_table().buckets());
            assert_eq!(source.capacity(), fork.capacity());
            assert_eq!(
                source.hasher().hash_one(19u64),
                fork.hasher().hash_one(19u64)
            );
            assert!(source.iter().eq(fork.iter()));
            if !source.is_empty() {
                assert_eq!(fork.insert(Key(0, &cloning), 91), Some(0));
                assert_eq!(source.remove(&Key(0, &cloning)), Some(0));
                assert_eq!(fork.get(&Key(0, &cloning)), Some(&91));
            }
        }
    }

    #[test]
    fn cow_trivial_string_keys_are_retained_until_the_last_table_drops() {
        assert_eq!(
            crate::collections::checked_str_alloc_size(usize::MAX).ok_or(MAP_ALLOC),
            Err(MAP_ALLOC)
        );
        assert_eq!(
            crate::collections::checked_str_alloc_size(isize::MAX as usize).ok_or(MAP_ALLOC),
            Err(MAP_ALLOC)
        );
        for bytes in [b"".as_slice(), "키\0".as_bytes()] {
            let mut source = HashMap::default();
            source.insert(
                MapStringKey::new(bytes).unwrap(),
                Inline8Slot([MaybeUninit::new(0); 8]),
            );
            let fork = copy_trivial_table(&source).unwrap();
            let original = source.keys().next().unwrap();
            let copy = fork.keys().next().unwrap();
            assert_eq!(copy.payload, original.payload);
            // SAFETY: copy owns a live reference for both reads of the refcount.
            let header = unsafe { &*crate::alloc::header_ptr_const(copy.payload.as_ptr()) };
            assert_eq!(header.ref_count(), 1);
            drop(source);
            assert_eq!(header.ref_count(), 0);
            assert_eq!(copy.bytes(), bytes);
            assert!(fork.contains_key(bytes));
            drop(fork);
        }
    }
}

#[cfg(test)]
mod owned_key_tests {
    use super::*;
    use crate::alloc::{StaticBox, avocet_pin, avocet_unpin, header_ptr_const};
    use crate::collections::avocet_str_append_owned;

    fn owned(bytes: &[u8]) -> *mut u8 {
        unsafe { avocet_str_new(bytes.as_ptr(), bytes.len()) }
    }

    fn insert(string: *mut u8) -> MapStringKey {
        MapStringKey::from_owned(OwnedKey(string as u64)).unwrap()
    }

    #[test]
    fn heap_keys_are_stored_without_a_copy() {
        for bytes in [b"".as_slice(), b"key123", "키\0".as_bytes()] {
            let string = owned(bytes);
            let key = insert(string);
            assert_eq!(key.payload.as_ptr(), string);
            assert_eq!(key.bytes(), bytes);
        }
    }

    #[test]
    fn dropping_a_large_table_releases_every_key_once() {
        for len in [BATCHED_KEY_DROP_MIN - 1, BATCHED_KEY_DROP_MIN + 5] {
            let live = crate::alloc::alloc_stats().live_objects;
            let mut table = HashMap::default();
            for i in 0..len {
                table.insert(insert(owned(i.to_string().as_bytes())), ZeroSizedSlot);
            }
            let shared = copy_trivial_table(&table).unwrap();
            drop_string_keys(&mut table);
            assert!(table.is_empty());
            assert_eq!(crate::alloc::alloc_stats().live_objects, live + len as u64);
            assert!(shared.contains_key(b"7".as_slice()));
            let mut shared = shared;
            drop_string_keys(&mut shared);
            assert_eq!(crate::alloc::alloc_stats().live_objects, live);
        }
    }

    #[test]
    fn appending_to_a_string_stored_as_a_key_leaves_the_key_unchanged() {
        let string = owned(b"abc");
        unsafe { avocet_dup(string) };
        let key = insert(string);
        // "abc" has room for one more byte, which an unshared string would use in place.
        let suffix = owned(b"d");
        let longer = unsafe { avocet_str_append_owned(string, suffix) };
        assert_ne!(longer, string);
        assert_eq!(key.bytes(), b"abc");
        assert_eq!(unsafe { avocet_str_bytes(longer) }, b"abcd");
        assert_eq!(unsafe { (*header_ptr_const(string)).ref_count() }, 0);
        drop(key);
        unsafe {
            assert!(avocet_str_drop(longer));
            assert!(avocet_str_drop(suffix));
        }
    }

    #[test]
    fn pinned_static_and_null_keys_are_copied() {
        let string = owned(b"pinned");
        unsafe {
            avocet_dup(string);
            avocet_pin(string);
        }
        let key = insert(string);
        assert_ne!(key.payload.as_ptr(), string);
        assert_eq!(key.bytes(), b"pinned");
        unsafe {
            avocet_unpin(string);
            assert!(avocet_str_drop(string));
        }

        static CONST: StaticBox<(u64, [u8; 8])> = StaticBox::new((3, *b"lit\0\0\0\0\0"));
        let literal = std::ptr::from_ref(CONST.get()).cast::<u8>().cast_mut();
        let key = insert(literal);
        assert_ne!(key.payload.as_ptr(), literal);
        assert_eq!(key.bytes(), b"lit");

        assert_eq!(insert(std::ptr::null_mut()).bytes(), b"");
    }
}

enum MapTable {
    ScalarZero(HashMap<u64, ZeroSizedSlot>),
    ScalarInline8(HashMap<u64, Inline8Slot>),
    ScalarInline16(HashMap<u64, Inline16Slot>),
    ScalarIndirect(HashMap<u64, IndirectSlot>),
    StringZero(HashMap<MapStringKey, ZeroSizedSlot>),
    StringInline8(HashMap<MapStringKey, Inline8Slot>),
    StringInline16(HashMap<MapStringKey, Inline16Slot>),
    StringIndirect(HashMap<MapStringKey, IndirectSlot>),
}

impl MapTable {
    fn empty_for(key_kind: MapKeyKind, descriptor: ValueDescriptorV1) -> Self {
        match (key_kind, descriptor.storage_policy()) {
            (MapKeyKind::Scalar, StoragePolicy::ZeroSized) => Self::ScalarZero(HashMap::default()),
            (MapKeyKind::Scalar, StoragePolicy::Inline8) => Self::ScalarInline8(HashMap::default()),
            (MapKeyKind::Scalar, StoragePolicy::Inline16) => {
                Self::ScalarInline16(HashMap::default())
            }
            (MapKeyKind::Scalar, StoragePolicy::Indirect) => {
                Self::ScalarIndirect(HashMap::default())
            }
            (MapKeyKind::String, StoragePolicy::ZeroSized) => Self::StringZero(HashMap::default()),
            (MapKeyKind::String, StoragePolicy::Inline8) => Self::StringInline8(HashMap::default()),
            (MapKeyKind::String, StoragePolicy::Inline16) => {
                Self::StringInline16(HashMap::default())
            }
            (MapKeyKind::String, StoragePolicy::Indirect) => {
                Self::StringIndirect(HashMap::default())
            }
        }
    }

    fn try_copy_trivial(&self, descriptor: &ValueDescriptorV1) -> Result<Option<Self>, i32> {
        if descriptor.clone_into.is_some() || descriptor.drop_at.is_some() {
            return Ok(None);
        }
        Ok(Some(match self {
            Self::ScalarZero(src) => Self::ScalarZero(copy_trivial_table(src)?),
            Self::ScalarInline8(src) => Self::ScalarInline8(copy_trivial_table(src)?),
            Self::ScalarInline16(src) => Self::ScalarInline16(copy_trivial_table(src)?),
            Self::StringZero(src) => Self::StringZero(copy_trivial_table(src)?),
            Self::StringInline8(src) => Self::StringInline8(copy_trivial_table(src)?),
            Self::StringInline16(src) => Self::StringInline16(copy_trivial_table(src)?),
            Self::ScalarIndirect(_) | Self::StringIndirect(_) => return Ok(None),
        }))
    }

    fn len(&self) -> usize {
        match self {
            Self::ScalarZero(m) => m.len(),
            Self::ScalarInline8(m) => m.len(),
            Self::ScalarInline16(m) => m.len(),
            Self::ScalarIndirect(m) => m.len(),
            Self::StringZero(m) => m.len(),
            Self::StringInline8(m) => m.len(),
            Self::StringInline16(m) => m.len(),
            Self::StringIndirect(m) => m.len(),
        }
    }

    fn capacity(&self) -> usize {
        match self {
            Self::ScalarZero(m) => m.capacity(),
            Self::ScalarInline8(m) => m.capacity(),
            Self::ScalarInline16(m) => m.capacity(),
            Self::ScalarIndirect(m) => m.capacity(),
            Self::StringZero(m) => m.capacity(),
            Self::StringInline8(m) => m.capacity(),
            Self::StringInline16(m) => m.capacity(),
            Self::StringIndirect(m) => m.capacity(),
        }
    }

    fn drop_all(&mut self, descriptor: &ValueDescriptorV1) {
        match self {
            Self::ScalarZero(m) => drop_table_values(m, descriptor),
            Self::ScalarInline8(m) => drop_table_values(m, descriptor),
            Self::ScalarInline16(m) => drop_table_values(m, descriptor),
            Self::ScalarIndirect(m) => drop_table_values(m, descriptor),
            Self::StringZero(m) => {
                drop_table_values(m, descriptor);
                drop_string_keys(m);
            }
            Self::StringInline8(m) => {
                drop_table_values(m, descriptor);
                drop_string_keys(m);
            }
            Self::StringInline16(m) => {
                drop_table_values(m, descriptor);
                drop_string_keys(m);
            }
            Self::StringIndirect(m) => {
                drop_table_values(m, descriptor);
                drop_string_keys(m);
            }
        }
    }
}

/// The string key a map insertion consumes, released on every path out of it.
struct OwnedKey(u64);

impl Drop for OwnedKey {
    fn drop(&mut self) {
        unsafe { avocet_str_drop(self.0 as *mut u8) };
    }
}

struct NativeMap {
    table: MapTable,
    key_kind: MapKeyKind,
    value_descriptor: ValueDescriptorV1,
}

impl Drop for NativeMap {
    fn drop(&mut self) {
        let descriptor = self.value_descriptor;
        self.table.drop_all(&descriptor);
    }
}

/// Opaque caller-owned storage for a borrowed map iterator. The fixed ABI size avoids allocating
/// an iterator object on the heap; the map must remain live and unmodified until `iter_end`.
pub const AVOCET_MAP_ITER_STATE_BYTES: usize = 64;

enum NativeMapIter {
    ScalarZero(HashMapIter<'static, u64, ZeroSizedSlot>),
    ScalarInline8(HashMapIter<'static, u64, Inline8Slot>),
    ScalarInline16(HashMapIter<'static, u64, Inline16Slot>),
    ScalarIndirect(HashMapIter<'static, u64, IndirectSlot>),
    StringZero(HashMapIter<'static, MapStringKey, ZeroSizedSlot>),
    StringInline8(HashMapIter<'static, MapStringKey, Inline8Slot>),
    StringInline16(HashMapIter<'static, MapStringKey, Inline16Slot>),
    StringIndirect(HashMapIter<'static, MapStringKey, IndirectSlot>),
}

const _: () = {
    assert!(size_of::<NativeMapIter>() <= AVOCET_MAP_ITER_STATE_BYTES);
    assert!(align_of::<NativeMapIter>() <= align_of::<u64>());
};

/// Returns the required size for stack storage passed to `avocet_map_iter_begin_v1`.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_map_iter_state_size_v1() -> u64 {
    AVOCET_MAP_ITER_STATE_BYTES as u64
}

/// Initializes a borrowed iterator in caller-owned storage. The caller keeps the map alive,
/// does not mutate it, and calls `avocet_map_iter_end_v1` exactly once after a successful begin.
///
/// # Safety
/// `map` must be null or point to a live `NativeMap` that remains alive and unmutated until
/// `avocet_map_iter_end_v1` is called. `state` must be null or point to at least
/// `avocet_map_iter_state_size_v1()` writable bytes aligned to `align_of::<NativeMapIter>()`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_iter_begin_v1(map: *const u8, state: *mut u8) -> i32 {
    if map.is_null()
        || state.is_null()
        || (state as usize) % std::mem::align_of::<NativeMapIter>() != 0
    {
        return MAP_INVALID;
    }
    let native_map = unsafe { &*map.cast::<NativeMap>() };
    let iter = match &native_map.table {
        MapTable::ScalarZero(m) => NativeMapIter::ScalarZero(unsafe {
            std::mem::transmute::<
                HashMapIter<'_, u64, ZeroSizedSlot>,
                HashMapIter<'static, u64, ZeroSizedSlot>,
            >(m.iter())
        }),
        MapTable::ScalarInline8(m) => NativeMapIter::ScalarInline8(unsafe {
            std::mem::transmute::<
                HashMapIter<'_, u64, Inline8Slot>,
                HashMapIter<'static, u64, Inline8Slot>,
            >(m.iter())
        }),
        MapTable::ScalarInline16(m) => NativeMapIter::ScalarInline16(unsafe {
            std::mem::transmute::<
                HashMapIter<'_, u64, Inline16Slot>,
                HashMapIter<'static, u64, Inline16Slot>,
            >(m.iter())
        }),
        MapTable::ScalarIndirect(m) => NativeMapIter::ScalarIndirect(unsafe {
            std::mem::transmute::<
                HashMapIter<'_, u64, IndirectSlot>,
                HashMapIter<'static, u64, IndirectSlot>,
            >(m.iter())
        }),
        MapTable::StringZero(m) => NativeMapIter::StringZero(unsafe {
            std::mem::transmute::<
                HashMapIter<'_, MapStringKey, ZeroSizedSlot>,
                HashMapIter<'static, MapStringKey, ZeroSizedSlot>,
            >(m.iter())
        }),
        MapTable::StringInline8(m) => NativeMapIter::StringInline8(unsafe {
            std::mem::transmute::<
                HashMapIter<'_, MapStringKey, Inline8Slot>,
                HashMapIter<'static, MapStringKey, Inline8Slot>,
            >(m.iter())
        }),
        MapTable::StringInline16(m) => NativeMapIter::StringInline16(unsafe {
            std::mem::transmute::<
                HashMapIter<'_, MapStringKey, Inline16Slot>,
                HashMapIter<'static, MapStringKey, Inline16Slot>,
            >(m.iter())
        }),
        MapTable::StringIndirect(m) => NativeMapIter::StringIndirect(unsafe {
            std::mem::transmute::<
                HashMapIter<'_, MapStringKey, IndirectSlot>,
                HashMapIter<'static, MapStringKey, IndirectSlot>,
            >(m.iter())
        }),
    };
    unsafe { state.cast::<NativeMapIter>().write(iter) };
    #[cfg(feature = "map-counters")]
    map_counters::ITER_BEGINS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    MAP_OK
}

/// Returns the next borrowed key/value. String keys are represented as a borrowed byte slice;
/// scalar keys use `key_word`. `found` is zero at end and one when outputs were written.
///
/// # Safety
/// `state` must have been initialized by `avocet_map_iter_begin_v1` and not yet ended, and the
/// iterated map must still be live and unmutated. Every non-null output pointer must be valid
/// and properly aligned for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_iter_next_v1(
    state: *mut u8,
    key_word: *mut u64,
    key_bytes: *mut *const u8,
    key_len: *mut u64,
    value: *mut *const u8,
    found: *mut u8,
) -> i32 {
    if state.is_null()
        || key_word.is_null()
        || key_bytes.is_null()
        || key_len.is_null()
        || value.is_null()
        || found.is_null()
        || (state as usize) % std::mem::align_of::<NativeMapIter>() != 0
    {
        return MAP_INVALID;
    }
    let iter = unsafe { &mut *state.cast::<NativeMapIter>() };
    let write_scalar = |k: u64, ptr: *const u8| unsafe {
        key_word.write(k);
        key_bytes.write(std::ptr::null());
        key_len.write(0);
        value.write(ptr);
        found.write(1);
    };
    let write_string = |bytes: &[u8], ptr: *const u8| unsafe {
        key_word.write(0);
        key_bytes.write(bytes.as_ptr());
        key_len.write(bytes.len() as u64);
        value.write(ptr);
        found.write(1);
    };
    match iter {
        NativeMapIter::ScalarZero(it) => match it.next() {
            Some((&k, s)) => write_scalar(k, s.as_ptr()),
            None => unsafe { found.write(0) },
        },
        NativeMapIter::ScalarInline8(it) => match it.next() {
            Some((&k, s)) => write_scalar(k, s.as_ptr()),
            None => unsafe { found.write(0) },
        },
        NativeMapIter::ScalarInline16(it) => match it.next() {
            Some((&k, s)) => write_scalar(k, s.as_ptr()),
            None => unsafe { found.write(0) },
        },
        NativeMapIter::ScalarIndirect(it) => match it.next() {
            Some((&k, s)) => write_scalar(k, s.as_ptr()),
            None => unsafe { found.write(0) },
        },
        NativeMapIter::StringZero(it) => match it.next() {
            Some((k, s)) => write_string(k.bytes(), s.as_ptr()),
            None => unsafe { found.write(0) },
        },
        NativeMapIter::StringInline8(it) => match it.next() {
            Some((k, s)) => write_string(k.bytes(), s.as_ptr()),
            None => unsafe { found.write(0) },
        },
        NativeMapIter::StringInline16(it) => match it.next() {
            Some((k, s)) => write_string(k.bytes(), s.as_ptr()),
            None => unsafe { found.write(0) },
        },
        NativeMapIter::StringIndirect(it) => match it.next() {
            Some((k, s)) => write_string(k.bytes(), s.as_ptr()),
            None => unsafe { found.write(0) },
        },
    }
    MAP_OK
}

/// Projects the UTF-8 byte output of a string-key iterator as a borrowed Avocet string.
///
/// # Safety
/// `bytes` must be the non-null string-key output of a successful `avocet_map_iter_next_v1`,
/// and the source map must remain live and unmodified while the returned string is borrowed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_iter_str_key_v1(bytes: *const u8) -> *const u8 {
    unsafe { bytes.sub(size_of::<u64>()) }
}

/// Ends a successfully initialized borrowed map iterator.
///
/// # Safety
/// `state` must be null or point to an iterator initialized by `avocet_map_iter_begin_v1` that
/// has not already been ended.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_iter_end_v1(state: *mut u8) {
    if !state.is_null() && (state as usize) % std::mem::align_of::<NativeMapIter>() == 0 {
        unsafe { std::ptr::drop_in_place(state.cast::<NativeMapIter>()) };
        #[cfg(feature = "map-counters")]
        map_counters::ITER_ENDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Finds a value by a borrowed scalar word or string byte slice. It never clones the value.
///
/// # Safety
/// `map` must be null or point to a live `NativeMap`. When the map uses string keys and
/// `key_len > 0`, `key_bytes` must be valid for reads of `key_len` bytes. `value` and `found`
/// must be valid writable pointers when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_lookup_borrowed_v1(
    map: *const u8,
    key_word: u64,
    key_bytes: *const u8,
    key_len: u64,
    value: *mut *const u8,
    found: *mut u8,
) -> i32 {
    if map.is_null() || value.is_null() || found.is_null() {
        return MAP_INVALID;
    }
    map_counters::record(|s| s.borrowed_lookups += 1);
    let map = unsafe { &*map.cast::<NativeMap>() };
    let ptr = if map.key_kind == MapKeyKind::String {
        if key_bytes.is_null() && key_len != 0 {
            return MAP_INVALID;
        }
        let Ok(key_len) = usize::try_from(key_len) else {
            return MAP_INVALID;
        };
        let bytes = if key_len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(key_bytes, key_len) }
        };
        match &map.table {
            MapTable::StringZero(m) => lookup_entry(m, bytes).map(RawSlot::as_ptr),
            MapTable::StringInline8(m) => lookup_entry(m, bytes).map(RawSlot::as_ptr),
            MapTable::StringInline16(m) => lookup_entry(m, bytes).map(RawSlot::as_ptr),
            MapTable::StringIndirect(m) => lookup_entry(m, bytes).map(RawSlot::as_ptr),
            _ => unreachable!("string map uses a string-keyed table"),
        }
    } else {
        match &map.table {
            MapTable::ScalarZero(m) => lookup_entry(m, &key_word).map(RawSlot::as_ptr),
            MapTable::ScalarInline8(m) => lookup_entry(m, &key_word).map(RawSlot::as_ptr),
            MapTable::ScalarInline16(m) => lookup_entry(m, &key_word).map(RawSlot::as_ptr),
            MapTable::ScalarIndirect(m) => lookup_entry(m, &key_word).map(RawSlot::as_ptr),
            _ => unreachable!("scalar map uses a scalar-keyed table"),
        }
    };
    if let Some(ptr) = ptr {
        unsafe {
            value.write(ptr);
            found.write(1);
        }
    } else {
        unsafe { found.write(0) };
    }
    MAP_OK
}

enum StringMapEntries<'a> {
    Zero(HashMapIter<'a, MapStringKey, ZeroSizedSlot>),
    Inline8 {
        iter: HashMapIter<'a, MapStringKey, Inline8Slot>,
        descriptor: ValueDescriptorV1,
    },
}

impl<'a> Iterator for StringMapEntries<'a> {
    type Item = (&'a [u8], u64);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Zero(iter) => iter.next().map(|(key, _)| (key.bytes(), 0)),
            Self::Inline8 { iter, descriptor } => iter
                .next()
                .map(|(key, slot)| (key.bytes(), read_slot_word(slot, descriptor))),
        }
    }
}

/// `map` must be a live native map with string keys, borrowed for the returned entries.
pub(crate) unsafe fn string_map_entries<'a>(
    map: *const u8,
) -> impl Iterator<Item = (&'a [u8], u64)> {
    let map = unsafe { &*map.cast::<NativeMap>() };
    match &map.table {
        MapTable::StringZero(m) => StringMapEntries::Zero(m.iter()),
        MapTable::StringInline8(m) => StringMapEntries::Inline8 {
            iter: m.iter(),
            descriptor: map.value_descriptor,
        },
        MapTable::StringInline16(_) | MapTable::StringIndirect(_) => {
            unreachable!("JSON map values fit within one word")
        }
        _ => unreachable!("JSON object keys must be strings"),
    }
}

unsafe extern "C" fn clone_pointer(dst: *mut u8, src: *const u8) -> i32 {
    let value = unsafe { src.cast::<*mut u8>().read() };
    unsafe { avocet_dup(value) };
    unsafe { dst.cast::<*mut u8>().write(value) };
    MAP_OK
}

unsafe extern "C" fn drop_string(slot: *mut u8) {
    unsafe { avocet_str_drop(slot.cast::<*mut u8>().read()) };
}

unsafe extern "C" fn drop_map(slot: *mut u8) {
    unsafe { avocet_map_drop_v1(slot.cast::<*mut u8>().read()) };
}

unsafe extern "C" fn drop_list(slot: *mut u8) {
    unsafe { avocet_list_drop(slot.cast::<*mut u8>().read()) };
}

unsafe extern "C" fn drop_string_list(slot: *mut u8) {
    unsafe { avocet_list_drop_str(slot.cast::<*mut u8>().read()) };
}

unsafe extern "C" fn drop_closure(slot: *mut u8) {
    unsafe { avocet_closure_drop(slot.cast::<*mut u8>().read()) };
}

unsafe extern "C" fn drop_python_object(slot: *mut u8) {
    unsafe { crate::python::avocet_py_object_drop(slot.cast::<*mut u8>().read()) };
}

unsafe extern "C" fn drop_python_error(slot: *mut u8) {
    unsafe { crate::python::avocet_py_error_drop(slot.cast::<*mut u8>().read()) };
}

pub(crate) fn value_descriptor_for_kind(
    kind: ValueKind,
    size: usize,
    align: usize,
) -> ValueDescriptorV1 {
    let base = ValueDescriptorV1::trivial(size, align);
    match kind {
        ValueKind::Scalar => base,
        ValueKind::String => ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_string),
            ..base
        },
        ValueKind::List => ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_list),
            ..base
        },
        ValueKind::StringList => ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_string_list),
            ..base
        },
        ValueKind::Map => ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_map),
            ..base
        },
        ValueKind::Closure => ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_closure),
            ..base
        },
        ValueKind::PythonObject => ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_python_object),
            ..base
        },
        ValueKind::PythonError => ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_python_error),
            ..base
        },
    }
}

fn parse_key_kind(kind: u32) -> Option<MapKeyKind> {
    match kind {
        x if x == MapKeyKind::Scalar as u32 => Some(MapKeyKind::Scalar),
        x if x == MapKeyKind::String as u32 => Some(MapKeyKind::String),
        _ => None,
    }
}

unsafe fn map_new(key_kind: MapKeyKind, descriptor: ValueDescriptorV1) -> *mut u8 {
    alloc_typed(NativeMap {
        table: MapTable::empty_for(key_kind, descriptor),
        key_kind,
        value_descriptor: descriptor,
    })
    .as_ptr()
    .cast()
}

/// Returns the current hash table capacity of a live native map (for memory efficiency tests).
///
/// # Safety
/// `map` must point to a live `NativeMap` created by `avocet_map_new_v1` or `avocet_map_copy_v1`.
pub unsafe fn map_table_capacity(map: *const u8) -> usize {
    unsafe { &*map.cast::<NativeMap>() }.table.capacity()
}

/// Creates a map using the common typed value descriptor ABI.
///
/// # Safety
/// `descriptor` must be null or point to a valid, aligned `ValueDescriptorV1` whose callback
/// pointers (if any) outlive the created map. `out_map` must be null or a valid, aligned
/// writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_new_v1(
    key_kind: u32,
    descriptor: *const ValueDescriptorV1,
    out_map: *mut *mut u8,
) -> i32 {
    if descriptor.is_null()
        || out_map.is_null()
        || (descriptor as usize) % std::mem::align_of::<ValueDescriptorV1>() != 0
        || (out_map as usize) % std::mem::align_of::<*mut u8>() != 0
    {
        return MAP_INVALID;
    }
    let Some(key_kind) = parse_key_kind(key_kind) else {
        return MAP_INVALID;
    };
    let descriptor = unsafe { *descriptor };
    if !descriptor.is_valid() {
        return MAP_INVALID;
    }
    let map = unsafe { map_new(key_kind, descriptor) };
    map_counters::record(|s| s.map_news += 1);
    unsafe { out_map.write(map) };
    MAP_OK
}

/// Inserts or replaces an entry, consuming one owned key and value reference.
///
/// # Safety
/// `map` must be null or point to a live, uniquely owned `NativeMap`. For string keys, `key`
/// must be an owned Avocet string pointer. `value` must point to an initialized value matching
/// the map descriptor's size and alignment (or may be null when `size == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_insert_owned_v1(map: *mut u8, key: u64, value: *mut u8) -> i32 {
    if map.is_null() {
        return MAP_INVALID;
    }
    let map = unsafe { &mut *map.cast::<NativeMap>() };
    let desc = map.value_descriptor;
    if (value.is_null() && desc.size != 0)
        || (!value.is_null() && !is_aligned_pow2(value as usize, desc.align))
    {
        return MAP_INVALID;
    }
    match &mut map.table {
        MapTable::ScalarZero(m) => unsafe { insert_scalar_entry(m, &desc, key, value) },
        MapTable::ScalarInline8(m) => unsafe { insert_scalar_entry(m, &desc, key, value) },
        MapTable::ScalarInline16(m) => unsafe { insert_scalar_entry(m, &desc, key, value) },
        MapTable::ScalarIndirect(m) => unsafe { insert_scalar_entry(m, &desc, key, value) },
        MapTable::StringZero(m) => unsafe { insert_string_entry(m, &desc, key, value) },
        MapTable::StringInline8(m) => unsafe { insert_string_entry(m, &desc, key, value) },
        MapTable::StringInline16(m) => unsafe { insert_string_entry(m, &desc, key, value) },
        MapTable::StringIndirect(m) => unsafe { insert_string_entry(m, &desc, key, value) },
    }
}

/// Looks up `key` and, when present, initializes `out` with an independent owned value copy.
///
/// # Safety
/// `map` must be null or point to a live `NativeMap`. For string keys, `key` must be a live
/// borrowed Avocet string pointer. `out` must point to uninitialized storage matching the map
/// descriptor's size and alignment, and `found` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_get_owned_v1(
    map: *const u8,
    key: u64,
    out: *mut u8,
    found: *mut u8,
) -> i32 {
    if map.is_null() || out.is_null() || found.is_null() {
        return MAP_INVALID;
    }
    let map = unsafe { &*map.cast::<NativeMap>() };
    let desc = &map.value_descriptor;
    if !is_aligned_pow2(out as usize, desc.align) {
        return MAP_INVALID;
    }
    // SAFETY: The caller supplies a live borrowed string for a string table and an
    // uninitialized output slot matching this descriptor. Preflight checked its alignment.
    let result = match &map.table {
        MapTable::ScalarZero(m) => {
            lookup_entry(m, &key).map(|s| unsafe { copy_value_out(s, desc, out) })
        }
        MapTable::ScalarInline8(m) => {
            lookup_entry(m, &key).map(|s| unsafe { copy_value_out(s, desc, out) })
        }
        MapTable::ScalarInline16(m) => {
            lookup_entry(m, &key).map(|s| unsafe { copy_value_out(s, desc, out) })
        }
        MapTable::ScalarIndirect(m) => {
            lookup_entry(m, &key).map(|s| unsafe { copy_value_out(s, desc, out) })
        }
        MapTable::StringZero(m) => lookup_entry(m, unsafe { avocet_str_bytes(key as *const u8) })
            .map(|s| unsafe { copy_value_out(s, desc, out) }),
        MapTable::StringInline8(m) => {
            lookup_entry(m, unsafe { avocet_str_bytes(key as *const u8) })
                .map(|s| unsafe { copy_value_out(s, desc, out) })
        }
        MapTable::StringInline16(m) => {
            lookup_entry(m, unsafe { avocet_str_bytes(key as *const u8) })
                .map(|s| unsafe { copy_value_out(s, desc, out) })
        }
        MapTable::StringIndirect(m) => {
            lookup_entry(m, unsafe { avocet_str_bytes(key as *const u8) })
                .map(|s| unsafe { copy_value_out(s, desc, out) })
        }
    };
    match result {
        Some(MAP_OK) => {
            map_counters::record(|s| s.get_hits += 1);
            unsafe { found.write(1) };
            MAP_OK
        }
        Some(err) => err,
        None => {
            map_counters::record(|s| s.get_misses += 1);
            unsafe { found.write(0) };
            MAP_OK
        }
    }
}

/// Removes a key and moves its initialized value to `out`. A missing key leaves `out` untouched.
/// The key is borrowed; the removed map entry's stored key is released by the callee.
///
/// # Safety
/// `map` must be null or point to a live, uniquely owned `NativeMap`. For string keys, `key`
/// must be a live borrowed Avocet string pointer. `out` must point to uninitialized storage
/// matching the map descriptor's size and alignment, and `found` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_remove_owned_v1(
    map: *mut u8,
    key: u64,
    out: *mut u8,
    found: *mut u8,
) -> i32 {
    if map.is_null() || out.is_null() || found.is_null() {
        return MAP_INVALID;
    }
    let map = unsafe { &mut *map.cast::<NativeMap>() };
    let desc = map.value_descriptor;
    if !is_aligned_pow2(out as usize, desc.align) {
        return MAP_INVALID;
    }
    let removed =
        match &mut map.table {
            MapTable::ScalarZero(m) => m.remove(&key).map(|s| unsafe {
                OwnedSlot::from_initialized(&desc, s).move_out_to(out);
            }),
            MapTable::ScalarInline8(m) => m.remove(&key).map(|s| unsafe {
                OwnedSlot::from_initialized(&desc, s).move_out_to(out);
            }),
            MapTable::ScalarInline16(m) => m.remove(&key).map(|s| unsafe {
                OwnedSlot::from_initialized(&desc, s).move_out_to(out);
            }),
            MapTable::ScalarIndirect(m) => m.remove(&key).map(|s| unsafe {
                OwnedSlot::from_initialized(&desc, s).move_out_to(out);
            }),
            MapTable::StringZero(m) => {
                m.remove(unsafe { avocet_str_bytes(key as *const u8) })
                    .map(|s| unsafe {
                        OwnedSlot::from_initialized(&desc, s).move_out_to(out);
                    })
            }
            MapTable::StringInline8(m) => m
                .remove(unsafe { avocet_str_bytes(key as *const u8) })
                .map(|s| unsafe {
                    OwnedSlot::from_initialized(&desc, s).move_out_to(out);
                }),
            MapTable::StringInline16(m) => m
                .remove(unsafe { avocet_str_bytes(key as *const u8) })
                .map(|s| unsafe {
                    OwnedSlot::from_initialized(&desc, s).move_out_to(out);
                }),
            MapTable::StringIndirect(m) => m
                .remove(unsafe { avocet_str_bytes(key as *const u8) })
                .map(|s| unsafe {
                    OwnedSlot::from_initialized(&desc, s).move_out_to(out);
                }),
        };
    if removed.is_some() {
        map_counters::record(|s| s.remove_hits += 1);
    } else {
        map_counters::record(|s| s.remove_misses += 1);
    }
    unsafe { found.write(u8::from(removed.is_some())) };
    MAP_OK
}

/// Tests key presence without cloning or borrowing a value beyond the call.
///
/// # Safety
/// `map` must point to a live `NativeMap`, and for string keys `key` must be a live borrowed
/// Avocet string pointer for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_contains_v1(map: *const u8, key: u64) -> i64 {
    map_counters::record(|s| s.contains_calls += 1);
    // SAFETY: The caller supplies a live map and a live borrowed string for a string table.
    let map = unsafe { &*map.cast::<NativeMap>() };
    let present = match &map.table {
        MapTable::ScalarZero(m) => lookup_entry(m, &key).is_some(),
        MapTable::ScalarInline8(m) => lookup_entry(m, &key).is_some(),
        MapTable::ScalarInline16(m) => lookup_entry(m, &key).is_some(),
        MapTable::ScalarIndirect(m) => lookup_entry(m, &key).is_some(),
        MapTable::StringZero(m) => {
            lookup_entry(m, unsafe { avocet_str_bytes(key as *const u8) }).is_some()
        }
        MapTable::StringInline8(m) => {
            lookup_entry(m, unsafe { avocet_str_bytes(key as *const u8) }).is_some()
        }
        MapTable::StringInline16(m) => {
            lookup_entry(m, unsafe { avocet_str_bytes(key as *const u8) }).is_some()
        }
        MapTable::StringIndirect(m) => {
            lookup_entry(m, unsafe { avocet_str_bytes(key as *const u8) }).is_some()
        }
    };
    i64::from(present)
}

/// Copies the map keys into a new list using the requested inline key stride. The returned list
/// owns each copied string key when `key_kind` is `String`; scalar keys are copied as bytes.
/// Map iteration order is intentionally unspecified.
///
/// # Safety
/// `map` must point to a live `NativeMap`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_keys_v1(map: *const u8, key_stride: usize) -> *mut u8 {
    let map = unsafe { &*map.cast::<NativeMap>() };
    assert!(matches!(key_stride, 1 | 8), "invalid Map key stride");
    assert!(
        map.key_kind != MapKeyKind::String || key_stride == 8,
        "string Map keys require word-sized list elements"
    );
    let keys = avocet_list_new_layout(map.table.len(), key_stride);
    let push_scalar = |word: &u64| unsafe {
        avocet_list_push_bytes(keys, (word as *const u64).cast(), key_stride);
    };
    let push_string = |bytes: &[u8]| {
        debug_assert_eq!(map.key_kind, MapKeyKind::String);
        let string = unsafe { avocet_str_new(bytes.as_ptr(), bytes.len()) };
        unsafe { avocet_list_push_bytes(keys, (&string as *const *mut u8).cast(), 8) };
    };
    match &map.table {
        MapTable::ScalarZero(m) => m.keys().for_each(push_scalar),
        MapTable::ScalarInline8(m) => m.keys().for_each(push_scalar),
        MapTable::ScalarInline16(m) => m.keys().for_each(push_scalar),
        MapTable::ScalarIndirect(m) => m.keys().for_each(push_scalar),
        MapTable::StringZero(m) => m.keys().for_each(|k| push_string(k.bytes())),
        MapTable::StringInline8(m) => m.keys().for_each(|k| push_string(k.bytes())),
        MapTable::StringInline16(m) => m.keys().for_each(|k| push_string(k.bytes())),
        MapTable::StringIndirect(m) => m.keys().for_each(|k| push_string(k.bytes())),
    }
    keys
}

/// Returns the number of entries in a live `NativeMap`.
///
/// # Safety
/// `map` must point to a live `NativeMap`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_len(map: *const u8) -> i64 {
    unsafe { &*map.cast::<NativeMap>() }.table.len() as i64
}

unsafe extern "C" fn drop_native_map(payload: *mut u8) {
    unsafe { std::ptr::drop_in_place(payload.cast::<NativeMap>()) };
}

/// Releases a map reference using the v1 symbol family. Maps whose values carry a `drop_at`
/// callback go through the common deferred free-list so chains through maps and closures stay
/// in O(1) stack depth.
///
/// # Safety
/// `map` must be null or an owned `NativeMap` pointer created by `avocet_map_new_v1` or
/// `avocet_map_copy_v1`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_drop_v1(map: *mut u8) {
    if let Some(native) = NonNull::new(map.cast::<NativeMap>()) {
        map_counters::record(|s| s.map_drop_calls += 1);
        let has_value_dtor = unsafe { (*native.as_ptr()).value_descriptor.drop_at.is_some() };
        let freed = if has_value_dtor {
            unsafe {
                crate::deferred::drop_deferred_inline(
                    map,
                    size_of::<NativeMap>(),
                    align_of::<NativeMap>(),
                    Some(drop_native_map),
                )
            }
        } else {
            unsafe { drop_typed(native) }
        };
        if freed {
            map_counters::record(|s| s.map_final_drops += 1);
        }
    }
}

/// Makes an independent table and clones every initialized value through its descriptor.
///
/// # Safety
/// `map` must be null or point to a live `NativeMap`. `out_copy` must be null or a valid,
/// aligned writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_copy_v1(map: *const u8, out_copy: *mut *mut u8) -> i32 {
    if map.is_null()
        || out_copy.is_null()
        || (out_copy as usize) % std::mem::align_of::<*mut u8>() != 0
    {
        return MAP_INVALID;
    }
    let source = unsafe { &*map.cast::<NativeMap>() };
    let desc = source.value_descriptor;
    // Build inside a `NativeMap` owner from the start so any partial copy failure drops all
    // already-cloned entries through `NativeMap::drop`.
    let table = match source.table.try_copy_trivial(&desc) {
        Ok(table) => table,
        Err(status) => return status,
    };
    let copied_trivially = table.is_some();
    let mut copy = NativeMap {
        table: table.unwrap_or_else(|| MapTable::empty_for(source.key_kind, desc)),
        key_kind: source.key_kind,
        value_descriptor: desc,
    };
    if !copied_trivially {
        let status = match (&source.table, &mut copy.table) {
            (MapTable::ScalarZero(s), MapTable::ScalarZero(d)) => copy_scalar_table(s, d, &desc),
            (MapTable::ScalarInline8(s), MapTable::ScalarInline8(d)) => {
                copy_scalar_table(s, d, &desc)
            }
            (MapTable::ScalarInline16(s), MapTable::ScalarInline16(d)) => {
                copy_scalar_table(s, d, &desc)
            }
            (MapTable::ScalarIndirect(s), MapTable::ScalarIndirect(d)) => {
                copy_scalar_table(s, d, &desc)
            }
            (MapTable::StringZero(s), MapTable::StringZero(d)) => copy_string_table(s, d, &desc),
            (MapTable::StringInline8(s), MapTable::StringInline8(d)) => {
                copy_string_table(s, d, &desc)
            }
            (MapTable::StringInline16(s), MapTable::StringInline16(d)) => {
                copy_string_table(s, d, &desc)
            }
            (MapTable::StringIndirect(s), MapTable::StringIndirect(d)) => {
                copy_string_table(s, d, &desc)
            }
            _ => unreachable!("copy table matches source policy"),
        };
        if status != MAP_OK {
            return status;
        }
    }
    let Ok(copy) = try_alloc_typed(copy) else {
        return MAP_ALLOC;
    };
    map_counters::record(|s| s.map_copies += 1);
    // SAFETY: Preflight validated out_copy, and copy has a fully initialized payload.
    unsafe { out_copy.write(copy.as_ptr().cast()) };
    MAP_OK
}

/// Consumes one map reference. A failed copy also consumes the input, as required by the owned
/// COW ABI; `out_map` remains untouched on failure.
///
/// # Safety
/// `owned_map` must be null or an owned `NativeMap` pointer. `out_map` must be null or a valid,
/// aligned writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_cow_owned_v1(owned_map: *mut u8, out_map: *mut *mut u8) -> i32 {
    if owned_map.is_null()
        || out_map.is_null()
        || (out_map as usize) % std::mem::align_of::<*mut u8>() != 0
    {
        return MAP_INVALID;
    }
    let header = unsafe { &*crate::alloc::header_ptr_const(owned_map) };
    if header.is_unique() {
        map_counters::record(|s| s.cow_unique_hits += 1);
        unsafe { out_map.write(owned_map) };
        return MAP_OK;
    }
    let mut copy = std::ptr::null_mut();
    let status = unsafe { avocet_map_copy_v1(owned_map, &mut copy) };
    unsafe { avocet_map_drop_v1(owned_map) };
    if status == MAP_OK {
        map_counters::record(|s| s.cow_shared_copies += 1);
        unsafe { out_map.write(copy) };
    } else {
        map_counters::record(|s| s.cow_failed_copies += 1);
    }
    status
}

/// One captured value of a closure: how it is stored, and where in the environment.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClosureCaptureV1 {
    pub descriptor: *const ValueDescriptorV1,
    pub offset: usize,
    /// [`CAPTURE_PINNED`] or 0.
    pub flags: usize,
}

/// The capture is a string or a list whose buffer stays pinned while a synchronous C callback
/// runs the closure (RFC-0004 rule 1). Such a value owns no closure or other container, so
/// releasing it cannot recurse.
pub const CAPTURE_PINNED: usize = 1;

/// The environment of the closures of one function: `count` captures in `size` bytes, aligned
/// to at most 8. `count` [`ClosureCaptureV1`]s follow the header. Generated code emits one
/// constant per capture list, which outlives every closure that uses it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ClosureEnvV1 {
    pub abi_version: u32,
    pub count: u32,
    pub size: usize,
    pub captures: [ClosureCaptureV1; 0],
}

/// The header of a closure object; the captured values follow it.
#[repr(C)]
struct Closure {
    entry: usize,
    /// Null when nothing is captured.
    env: *const ClosureEnvV1,
}

const CLOSURE_HEADER: usize = size_of::<Closure>();

impl Closure {
    /// The environment size and the captures of the live closure `closure`.
    unsafe fn env<'a>(closure: *const u8) -> (usize, &'a [ClosureCaptureV1]) {
        unsafe {
            let env = (*closure.cast::<Closure>()).env;
            if env.is_null() {
                return (0, &[]);
            }
            let captures = (&raw const (*env).captures).cast::<ClosureCaptureV1>();
            (
                (*env).size,
                std::slice::from_raw_parts(captures, (*env).count as usize),
            )
        }
    }
}

#[inline(always)]
unsafe fn drop_captures_slice(closure: *mut u8, captures: &[ClosureCaptureV1]) {
    for capture in captures {
        if let Some(drop_at) = unsafe { &*capture.descriptor }.drop_at {
            unsafe { drop_at(closure.add(CLOSURE_HEADER + capture.offset)) };
        }
    }
}

unsafe extern "C" fn drop_captures(closure: *mut u8) {
    let (_, captures) = unsafe { Closure::env(closure) };
    unsafe { drop_captures_slice(closure, captures) };
}

/// A closure that runs `entry` and owns the captured values at `values`, which are moved into it.
/// `env` describes them; it is null when nothing is captured.
///
/// Aborts when `env` has another ABI version: generated code and the runtime do not match.
///
/// # Safety
/// `env` must be null or a valid environment that outlives the closure, with valid descriptors
/// and captures inside its size, and `values` must hold an initialized value of each capture.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_closure_new_v1(
    entry: usize,
    env: *const ClosureEnvV1,
    values: *const u8,
) -> *mut u8 {
    let size = match unsafe { env.as_ref() } {
        Some(env) => {
            assert_eq!(env.abi_version, 1, "closure environment ABI");
            env.size
        }
        None => 0,
    };
    let closure = avocet_alloc(CLOSURE_HEADER + size, align_of::<Closure>());
    unsafe {
        closure.cast::<Closure>().write(Closure { entry, env });
        if size != 0 {
            std::ptr::copy_nonoverlapping(values, closure.add(CLOSURE_HEADER), size);
        }
    }
    debug_assert!(unsafe { Closure::env(closure) }.1.iter().all(|capture| {
        let descriptor = unsafe { &*capture.descriptor };
        descriptor.is_valid()
            && descriptor.align <= align_of::<Closure>()
            && capture.offset % descriptor.align == 0
            && capture.offset + descriptor.size <= size
    }));
    closure
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_closure_entry(closure: *const u8) -> usize {
    unsafe { &*closure.cast::<Closure>() }.entry
}

/// The captured values of `closure`, at the offsets of its [`ClosureEnvV1`]. The closure keeps
/// owning them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_closure_env_v1(closure: *const u8) -> *const u8 {
    unsafe { closure.add(CLOSURE_HEADER) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_closure_drop(closure: *mut u8) {
    if closure.is_null() {
        return;
    }
    let hdr = unsafe { &*crate::alloc::header_ptr_const(closure) };
    let maybe_pinned = match hdr.drop_ref_outcome() {
        crate::header::DropOutcome::Alive => return,
        crate::header::DropOutcome::FreeUnpinned => false,
        crate::header::DropOutcome::FreeMaybePinned => true,
    };
    let (size, captures) = unsafe { Closure::env(closure) };
    let payload_size = CLOSURE_HEADER + size;
    let align = align_of::<Closure>();
    if maybe_pinned
        && hdr.is_pinned()
        && crate::pin::park_with_dtor(closure, payload_size, align, Some(drop_captures))
    {
        return;
    }
    // Only a capture that may own other objects can make the closure part of a chain.
    let may_chain = captures.iter().any(|capture| {
        capture.flags & CAPTURE_PINNED == 0 && unsafe { &*capture.descriptor }.drop_at.is_some()
    });
    unsafe {
        if may_chain {
            crate::deferred::release_dead_object(closure, payload_size, align, Some(drop_captures));
        } else {
            drop_captures_slice(closure, captures);
            avocet_free(closure, payload_size, align);
        }
    }
}

/// Pins (`enter`) or unpins the strings and lists `closure` captured, for the duration of a
/// synchronous C callback (RFC-0004 rule 1).
///
/// # Safety
/// `closure` must be a live closure from [`avocet_closure_new_v1`].
pub(crate) unsafe fn pin_closure_captures(closure: *const u8, enter: bool) {
    let (_, captures) = unsafe { Closure::env(closure) };
    let pinned = captures.iter().filter(|c| c.flags & CAPTURE_PINNED != 0);
    let buffer = |capture: &ClosureCaptureV1| unsafe {
        closure
            .add(CLOSURE_HEADER + capture.offset)
            .cast::<*mut u8>()
            .read()
    };
    if enter {
        for capture in pinned {
            unsafe { crate::pin::avocet_pin_enter(buffer(capture)) };
        }
    } else {
        for capture in pinned.rev() {
            unsafe { crate::pin::avocet_pin_exit(buffer(capture)) };
        }
    }
}

#[cfg(test)]
mod closure_env_tests {
    use super::*;
    use crate::alloc::avocet_dup;
    use std::cell::RefCell;

    #[repr(C)]
    struct Env<const N: usize> {
        header: ClosureEnvV1,
        captures: [ClosureCaptureV1; N],
    }

    fn env<const N: usize>(size: usize, captures: [ClosureCaptureV1; N]) -> Env<N> {
        let header = ClosureEnvV1 {
            abi_version: 1,
            count: N as u32,
            size,
            captures: [],
        };
        Env { header, captures }
    }

    thread_local! {
        static DROPPED: RefCell<Vec<[u64; 2]>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "C" fn record_drop(slot: *mut u8) {
        let value = unsafe { slot.cast::<[u64; 2]>().read() };
        DROPPED.with_borrow_mut(|dropped| dropped.push(value));
    }

    #[test]
    fn captures_keep_their_layout_and_drop_once_with_the_last_reference() {
        let byte = ValueDescriptorV1::trivial(1, 1);
        let wide = ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(record_drop),
            ..ValueDescriptorV1::trivial(16, 8)
        };
        let capture = |descriptor: &ValueDescriptorV1, offset| ClosureCaptureV1 {
            descriptor,
            offset,
            flags: 0,
        };
        let env = env(
            32,
            [capture(&byte, 0), capture(&wide, 8), capture(&byte, 24)],
        );
        let values = [7u64, 0x1111, 0x2222, 9];
        DROPPED.with_borrow_mut(Vec::clear);
        unsafe {
            let closure =
                avocet_closure_new_v1(0x1234, (&raw const env).cast(), values.as_ptr().cast());
            assert_eq!(avocet_closure_entry(closure), 0x1234);
            let stored = avocet_closure_env_v1(closure);
            assert_eq!(stored.cast::<[u64; 4]>().read(), values);
            avocet_dup(closure);
            avocet_closure_drop(closure);
            DROPPED.with_borrow(|dropped| assert!(dropped.is_empty()));
            avocet_closure_drop(closure);
            DROPPED.with_borrow(|dropped| assert_eq!(*dropped, [[0x1111, 0x2222]]));
            // No environment, and a null closure.
            avocet_closure_drop(avocet_closure_new_v1(1, std::ptr::null(), std::ptr::null()));
            avocet_closure_drop(std::ptr::null_mut());
        }
    }

    #[test]
    fn only_flagged_captures_are_pinned() {
        let text = value_descriptor_for_kind(ValueKind::String, 8, 8);
        let captures = [0, CAPTURE_PINNED].map(|flags| ClosureCaptureV1 {
            descriptor: &text,
            offset: 8 * usize::from(flags != 0),
            flags,
        });
        let env = env(16, captures);
        unsafe {
            let values = [b"plain", b"fixed"].map(|s| avocet_str_new(s.as_ptr(), s.len()));
            let closure = avocet_closure_new_v1(1, (&raw const env).cast(), values.as_ptr().cast());
            let pinned = || values.map(|v| (*crate::alloc::header_ptr_const(v)).is_pinned());
            pin_closure_captures(closure, true);
            assert_eq!(pinned(), [false, true]);
            pin_closure_captures(closure, false);
            assert_eq!(pinned(), [false, false]);
            avocet_closure_drop(closure);
        }
    }
}

#[cfg(test)]
mod closure_deferred_drop_tests {
    use super::*;
    use crate::alloc::{AuditReport, AuditScope, avocet_dup, avocet_promote_atomic};
    use crate::arena::{
        ARENA_OK, avocet_arena_drop, avocet_arena_insert_owned_v1, avocet_arena_new_v1,
    };
    use crate::collections::{
        avocet_list_drop_closures, avocet_list_drop_with_drop_at, avocet_list_new,
        avocet_list_push, avocet_str_new,
    };
    use crate::deferred::{
        avocet_deferred_pending, avocet_drain_deferred, avocet_drop_deferred, deferred_drop_stats,
        reset_deferred_drop_stats,
    };
    use crate::pin::{avocet_pin_enter, avocet_pin_exit};
    use std::cell::Cell;
    use std::ptr;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[repr(C)]
    struct Env<const N: usize> {
        header: ClosureEnvV1,
        captures: [ClosureCaptureV1; N],
    }

    // SAFETY: `Env` holds immutable read-only metadata pointers to static descriptors.
    unsafe impl<const N: usize> Sync for Env<N> {}

    const fn make_env<const N: usize>(size: usize, captures: [ClosureCaptureV1; N]) -> Env<N> {
        Env {
            header: ClosureEnvV1 {
                abi_version: 1,
                count: N as u32,
                size,
                captures: [],
            },
            captures,
        }
    }

    fn assert_clean(report: AuditReport) {
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(report.allocs, report.frees, "{report:?}");
    }

    static CLOSURE_DESC: ValueDescriptorV1 = ValueDescriptorV1 {
        clone_into: Some(clone_pointer),
        drop_at: Some(drop_closure),
        ..ValueDescriptorV1::trivial(8, 8)
    };

    static CLOSURE_CHAIN_ENV: Env<1> = make_env(
        8,
        [ClosureCaptureV1 {
            descriptor: &CLOSURE_DESC,
            offset: 0,
            flags: 0,
        }],
    );

    fn make_chain_closure(entry: usize, inner: *mut u8) -> *mut u8 {
        unsafe {
            avocet_closure_new_v1(
                entry,
                (&raw const CLOSURE_CHAIN_ENV).cast(),
                (&raw const inner).cast(),
            )
        }
    }

    #[test]
    fn deep_closure_chain_drops_within_256kib_stack_without_leaks() {
        const DEPTH: usize = 100_000;
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let audit = AuditScope::enter();
                let mut cur = unsafe { avocet_closure_new_v1(0, ptr::null(), ptr::null()) };
                for i in 1..DEPTH {
                    cur = make_chain_closure(i, cur);
                }
                reset_deferred_drop_stats();
                unsafe { avocet_closure_drop(cur) };
                let stats = deferred_drop_stats();
                // The base closure has no captures and is freed directly.
                assert_eq!(stats.reclaimed_total, (DEPTH - 1) as u64);
                assert_eq!(stats.max_queue_len, 1);
                assert_eq!(avocet_deferred_pending(), 0);
                assert_clean(audit.finish());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    unsafe extern "C" fn drop_closure_list_at(slot: *mut u8) {
        unsafe { avocet_list_drop_closures(slot.cast::<*mut u8>().read()) };
    }

    unsafe extern "C" fn drop_nested_closure_list_at(slot: *mut u8) {
        unsafe {
            avocet_list_drop_with_drop_at(slot.cast::<*mut u8>().read(), drop_closure_list_at);
        }
    }

    unsafe extern "C" fn drop_pool_at(slot: *mut u8) {
        unsafe { avocet_arena_drop(slot.cast::<*mut u8>().read()) };
    }

    unsafe extern "C" fn scan_box_closure(payload: *mut u8) {
        unsafe { avocet_closure_drop(payload.cast::<*mut u8>().read()) };
    }

    unsafe extern "C" fn drop_box_closure_at(slot: *mut u8) {
        unsafe {
            avocet_drop_deferred(slot.cast::<*mut u8>().read(), 8, 8, Some(scan_box_closure));
        }
    }

    #[test]
    fn mixed_closure_list_map_pool_box_chain_drops_within_256kib_stack() {
        const DEPTH: usize = 100_000;
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let list_desc = ValueDescriptorV1 {
                    clone_into: Some(clone_pointer),
                    drop_at: Some(drop_closure_list_at),
                    ..ValueDescriptorV1::trivial(8, 8)
                };
                let nested_list_desc = ValueDescriptorV1 {
                    clone_into: Some(clone_pointer),
                    drop_at: Some(drop_nested_closure_list_at),
                    ..ValueDescriptorV1::trivial(8, 8)
                };
                let map_desc = ValueDescriptorV1 {
                    clone_into: Some(clone_pointer),
                    drop_at: Some(drop_map),
                    ..ValueDescriptorV1::trivial(8, 8)
                };
                let pool_desc = ValueDescriptorV1 {
                    clone_into: Some(clone_pointer),
                    drop_at: Some(drop_pool_at),
                    ..ValueDescriptorV1::trivial(8, 8)
                };
                let box_desc = ValueDescriptorV1 {
                    clone_into: Some(clone_pointer),
                    drop_at: Some(drop_box_closure_at),
                    ..ValueDescriptorV1::trivial(8, 8)
                };
                let env_for = |descriptor: &ValueDescriptorV1| {
                    make_env(
                        8,
                        [ClosureCaptureV1 {
                            descriptor,
                            offset: 0,
                            flags: 0,
                        }],
                    )
                };
                let list_env = env_for(&list_desc);
                let nested_list_env = env_for(&nested_list_desc);
                let map_env = env_for(&map_desc);
                let pool_env = env_for(&pool_desc);
                let box_env = env_for(&box_desc);

                let audit = AuditScope::enter();
                let mut cur = unsafe { avocet_closure_new_v1(0, ptr::null(), ptr::null()) };
                for i in 1..DEPTH {
                    cur = match i % 6 {
                        0 => make_chain_closure(i, cur),
                        1 => unsafe {
                            let list = avocet_list_new(1);
                            avocet_list_push(list, cur as i64);
                            avocet_closure_new_v1(
                                i,
                                (&raw const list_env).cast(),
                                (&raw const list).cast(),
                            )
                        },
                        2 => unsafe {
                            let inner = avocet_list_new(1);
                            avocet_list_push(inner, cur as i64);
                            let outer = avocet_list_new(1);
                            avocet_list_push(outer, inner as i64);
                            avocet_closure_new_v1(
                                i,
                                (&raw const nested_list_env).cast(),
                                (&raw const outer).cast(),
                            )
                        },
                        3 => unsafe {
                            let mut map = ptr::null_mut();
                            assert_eq!(
                                avocet_map_new_v1(
                                    MapKeyKind::String as u32,
                                    &CLOSURE_DESC,
                                    &mut map,
                                ),
                                MAP_OK
                            );
                            let key = avocet_str_new(b"k".as_ptr(), 1);
                            let mut val = cur;
                            assert_eq!(
                                avocet_map_insert_owned_v1(map, key as u64, (&raw mut val).cast(),),
                                MAP_OK
                            );
                            avocet_closure_new_v1(
                                i,
                                (&raw const map_env).cast(),
                                (&raw const map).cast(),
                            )
                        },
                        4 => unsafe {
                            let mut pool = ptr::null_mut();
                            assert_eq!(avocet_arena_new_v1(1, &CLOSURE_DESC, &mut pool), ARENA_OK);
                            let mut val = cur;
                            let mut id = [0u64; 2];
                            assert_eq!(
                                avocet_arena_insert_owned_v1(pool, (&raw mut val).cast(), &mut id),
                                ARENA_OK
                            );
                            avocet_closure_new_v1(
                                i,
                                (&raw const pool_env).cast(),
                                (&raw const pool).cast(),
                            )
                        },
                        _ => unsafe {
                            let boxed = avocet_alloc(8, 8);
                            boxed.cast::<*mut u8>().write(cur);
                            avocet_closure_new_v1(
                                i,
                                (&raw const box_env).cast(),
                                (&raw const boxed).cast(),
                            )
                        },
                    };
                }

                unsafe { avocet_closure_drop(cur) };
                assert_eq!(avocet_deferred_pending(), 0);
                assert_clean(audit.finish());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    unsafe extern "C" fn drop_recursive_list_at(slot: *mut u8) {
        unsafe {
            avocet_list_drop_with_drop_at(slot.cast::<*mut u8>().read(), drop_recursive_list_at);
        }
    }

    #[test]
    fn direct_deep_map_and_drop_at_list_chains_drop_within_256kib_stack() {
        const DEPTH: usize = 100_000;
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let map_desc = ValueDescriptorV1 {
                    clone_into: Some(clone_pointer),
                    drop_at: Some(drop_map),
                    ..ValueDescriptorV1::trivial(8, 8)
                };
                let audit = AuditScope::enter();
                let mut cur_map = ptr::null_mut();
                assert_eq!(
                    unsafe {
                        avocet_map_new_v1(MapKeyKind::Scalar as u32, &map_desc, &mut cur_map)
                    },
                    MAP_OK
                );
                for i in 1..DEPTH {
                    let mut outer = ptr::null_mut();
                    assert_eq!(
                        unsafe {
                            avocet_map_new_v1(MapKeyKind::Scalar as u32, &map_desc, &mut outer)
                        },
                        MAP_OK
                    );
                    let mut val = cur_map;
                    assert_eq!(
                        unsafe {
                            avocet_map_insert_owned_v1(outer, i as u64, (&raw mut val).cast())
                        },
                        MAP_OK
                    );
                    cur_map = outer;
                }
                unsafe { avocet_map_drop_v1(cur_map) };
                assert_eq!(avocet_deferred_pending(), 0);

                let mut cur_list = avocet_list_new(0);
                for _ in 1..DEPTH {
                    let outer = avocet_list_new(1);
                    unsafe { avocet_list_push(outer, cur_list as i64) };
                    cur_list = outer;
                }
                unsafe { avocet_list_drop_with_drop_at(cur_list, drop_recursive_list_at) };
                assert_eq!(avocet_deferred_pending(), 0);
                assert_clean(audit.finish());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn pinned_closure_and_pinned_capture_wait_for_final_unpin() {
        let audit = AuditScope::enter();
        unsafe {
            // 1. Pinned captureless closure (`env == null`).
            let bare = avocet_closure_new_v1(11, ptr::null(), ptr::null());
            avocet_pin_enter(bare);
            avocet_closure_drop(bare);
            assert_eq!(avocet_closure_entry(bare), 11);
            assert!(avocet_pin_exit(bare));

            // 2. Nested pins on a closure keep both closure and captures alive until final unpin.
            let text_desc = value_descriptor_for_kind(ValueKind::String, 8, 8);
            let text_env = make_env(
                8,
                [ClosureCaptureV1 {
                    descriptor: &text_desc,
                    offset: 0,
                    flags: 0,
                }],
            );
            let s = avocet_str_new(b"pinned-capture".as_ptr(), 14);
            let clos =
                avocet_closure_new_v1(22, (&raw const text_env).cast(), (&raw const s).cast());
            avocet_pin_enter(clos);
            avocet_pin_enter(clos);
            avocet_closure_drop(clos);
            assert!(!avocet_pin_exit(clos));
            assert_eq!(avocet_closure_entry(clos), 22);
            assert_eq!(avocet_str_bytes(s), b"pinned-capture");
            assert!(avocet_pin_exit(clos));

            // 3. Unpinned outer closure capturing a pinned inner closure parks only the inner one.
            let inner = avocet_closure_new_v1(33, ptr::null(), ptr::null());
            let outer = make_chain_closure(44, inner);
            avocet_pin_enter(inner);
            avocet_closure_drop(outer);
            assert_eq!(avocet_closure_entry(inner), 33);
            assert!(avocet_pin_exit(inner));
        }
        assert_eq!(avocet_deferred_pending(), 0);
        assert_clean(audit.finish());

        // 4. Pinned middle closure inside a 100,000-step chain releases the rest on unpin within 256 KiB.
        const DEPTH: usize = 100_000;
        const MID: usize = 50_000;
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let audit = AuditScope::enter();
                let mut cur = unsafe { avocet_closure_new_v1(0, ptr::null(), ptr::null()) };
                let mut mid = ptr::null_mut();
                for i in 1..DEPTH {
                    cur = make_chain_closure(i, cur);
                    if i == MID {
                        mid = cur;
                    }
                }
                unsafe {
                    avocet_pin_enter(mid);
                    avocet_closure_drop(cur);
                    assert_eq!(avocet_deferred_pending(), 0);
                    assert_eq!(avocet_closure_entry(mid), MID);
                    assert!(avocet_pin_exit(mid));
                }
                assert_eq!(avocet_deferred_pending(), 0);
                assert_clean(audit.finish());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    thread_local! {
        static REENTRANT_PARKED: Cell<*mut u8> = const { Cell::new(ptr::null_mut()) };
        static REENTRANT_DRAIN_CALLS: Cell<usize> = const { Cell::new(0) };
        static REENTRANT_HOOK_DROPS: Cell<usize> = const { Cell::new(0) };
    }

    unsafe extern "C" fn reentrant_drop_hook(slot: *mut u8) {
        let inner = unsafe { slot.cast::<*mut u8>().read() };
        // Nested drain must immediately return 0 so stack remains O(1).
        assert_eq!(avocet_drain_deferred(usize::MAX), 0);
        REENTRANT_DRAIN_CALLS.with(|c| c.set(c.get() + 1));

        // Create and drop a temporary closure mid-drain.
        let temp_leaf = unsafe { avocet_closure_new_v1(999, ptr::null(), ptr::null()) };
        let temp = make_chain_closure(1000, temp_leaf);
        unsafe { avocet_closure_drop(temp) };

        // Unpin a parked closure mid-drain on the first hook invocation.
        let parked = REENTRANT_PARKED.with(|p| p.replace(ptr::null_mut()));
        if !parked.is_null() {
            unsafe { assert!(avocet_pin_exit(parked)) };
        }

        REENTRANT_HOOK_DROPS.with(|c| c.set(c.get() + 1));
        unsafe { avocet_closure_drop(inner) };
    }

    #[test]
    fn reentrant_drop_during_closure_drain_releases_every_object_once() {
        let audit = AuditScope::enter();
        REENTRANT_DRAIN_CALLS.with(|c| c.set(0));
        REENTRANT_HOOK_DROPS.with(|c| c.set(0));
        let hook_desc = ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(reentrant_drop_hook),
            ..ValueDescriptorV1::trivial(8, 8)
        };
        let hook_env = make_env(
            8,
            [ClosureCaptureV1 {
                descriptor: &hook_desc,
                offset: 0,
                flags: 0,
            }],
        );
        unsafe {
            let parked_child = avocet_closure_new_v1(70, ptr::null(), ptr::null());
            let parked = make_chain_closure(71, parked_child);
            avocet_pin_enter(parked);
            avocet_closure_drop(parked);
            REENTRANT_PARKED.with(|p| p.set(parked));

            let mut cur = avocet_closure_new_v1(0, ptr::null(), ptr::null());
            for i in 1..=16usize {
                cur =
                    avocet_closure_new_v1(i, (&raw const hook_env).cast(), (&raw const cur).cast());
            }
            avocet_closure_drop(cur);
        }
        assert_eq!(REENTRANT_DRAIN_CALLS.with(Cell::get), 16);
        assert_eq!(REENTRANT_HOOK_DROPS.with(Cell::get), 16);
        assert!(REENTRANT_PARKED.with(Cell::get).is_null());
        assert_eq!(avocet_deferred_pending(), 0);
        assert_clean(audit.finish());
    }

    #[test]
    fn shared_middle_closure_and_diamond_dag_avoid_double_free_and_leaks() {
        // 1. Shared middle closure in a 100,000-step chain.
        const DEPTH: usize = 100_000;
        const MID: usize = 50_000;
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let audit = AuditScope::enter();
                let mut cur = unsafe { avocet_closure_new_v1(0, ptr::null(), ptr::null()) };
                let mut mid = ptr::null_mut();
                for i in 1..DEPTH {
                    cur = make_chain_closure(i, cur);
                    if i == MID {
                        mid = cur;
                    }
                }
                unsafe {
                    avocet_dup(mid);
                    avocet_closure_drop(cur);
                    assert_eq!(avocet_deferred_pending(), 0);
                    assert_eq!(avocet_closure_entry(mid), MID);
                    assert_eq!(
                        (*crate::alloc::header_ptr_const(mid)).ref_count(),
                        0,
                        "mid is now uniquely owned"
                    );
                    avocet_closure_drop(mid);
                }
                assert_eq!(avocet_deferred_pending(), 0);
                assert_clean(audit.finish());
            })
            .unwrap()
            .join()
            .unwrap();

        // 2. Diamond DAG where two branches share one closure.
        static LEAF_DROPS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn count_leaf_drop(_slot: *mut u8) {
            LEAF_DROPS.fetch_add(1, Ordering::SeqCst);
        }
        LEAF_DROPS.store(0, Ordering::SeqCst);
        let audit = AuditScope::enter();
        let leaf_desc = ValueDescriptorV1 {
            drop_at: Some(count_leaf_drop),
            ..ValueDescriptorV1::trivial(8, 8)
        };
        let leaf_env = make_env(
            8,
            [ClosureCaptureV1 {
                descriptor: &leaf_desc,
                offset: 0,
                flags: 0,
            }],
        );
        let pair_env = make_env(
            16,
            [
                ClosureCaptureV1 {
                    descriptor: &CLOSURE_DESC,
                    offset: 0,
                    flags: 0,
                },
                ClosureCaptureV1 {
                    descriptor: &CLOSURE_DESC,
                    offset: 8,
                    flags: 0,
                },
            ],
        );
        unsafe {
            let tag = 42u64;
            let shared =
                avocet_closure_new_v1(1, (&raw const leaf_env).cast(), (&raw const tag).cast());
            avocet_dup(shared);
            let left = make_chain_closure(2, shared);
            let right = make_chain_closure(3, shared);
            let pair = [left, right];
            let root = avocet_closure_new_v1(4, (&raw const pair_env).cast(), pair.as_ptr().cast());
            avocet_closure_drop(root);
        }
        assert_eq!(LEAF_DROPS.load(Ordering::SeqCst), 1);
        assert_eq!(avocet_deferred_pending(), 0);
        assert_clean(audit.finish());
    }

    static CROSS_THREAD_DROPS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn count_cross_thread_drop(slot: *mut u8) {
        CROSS_THREAD_DROPS.fetch_add(1, Ordering::SeqCst);
        unsafe { avocet_closure_drop(slot.cast::<*mut u8>().read()) };
    }

    static CROSS_THREAD_DESC: ValueDescriptorV1 = ValueDescriptorV1 {
        clone_into: Some(clone_pointer),
        drop_at: Some(count_cross_thread_drop),
        ..ValueDescriptorV1::trivial(8, 8)
    };

    static CROSS_THREAD_ENV: Env<1> = make_env(
        8,
        [ClosureCaptureV1 {
            descriptor: &CROSS_THREAD_DESC,
            offset: 0,
            flags: 0,
        }],
    );

    #[test]
    fn cross_thread_release_of_promoted_and_pinned_closure_chains() {
        const DEPTH: usize = 50_000;
        const MID: usize = 25_000;

        // 1. Promoted chain shared at `mid` and dropped concurrently by two worker threads.
        CROSS_THREAD_DROPS.store(0, Ordering::SeqCst);
        let mut cur = unsafe { avocet_closure_new_v1(0, ptr::null(), ptr::null()) };
        unsafe { avocet_promote_atomic(cur) };
        let mut mid = ptr::null_mut();
        for i in 1..=DEPTH {
            cur = unsafe {
                avocet_closure_new_v1(
                    i,
                    (&raw const CROSS_THREAD_ENV).cast(),
                    (&raw const cur).cast(),
                )
            };
            unsafe { avocet_promote_atomic(cur) };
            if i == MID {
                mid = cur;
            }
        }
        unsafe { avocet_dup(mid) };
        let head_addr = cur as usize;
        let mid_addr = mid as usize;
        let t1 = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || {
                unsafe { avocet_closure_drop(head_addr as *mut u8) };
                assert_eq!(avocet_deferred_pending(), 0);
            })
            .unwrap();
        let t2 = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || {
                unsafe { avocet_closure_drop(mid_addr as *mut u8) };
                assert_eq!(avocet_deferred_pending(), 0);
            })
            .unwrap();
        t1.join().unwrap();
        t2.join().unwrap();
        assert_eq!(CROSS_THREAD_DROPS.load(Ordering::SeqCst), DEPTH);

        // 2. Pinned chain parked on the creating thread and unpinned on another thread (256 KiB).
        CROSS_THREAD_DROPS.store(0, Ordering::SeqCst);
        let mut pinned_head = unsafe { avocet_closure_new_v1(0, ptr::null(), ptr::null()) };
        for i in 1..=DEPTH {
            pinned_head = unsafe {
                avocet_closure_new_v1(
                    i,
                    (&raw const CROSS_THREAD_ENV).cast(),
                    (&raw const pinned_head).cast(),
                )
            };
        }
        unsafe {
            avocet_pin_enter(pinned_head);
            avocet_closure_drop(pinned_head);
        }
        assert_eq!(CROSS_THREAD_DROPS.load(Ordering::SeqCst), 0);
        let parked_addr = pinned_head as usize;
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || {
                let ptr = parked_addr as *mut u8;
                assert_eq!(unsafe { avocet_closure_entry(ptr) }, DEPTH);
                unsafe { assert!(avocet_pin_exit(ptr)) };
                assert_eq!(avocet_deferred_pending(), 0);
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(CROSS_THREAD_DROPS.load(Ordering::SeqCst), DEPTH);
    }
}

#[cfg(test)]
mod map_descriptor_tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CLONES: AtomicUsize = AtomicUsize::new(0);
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    static CLONES_BEFORE_FAILURE: AtomicUsize = AtomicUsize::new(usize::MAX);
    static DROP_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn narrow_map_values_do_not_overwrite_bytes_outside_their_layout() {
        for (size, align, bytes) in [(1, 1, [0, 0, 0, 0]), (4, 4, 1.5f32.to_ne_bytes())] {
            let descriptor = ValueDescriptorV1::trivial(size, align);
            let mut map = std::ptr::null_mut();
            assert_eq!(
                unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut map) },
                MAP_OK
            );
            let mut input = u32::from_ne_bytes(bytes);
            assert_eq!(
                unsafe { avocet_map_insert_owned_v1(map, 7, (&mut input as *mut u32).cast()) },
                MAP_OK
            );
            let native = unsafe { &mut *map.cast::<NativeMap>() };
            let MapTable::ScalarInline8(entries) = &mut native.table else {
                panic!("narrow value should use Inline8 storage");
            };
            let slot = entries.get_mut(&7).unwrap();
            for byte in &mut slot.0[size..] {
                byte.write(0xA5);
            }
            assert_eq!(
                read_slot_word(slot, &native.value_descriptor),
                u64::from(input)
            );
            for remove in [false, true] {
                let mut out = [0xA5A5A5A5u32; 2];
                let mut found = 0;
                let status = unsafe {
                    if remove {
                        avocet_map_remove_owned_v1(map, 7, out.as_mut_ptr().cast(), &mut found)
                    } else {
                        avocet_map_get_owned_v1(map, 7, out.as_mut_ptr().cast(), &mut found)
                    }
                };
                assert_eq!(status, MAP_OK);
                assert_eq!(found, 1);
                let actual = out[0].to_ne_bytes();
                assert_eq!(&actual[..size], &bytes[..size]);
                assert!(actual[size..].iter().all(|&byte| byte == 0xA5));
                assert_eq!(out[1], 0xA5A5A5A5);
            }
            unsafe { avocet_map_drop_v1(map) };
        }
    }

    #[test]
    fn map_slot_poisoning_and_canary_preserve_surrounding_bytes_across_all_sizes() {
        // Test ZST (0/1), narrow (1/1, 2/2, 4/4), 1-word (8/8), 2-word Inline16 (16/8),
        // and Indirect (32/16): reads/removes must write ONLY `[0..size]` and never touch
        // leading or trailing canary bytes; missing-key lookups must leave `out` poisoned.
        const CANARY_LEAD: u64 = 0xA5A5_A5A5_A5A5_A5A5;
        const CANARY_TRAIL: u64 = 0x5A5A_5A5A_5A5A_5A5A;

        #[repr(C, align(16))]
        struct GuardedBuf([u8; 64]);

        for (size, align) in [(0, 1), (1, 1), (2, 2), (4, 4), (8, 8), (16, 8), (32, 16)] {
            let descriptor = ValueDescriptorV1::trivial(size, align);
            let mut map = std::ptr::null_mut();
            assert_eq!(
                unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut map) },
                MAP_OK
            );

            let mut src_buf = GuardedBuf([0xCC; 64]);
            let payload_off = 16usize; // 16-byte aligned for all alignments <= 16
            src_buf.0[payload_off - 8..payload_off].copy_from_slice(&CANARY_LEAD.to_ne_bytes());
            for i in 0..size {
                src_buf.0[payload_off + i] = (i as u8).wrapping_mul(17).wrapping_add(3);
            }
            src_buf.0[payload_off + size..payload_off + size + 8]
                .copy_from_slice(&CANARY_TRAIL.to_ne_bytes());

            let src_ptr = unsafe { src_buf.0.as_mut_ptr().add(payload_off).cast() };
            assert_eq!(
                unsafe { avocet_map_insert_owned_v1(map, 42, src_ptr) },
                MAP_OK
            );
            assert_eq!(
                &src_buf.0[payload_off - 8..payload_off],
                &CANARY_LEAD.to_ne_bytes()
            );
            assert_eq!(
                &src_buf.0[payload_off + size..payload_off + size + 8],
                &CANARY_TRAIL.to_ne_bytes()
            );

            // Missing-key lookup must leave the entire poisoned buffer and canaries untouched.
            let mut miss_buf = GuardedBuf([0xA5; 64]);
            miss_buf.0[payload_off - 8..payload_off].copy_from_slice(&CANARY_LEAD.to_ne_bytes());
            miss_buf.0[payload_off + size..payload_off + size + 8]
                .copy_from_slice(&CANARY_TRAIL.to_ne_bytes());
            let mut found = 99u8;
            let miss_ptr = unsafe { miss_buf.0.as_mut_ptr().add(payload_off).cast() };
            assert_eq!(
                unsafe { avocet_map_get_owned_v1(map, 999, miss_ptr, &mut found) },
                MAP_OK
            );
            assert_eq!(found, 0);
            assert_eq!(
                &miss_buf.0[payload_off - 8..payload_off],
                &CANARY_LEAD.to_ne_bytes()
            );
            assert!(
                miss_buf.0[payload_off..payload_off + size]
                    .iter()
                    .all(|&b| b == 0xA5)
            );
            assert_eq!(
                &miss_buf.0[payload_off + size..payload_off + size + 8],
                &CANARY_TRAIL.to_ne_bytes()
            );

            // Present `get` and `remove` must write exactly `[0..size]` and preserve both canaries.
            for remove in [false, true] {
                let mut out_buf = GuardedBuf([0xA5; 64]);
                out_buf.0[payload_off - 8..payload_off].copy_from_slice(&CANARY_LEAD.to_ne_bytes());
                out_buf.0[payload_off + size..payload_off + size + 8]
                    .copy_from_slice(&CANARY_TRAIL.to_ne_bytes());
                let out_ptr = unsafe { out_buf.0.as_mut_ptr().add(payload_off).cast() };
                let mut found = 0u8;
                let status = unsafe {
                    if remove {
                        avocet_map_remove_owned_v1(map, 42, out_ptr, &mut found)
                    } else {
                        avocet_map_get_owned_v1(map, 42, out_ptr, &mut found)
                    }
                };
                assert_eq!(status, MAP_OK);
                assert_eq!(found, 1);
                assert_eq!(
                    &out_buf.0[payload_off - 8..payload_off],
                    &CANARY_LEAD.to_ne_bytes(),
                    "leading canary corrupted for size={size} align={align} remove={remove}"
                );
                assert_eq!(
                    &out_buf.0[payload_off..payload_off + size],
                    &src_buf.0[payload_off..payload_off + size],
                    "payload mismatch for size={size} align={align} remove={remove}"
                );
                assert_eq!(
                    &out_buf.0[payload_off + size..payload_off + size + 8],
                    &CANARY_TRAIL.to_ne_bytes(),
                    "trailing canary corrupted for size={size} align={align} remove={remove}"
                );
            }

            unsafe { avocet_map_drop_v1(map) };
        }
    }

    #[test]
    fn borrowed_map_iteration_and_lookup_do_not_clone_values() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        DROPS.store(0, Ordering::SeqCst);
        CLONES_BEFORE_FAILURE.store(0, Ordering::SeqCst);
        let descriptor = ValueDescriptorV1 {
            clone_into: Some(clone_failing_after_one),
            drop_at: Some(drop_word),
            ..ValueDescriptorV1::trivial(8, 8)
        };
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut map) },
            MAP_OK
        );
        let mut input = 37u64;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 11, (&mut input as *mut u64).cast()) },
            MAP_OK
        );

        let mut value = std::ptr::null();
        let mut found = 0;
        assert_eq!(
            unsafe {
                avocet_map_lookup_borrowed_v1(map, 11, std::ptr::null(), 0, &mut value, &mut found)
            },
            MAP_OK
        );
        assert_eq!(found, 1);
        assert_eq!(unsafe { value.cast::<u64>().read() }, 37);
        assert_eq!(DROPS.load(Ordering::SeqCst), 0);

        let mut state = [0u64; 8];
        assert_eq!(
            unsafe { avocet_map_iter_begin_v1(map, state.as_mut_ptr().cast()) },
            MAP_OK
        );
        let mut key_word = 0;
        let mut key_bytes = std::ptr::null();
        let mut key_len = 0;
        let mut iter_value = std::ptr::null();
        found = 0;
        assert_eq!(
            unsafe {
                avocet_map_iter_next_v1(
                    state.as_mut_ptr().cast(),
                    &mut key_word,
                    &mut key_bytes,
                    &mut key_len,
                    &mut iter_value,
                    &mut found,
                )
            },
            MAP_OK
        );
        assert_eq!(found, 1);
        assert_eq!(key_word, 11);
        assert_eq!(iter_value, value);
        found = 1;
        assert_eq!(
            unsafe {
                avocet_map_iter_next_v1(
                    state.as_mut_ptr().cast(),
                    &mut key_word,
                    &mut key_bytes,
                    &mut key_len,
                    &mut iter_value,
                    &mut found,
                )
            },
            MAP_OK
        );
        assert_eq!(found, 0);
        assert_eq!(DROPS.load(Ordering::SeqCst), 0);
        unsafe {
            avocet_map_iter_end_v1(state.as_mut_ptr().cast());
            avocet_map_drop_v1(map);
        }
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);

        let scalar_descriptor = ValueDescriptorV1::trivial(8, 8);
        let mut string_map = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                avocet_map_new_v1(
                    MapKeyKind::String as u32,
                    &scalar_descriptor,
                    &mut string_map,
                )
            },
            MAP_OK
        );
        let key = unsafe { avocet_str_new(b"borrowed-key".as_ptr(), 12) };
        let mut string_value = 91u64;
        assert_eq!(
            unsafe {
                avocet_map_insert_owned_v1(
                    string_map,
                    key as u64,
                    (&mut string_value as *mut u64).cast(),
                )
            },
            MAP_OK
        );
        let borrowed_key = b"borrowed-key";
        assert_eq!(
            unsafe {
                avocet_map_lookup_borrowed_v1(
                    string_map,
                    0,
                    borrowed_key.as_ptr(),
                    borrowed_key.len() as u64,
                    &mut value,
                    &mut found,
                )
            },
            MAP_OK
        );
        assert_eq!(found, 1);
        assert_eq!(unsafe { value.cast::<u64>().read() }, 91);
        unsafe { avocet_map_drop_v1(string_map) };
        assert_eq!(CLONES_BEFORE_FAILURE.load(Ordering::SeqCst), 0);
    }

    unsafe extern "C" fn clone_failing_after_one(dst: *mut u8, src: *const u8) -> i32 {
        let prior = CLONES_BEFORE_FAILURE.fetch_sub(1, Ordering::SeqCst);
        if prior == 0 {
            return MAP_CLONE;
        }
        unsafe { std::ptr::copy_nonoverlapping(src, dst, 8) };
        MAP_OK
    }

    unsafe extern "C" fn drop_word(_slot: *mut u8) {
        DROPS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe extern "C" fn clone_16(dst: *mut u8, src: *const u8) -> i32 {
        CLONES.fetch_add(1, Ordering::SeqCst);
        unsafe { std::ptr::copy_nonoverlapping(src, dst, 16) };
        MAP_OK
    }

    unsafe extern "C" fn drop_16(_slot: *mut u8) {
        DROPS.fetch_add(1, Ordering::SeqCst);
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Pair([u64; 2]);

    #[test]
    fn v1_moves_clones_and_drops_a_two_word_value() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        crate::alloc::reset_alloc_stats();
        CLONES.store(0, Ordering::SeqCst);
        DROPS.store(0, Ordering::SeqCst);
        let descriptor = ValueDescriptorV1 {
            clone_into: Some(clone_16),
            drop_at: Some(drop_16),
            ..ValueDescriptorV1::trivial(16, 8)
        };
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut map) },
            MAP_OK
        );
        assert_eq!(crate::alloc::alloc_stats().alloc_count, 1);
        let mut source = Pair([11, 29]);
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 4, (&mut source as *mut Pair).cast()) },
            MAP_OK
        );
        assert_eq!(crate::alloc::alloc_stats().alloc_count, 1);
        assert_eq!(CLONES.load(Ordering::SeqCst), 0);
        assert_eq!(unsafe { avocet_map_contains_v1(map, 4) }, 1);
        assert_eq!(unsafe { avocet_map_contains_v1(map, 5) }, 0);
        assert_eq!(CLONES.load(Ordering::SeqCst), 0);

        let mut out = Pair([0, 0]);
        let mut found = 0;
        assert_eq!(
            unsafe { avocet_map_get_owned_v1(map, 4, (&mut out as *mut Pair).cast(), &mut found) },
            MAP_OK
        );
        assert_eq!(found, 1);
        assert_eq!(out, Pair([11, 29]));
        assert_eq!(crate::alloc::alloc_stats().alloc_count, 1);
        assert_eq!(CLONES.load(Ordering::SeqCst), 1);
        let native = unsafe { &*map.cast::<NativeMap>() };
        assert!(matches!(
            &native.table,
            MapTable::ScalarInline16(entries) if entries.contains_key(&4)
        ));

        let mut copied = std::ptr::null_mut();
        assert_eq!(unsafe { avocet_map_copy_v1(map, &mut copied) }, MAP_OK);
        assert_eq!(crate::alloc::alloc_stats().alloc_count, 2);
        assert_eq!(CLONES.load(Ordering::SeqCst), 2);
        let mut removed = Pair([0, 0]);
        let mut removed_found = 0;
        assert_eq!(
            unsafe {
                avocet_map_remove_owned_v1(
                    map,
                    4,
                    (&mut removed as *mut Pair).cast(),
                    &mut removed_found,
                )
            },
            MAP_OK
        );
        assert_eq!(removed_found, 1);
        assert_eq!(removed, Pair([11, 29]));
        assert_eq!(crate::alloc::alloc_stats().alloc_count, 2);
        assert_eq!(CLONES.load(Ordering::SeqCst), 2);
        unsafe { drop_16((&mut out as *mut Pair).cast()) };
        unsafe { drop_16((&mut removed as *mut Pair).cast()) };
        unsafe { avocet_map_drop_v1(map) };
        unsafe { avocet_map_drop_v1(copied) };
        assert_eq!(CLONES.load(Ordering::SeqCst), 2);
        assert_eq!(DROPS.load(Ordering::SeqCst), 3);
        let stats = crate::alloc::alloc_stats();
        assert_eq!((stats.alloc_count, stats.free_count), (2, 2));
        assert_eq!((stats.live_objects, stats.live_bytes), (0, 0));
    }

    #[repr(align(16))]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Large([u8; 32]);

    #[test]
    fn v1_stores_large_aligned_and_zero_sized_values() {
        let scalar_desc = ValueDescriptorV1::trivial(8, 8);
        let mut scalar_map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &scalar_desc, &mut scalar_map) },
            MAP_OK
        );
        let mut scalar = 44u64;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(scalar_map, 0, (&mut scalar as *mut u64).cast(),) },
            MAP_OK
        );
        let native = unsafe { &*scalar_map.cast::<NativeMap>() };
        assert!(matches!(
            &native.table,
            MapTable::ScalarInline8(entries) if entries.contains_key(&0)
        ));
        unsafe { avocet_map_drop_v1(scalar_map) };

        let large_desc = ValueDescriptorV1::trivial(32, 16);
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &large_desc, &mut map) },
            MAP_OK
        );
        let mut source = Large([0x5a; 32]);
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 1, (&mut source as *mut Large).cast()) },
            MAP_OK
        );
        let mut out = Large([0; 32]);
        let mut found = 0;
        assert_eq!(
            unsafe { avocet_map_get_owned_v1(map, 1, (&mut out as *mut Large).cast(), &mut found) },
            MAP_OK
        );
        assert_eq!(found, 1);
        assert_eq!(out, Large([0x5a; 32]));
        let native = unsafe { &*map.cast::<NativeMap>() };
        assert!(matches!(
            &native.table,
            MapTable::ScalarIndirect(entries) if entries.contains_key(&1)
        ));
        unsafe { avocet_map_drop_v1(map) };

        let unit_desc = ValueDescriptorV1::trivial(0, 1);
        let mut unit_map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &unit_desc, &mut unit_map) },
            MAP_OK
        );
        let mut unit = 0u8;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(unit_map, 8, &mut unit) },
            MAP_OK
        );
        let mut found = 0;
        assert_eq!(
            unsafe { avocet_map_get_owned_v1(unit_map, 8, &mut unit, &mut found) },
            MAP_OK
        );
        assert_eq!(found, 1);
        let native = unsafe { &*unit_map.cast::<NativeMap>() };
        assert!(matches!(
            &native.table,
            MapTable::ScalarZero(entries) if entries.contains_key(&8)
        ));
        found = 9;
        assert_eq!(
            unsafe { avocet_map_get_owned_v1(unit_map, 9, &mut unit, &mut found) },
            MAP_OK
        );
        assert_eq!(found, 0);
        unsafe { avocet_map_drop_v1(unit_map) };
    }

    #[test]
    fn v1_rejects_invalid_descriptor_before_initializing_output() {
        let invalid = ValueDescriptorV1 {
            flags: 1,
            ..ValueDescriptorV1::trivial(8, 8)
        };
        let mut map = std::ptr::dangling_mut::<u8>();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &invalid, &mut map) },
            MAP_INVALID
        );
        assert_eq!(map, std::ptr::dangling_mut::<u8>());
        let unsupported = ValueDescriptorV1 {
            abi_version: 2,
            ..ValueDescriptorV1::trivial(8, 8)
        };
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &unsupported, &mut map) },
            MAP_INVALID
        );
        assert_eq!(map, std::ptr::dangling_mut::<u8>());
    }

    #[test]
    fn v1_replaces_equal_string_keys_from_distinct_allocations() {
        let descriptor = ValueDescriptorV1::trivial(8, 8);
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::String as u32, &descriptor, &mut map) },
            MAP_OK
        );
        let text = b"same-key";
        let first = unsafe { crate::collections::avocet_str_new(text.as_ptr(), text.len()) };
        let second = unsafe { crate::collections::avocet_str_new(text.as_ptr(), text.len()) };
        assert_ne!(first, second);
        let mut first_value = 10u64;
        let mut second_value = 20u64;
        assert_eq!(
            unsafe {
                avocet_map_insert_owned_v1(map, first as u64, (&mut first_value as *mut u64).cast())
            },
            MAP_OK
        );
        assert_eq!(
            unsafe {
                avocet_map_insert_owned_v1(
                    map,
                    second as u64,
                    (&mut second_value as *mut u64).cast(),
                )
            },
            MAP_OK
        );
        assert_eq!(unsafe { avocet_map_len(map) }, 1);
        let lookup = unsafe { crate::collections::avocet_str_new(text.as_ptr(), text.len()) };
        let mut out = 0u64;
        let mut found = 0;
        assert_eq!(
            unsafe {
                avocet_map_get_owned_v1(
                    map,
                    lookup as u64,
                    (&mut out as *mut u64).cast(),
                    &mut found,
                )
            },
            MAP_OK
        );
        assert_eq!((found, out), (1, 20));
        unsafe { crate::collections::avocet_str_drop(lookup) };
        unsafe { avocet_map_drop_v1(map) };
    }

    #[test]
    fn v1_clones_nested_maps_through_the_value_descriptor() {
        let scalar = ValueDescriptorV1::trivial(8, 8);
        let mut inner = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &scalar, &mut inner) },
            MAP_OK
        );
        let mut word = 73u64;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(inner, 1, (&mut word as *mut u64).cast()) },
            MAP_OK
        );

        let nested = value_descriptor_for_kind(ValueKind::Map, 8, 8);
        let mut outer = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &nested, &mut outer) },
            MAP_OK
        );
        let mut inner_word = inner;
        assert_eq!(
            unsafe {
                avocet_map_insert_owned_v1(outer, 2, (&mut inner_word as *mut *mut u8).cast())
            },
            MAP_OK
        );
        let mut copied = std::ptr::null_mut();
        assert_eq!(unsafe { avocet_map_copy_v1(outer, &mut copied) }, MAP_OK);

        let mut out = std::ptr::null_mut();
        let mut found = 0;
        assert_eq!(
            unsafe {
                avocet_map_get_owned_v1(copied, 2, (&mut out as *mut *mut u8).cast(), &mut found)
            },
            MAP_OK
        );
        assert_eq!(found, 1);
        assert_eq!(out, inner);
        assert_eq!(unsafe { avocet_map_len(out) }, 1);
        unsafe {
            avocet_map_drop_v1(out);
            avocet_map_drop_v1(outer);
            avocet_map_drop_v1(copied);
        }
    }

    #[test]
    fn v1_cleans_partial_map_copy_after_clone_failure() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        DROPS.store(0, Ordering::SeqCst);
        let descriptor = ValueDescriptorV1 {
            clone_into: Some(clone_failing_after_one),
            drop_at: Some(drop_word),
            ..ValueDescriptorV1::trivial(8, 8)
        };
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut map) },
            MAP_OK
        );
        let mut first = 1u64;
        let mut second = 2u64;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 1, (&mut first as *mut u64).cast()) },
            MAP_OK
        );
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 2, (&mut second as *mut u64).cast()) },
            MAP_OK
        );

        CLONES_BEFORE_FAILURE.store(1, Ordering::SeqCst);
        let mut copy = std::ptr::dangling_mut::<u8>();
        assert_eq!(unsafe { avocet_map_copy_v1(map, &mut copy) }, MAP_CLONE);
        assert_eq!(copy, std::ptr::dangling_mut::<u8>());
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        unsafe { avocet_map_drop_v1(map) };
        assert_eq!(DROPS.load(Ordering::SeqCst), 3);
        CLONES_BEFORE_FAILURE.store(usize::MAX, Ordering::SeqCst);
    }

    #[test]
    fn v1_rehash_moves_values_without_double_drop() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        DROPS.store(0, Ordering::SeqCst);
        let descriptor = ValueDescriptorV1 {
            drop_at: Some(drop_word),
            ..ValueDescriptorV1::trivial(8, 8)
        };
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut map) },
            MAP_OK
        );
        for key in 0..512u64 {
            let mut value = key;
            assert_eq!(
                unsafe { avocet_map_insert_owned_v1(map, key, (&mut value as *mut u64).cast()) },
                MAP_OK
            );
        }
        assert_eq!(unsafe { avocet_map_len(map) }, 512);
        assert_eq!(DROPS.load(Ordering::SeqCst), 0);
        unsafe { avocet_map_drop_v1(map) };
        assert_eq!(DROPS.load(Ordering::SeqCst), 512);
    }

    #[test]
    fn v1_cow_consumes_the_owned_reference_and_preserves_the_shared_map() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        CLONES.store(0, Ordering::SeqCst);
        DROPS.store(0, Ordering::SeqCst);
        let descriptor = ValueDescriptorV1 {
            clone_into: Some(clone_16),
            drop_at: Some(drop_16),
            ..ValueDescriptorV1::trivial(16, 8)
        };
        let mut original = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut original) },
            MAP_OK
        );
        let mut value = [91u64, 17];
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(original, 7, value.as_mut_ptr().cast()) },
            MAP_OK
        );
        let original_header = unsafe { &*crate::alloc::header_ptr_const(original) };
        assert_eq!(original_header.ref_count(), 0);
        unsafe { avocet_dup(original) };
        assert_eq!(original_header.ref_count(), 1);
        assert_eq!(CLONES.load(Ordering::SeqCst), 0);
        let shared = original;
        let mut unique = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_cow_owned_v1(original, &mut unique) },
            MAP_OK
        );
        assert_ne!(unique, shared);
        assert_eq!(original_header.ref_count(), 0);
        assert_eq!(
            unsafe { &*crate::alloc::header_ptr_const(unique) }.ref_count(),
            0
        );
        assert_eq!(CLONES.load(Ordering::SeqCst), 1);
        assert_eq!(unsafe { avocet_map_len(unique) }, 1);
        assert_eq!(unsafe { avocet_map_len(shared) }, 1);
        unsafe {
            avocet_map_drop_v1(unique);
            avocet_map_drop_v1(shared);
        }
        assert_eq!(CLONES.load(Ordering::SeqCst), 1);
        assert_eq!(DROPS.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn v1_cow_cleans_partial_copy_and_consumes_owned_input_on_clone_failure() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        crate::alloc::reset_alloc_stats();
        DROPS.store(0, Ordering::SeqCst);
        let descriptor = ValueDescriptorV1 {
            clone_into: Some(clone_failing_after_one),
            drop_at: Some(drop_word),
            ..ValueDescriptorV1::trivial(8, 8)
        };
        let mut original = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut original) },
            MAP_OK
        );
        let mut first = 11u64;
        let mut second = 22u64;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(original, 1, (&mut first as *mut u64).cast()) },
            MAP_OK
        );
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(original, 2, (&mut second as *mut u64).cast()) },
            MAP_OK
        );
        let header = unsafe { &*crate::alloc::header_ptr_const(original) };
        unsafe { avocet_dup(original) };
        assert_eq!(header.ref_count(), 1);
        let shared = original;

        CLONES_BEFORE_FAILURE.store(1, Ordering::SeqCst);
        let mut out = std::ptr::dangling_mut::<u8>();
        assert_eq!(
            unsafe { avocet_map_cow_owned_v1(original, &mut out) },
            MAP_CLONE
        );
        assert_eq!(out, std::ptr::dangling_mut::<u8>());
        // Partial copy entry dropped, and owned input reference released so `shared` is unique.
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        assert_eq!(header.ref_count(), 0);
        assert_eq!(unsafe { avocet_map_len(shared) }, 2);

        unsafe { avocet_map_drop_v1(shared) };
        assert_eq!(DROPS.load(Ordering::SeqCst), 3);
        let stats = crate::alloc::alloc_stats();
        assert_eq!((stats.live_objects, stats.live_bytes), (0, 0));
        CLONES_BEFORE_FAILURE.store(usize::MAX, Ordering::SeqCst);
    }

    #[test]
    fn entry_sizes_fit_within_the_40_byte_budget_on_64_bit() {
        assert_eq!(std::mem::size_of::<ZeroSizedSlot>(), 0);
        assert_eq!(std::mem::size_of::<Inline8Slot>(), 8);
        assert_eq!(std::mem::size_of::<Inline16Slot>(), 16);
        assert_eq!(std::mem::size_of::<IndirectSlot>(), 8);

        assert_eq!(std::mem::size_of::<(u64, ZeroSizedSlot)>(), 8);
        assert_eq!(std::mem::size_of::<(u64, Inline8Slot)>(), 16);
        assert_eq!(std::mem::size_of::<(u64, Inline16Slot)>(), 24);
        assert_eq!(std::mem::size_of::<(u64, IndirectSlot)>(), 16);

        assert_eq!(std::mem::size_of::<(MapStringKey, ZeroSizedSlot)>(), 16);
        assert_eq!(std::mem::size_of::<(MapStringKey, Inline8Slot)>(), 24);
        assert_eq!(std::mem::size_of::<(MapStringKey, Inline16Slot)>(), 32);
        assert_eq!(std::mem::size_of::<(MapStringKey, IndirectSlot)>(), 24);

        assert!(std::mem::size_of::<NativeMapIter>() <= AVOCET_MAP_ITER_STATE_BYTES);
    }

    #[test]
    fn unique_map_cow_returns_original_without_cloning_or_allocating() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        crate::alloc::reset_alloc_stats();
        CLONES.store(0, Ordering::SeqCst);
        DROPS.store(0, Ordering::SeqCst);
        let descriptor = ValueDescriptorV1 {
            clone_into: Some(clone_16),
            drop_at: Some(drop_16),
            ..ValueDescriptorV1::trivial(16, 8)
        };
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut map) },
            MAP_OK
        );
        let mut value = [1u64, 2];
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 1, value.as_mut_ptr().cast()) },
            MAP_OK
        );
        let allocs_before = crate::alloc::alloc_stats().alloc_count;
        let mut out = std::ptr::null_mut();
        assert_eq!(unsafe { avocet_map_cow_owned_v1(map, &mut out) }, MAP_OK);
        assert_eq!(out, map);
        assert_eq!(CLONES.load(Ordering::SeqCst), 0);
        assert_eq!(DROPS.load(Ordering::SeqCst), 0);
        assert_eq!(crate::alloc::alloc_stats().alloc_count, allocs_before);
        unsafe { avocet_map_drop_v1(out) };
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        let stats = crate::alloc::alloc_stats();
        assert_eq!((stats.live_objects, stats.live_bytes), (0, 0));
    }

    unsafe extern "C" fn clone_large_failing_after(dst: *mut u8, src: *const u8) -> i32 {
        let prior = CLONES_BEFORE_FAILURE.fetch_sub(1, Ordering::SeqCst);
        if prior == 0 {
            return MAP_CLONE;
        }
        CLONES.fetch_add(1, Ordering::SeqCst);
        unsafe { std::ptr::copy_nonoverlapping(src, dst, 32) };
        MAP_OK
    }

    #[test]
    fn indirect_values_handle_replace_remove_rehash_and_partial_copy_failure() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        CLONES.store(0, Ordering::SeqCst);
        DROPS.store(0, Ordering::SeqCst);
        CLONES_BEFORE_FAILURE.store(usize::MAX, Ordering::SeqCst);
        let descriptor = ValueDescriptorV1 {
            clone_into: Some(clone_large_failing_after),
            drop_at: Some(drop_word),
            ..ValueDescriptorV1::trivial(32, 16)
        };
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut map) },
            MAP_OK
        );
        for key in 0..64u64 {
            let mut val = Large([key as u8; 32]);
            assert_eq!(
                unsafe { avocet_map_insert_owned_v1(map, key, (&mut val as *mut Large).cast()) },
                MAP_OK
            );
        }
        assert_eq!(DROPS.load(Ordering::SeqCst), 0);
        // Replace an existing key: drops old value exactly once.
        let mut replacement = Large([0xEE; 32]);
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 5, (&mut replacement as *mut Large).cast()) },
            MAP_OK
        );
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        // Remove an entry: moves bytes out with zero clones and zero drops.
        let mut removed = Large([0; 32]);
        let mut found = 0;
        assert_eq!(
            unsafe {
                avocet_map_remove_owned_v1(map, 5, (&mut removed as *mut Large).cast(), &mut found)
            },
            MAP_OK
        );
        assert_eq!(found, 1);
        assert_eq!(removed, Large([0xEE; 32]));
        assert_eq!(CLONES.load(Ordering::SeqCst), 0);
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        unsafe { drop_word((&mut removed as *mut Large).cast()) };
        assert_eq!(DROPS.load(Ordering::SeqCst), 2);

        // Partial copy failure after 10 Indirect entries drops those 10 and frees uninit buffer.
        CLONES_BEFORE_FAILURE.store(10, Ordering::SeqCst);
        let mut copy = std::ptr::dangling_mut::<u8>();
        assert_eq!(unsafe { avocet_map_copy_v1(map, &mut copy) }, MAP_CLONE);
        assert_eq!(copy, std::ptr::dangling_mut::<u8>());
        assert_eq!(CLONES.load(Ordering::SeqCst), 10);
        assert_eq!(DROPS.load(Ordering::SeqCst), 12);

        unsafe { avocet_map_drop_v1(map) };
        assert_eq!(DROPS.load(Ordering::SeqCst), 12 + 63);
        CLONES_BEFORE_FAILURE.store(usize::MAX, Ordering::SeqCst);
    }

    unsafe extern "C" fn scan_deferred_holder(payload: *mut u8) {
        let inner_map = unsafe { payload.cast::<*mut u8>().read() };
        unsafe { avocet_map_drop_v1(inner_map) };
    }

    unsafe extern "C" fn drop_deferred_holder(slot: *mut u8) {
        let holder = unsafe { slot.cast::<*mut u8>().read() };
        unsafe { crate::deferred::avocet_drop_deferred(holder, 8, 8, Some(scan_deferred_holder)) };
    }

    #[test]
    fn nested_map_and_deferred_drop_reentrancy_release_every_entry_once() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        crate::alloc::reset_alloc_stats();
        DROPS.store(0, Ordering::SeqCst);

        let leaf_desc = ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_word),
            ..ValueDescriptorV1::trivial(8, 8)
        };
        let holder_desc = ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_deferred_holder),
            ..ValueDescriptorV1::trivial(8, 8)
        };

        let mut outer = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &holder_desc, &mut outer) },
            MAP_OK
        );
        for i in 0..8u64 {
            let mut inner = std::ptr::null_mut();
            assert_eq!(
                unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &leaf_desc, &mut inner) },
                MAP_OK
            );
            for j in 0..4u64 {
                let mut val = (i * 10 + j) as *mut u8;
                assert_eq!(
                    unsafe {
                        avocet_map_insert_owned_v1(inner, j, (&mut val as *mut *mut u8).cast())
                    },
                    MAP_OK
                );
            }
            let holder = crate::alloc::avocet_alloc(8, 8);
            unsafe { holder.cast::<*mut u8>().write(inner) };
            let mut holder_slot = holder;
            assert_eq!(
                unsafe {
                    avocet_map_insert_owned_v1(outer, i, (&mut holder_slot as *mut *mut u8).cast())
                },
                MAP_OK
            );
        }

        unsafe { avocet_map_drop_v1(outer) };
        assert_eq!(DROPS.load(Ordering::SeqCst), 32);
        let stats = crate::alloc::alloc_stats();
        assert_eq!((stats.live_objects, stats.live_bytes), (0, 0));
    }

    #[test]
    fn map_ownership_counters_match_expected_per_operation_counts() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        CLONES.store(0, Ordering::SeqCst);
        DROPS.store(0, Ordering::SeqCst);
        CLONES_BEFORE_FAILURE.store(usize::MAX, Ordering::SeqCst);

        // 1. Managed 16B value (Inline16) with string keys.
        reset_map_ownership_stats();
        crate::alloc::reset_alloc_stats();
        let desc16 = ValueDescriptorV1 {
            clone_into: Some(clone_16),
            drop_at: Some(drop_16),
            ..ValueDescriptorV1::trivial(16, 8)
        };
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::String as u32, &desc16, &mut map) },
            MAP_OK
        );
        let s = map_ownership_stats();
        assert_eq!(
            (s.map_news, s.clone_callbacks, s.drop_callbacks, s.raw_moves),
            (1, 0, 0, 0)
        );

        // Insert 2 entries: 2 raw moves, 0 clones, 0 drops.
        reset_map_ownership_stats();
        for (label, pair) in [
            (b"k1".as_slice(), Pair([1, 2])),
            (b"k2".as_slice(), Pair([3, 4])),
        ] {
            let k = unsafe { avocet_str_new(label.as_ptr(), label.len()) };
            let mut v = pair;
            assert_eq!(
                unsafe { avocet_map_insert_owned_v1(map, k as u64, (&mut v as *mut Pair).cast()) },
                MAP_OK
            );
        }
        let s = map_ownership_stats();
        assert_eq!(
            (
                s.raw_moves,
                s.clone_callbacks,
                s.drop_callbacks,
                s.duplicate_replacements
            ),
            (2, 0, 0, 0)
        );

        // Borrowed lookup + contains (hit & miss): 0 clones, 0 drops, 0 COW, 0 Avocet allocs.
        let k1_probe = unsafe { avocet_str_new(b"k1".as_ptr(), 2) };
        let miss_probe = unsafe { avocet_str_new(b"k9".as_ptr(), 2) };
        reset_map_ownership_stats();
        let alloc_before = crate::alloc::alloc_stats().alloc_count;
        assert_eq!(unsafe { avocet_map_contains_v1(map, k1_probe as u64) }, 1);
        assert_eq!(unsafe { avocet_map_contains_v1(map, miss_probe as u64) }, 0);
        let mut borrowed_ptr = std::ptr::null();
        let mut found = 0u8;
        assert_eq!(
            unsafe {
                avocet_map_lookup_borrowed_v1(
                    map,
                    0,
                    b"k1".as_ptr(),
                    2,
                    &mut borrowed_ptr,
                    &mut found,
                )
            },
            MAP_OK
        );
        assert_eq!(found, 1);
        assert_eq!(
            unsafe {
                avocet_map_lookup_borrowed_v1(
                    map,
                    0,
                    b"k9".as_ptr(),
                    2,
                    &mut borrowed_ptr,
                    &mut found,
                )
            },
            MAP_OK
        );
        assert_eq!(found, 0);
        let s = map_ownership_stats();
        assert_eq!(
            (
                s.contains_calls,
                s.borrowed_lookups,
                s.clone_callbacks,
                s.trivial_clones,
                s.drop_callbacks,
                s.cow_unique_hits,
                s.cow_shared_copies
            ),
            (2, 2, 0, 0, 0, 0, 0)
        );
        assert_eq!(crate::alloc::alloc_stats().alloc_count, alloc_before);

        // Owned get: hit clones exactly once, miss clones zero times.
        reset_map_ownership_stats();
        let mut out = Pair([0, 0]);
        assert_eq!(
            unsafe {
                avocet_map_get_owned_v1(
                    map,
                    k1_probe as u64,
                    (&mut out as *mut Pair).cast(),
                    &mut found,
                )
            },
            MAP_OK
        );
        assert_eq!((found, out), (1, Pair([1, 2])));
        assert_eq!(
            unsafe {
                avocet_map_get_owned_v1(
                    map,
                    miss_probe as u64,
                    (&mut out as *mut Pair).cast(),
                    &mut found,
                )
            },
            MAP_OK
        );
        assert_eq!(found, 0);
        let s = map_ownership_stats();
        assert_eq!(
            (
                s.get_hits,
                s.get_misses,
                s.clone_callbacks,
                s.drop_callbacks,
                s.cow_shared_copies
            ),
            (1, 1, 1, 0, 0)
        );
        unsafe { drop_16((&mut out as *mut Pair).cast()) };

        // Duplicate-key replacement (distinct heap string key): 1 raw move, 1 replacement, 1 drop, 0 clones.
        let k1_dup = unsafe { avocet_str_new(b"k1".as_ptr(), 2) };
        let mut replacement = Pair([10, 20]);
        reset_map_ownership_stats();
        assert_eq!(
            unsafe {
                avocet_map_insert_owned_v1(
                    map,
                    k1_dup as u64,
                    (&mut replacement as *mut Pair).cast(),
                )
            },
            MAP_OK
        );
        let s = map_ownership_stats();
        assert_eq!(
            (
                s.duplicate_replacements,
                s.raw_moves,
                s.clone_callbacks,
                s.drop_callbacks
            ),
            (1, 1, 0, 1)
        );

        // Unique Map COW: fast path, 0 clones, 0 copies, 0 allocs.
        reset_map_ownership_stats();
        let alloc_before = crate::alloc::alloc_stats().alloc_count;
        let mut same = std::ptr::null_mut();
        assert_eq!(unsafe { avocet_map_cow_owned_v1(map, &mut same) }, MAP_OK);
        assert_eq!(same, map);
        let s = map_ownership_stats();
        assert_eq!(
            (
                s.cow_unique_hits,
                s.cow_shared_copies,
                s.map_copies,
                s.clone_callbacks
            ),
            (1, 0, 0, 0)
        );
        assert_eq!(crate::alloc::alloc_stats().alloc_count, alloc_before);

        // Shared Map COW (2 entries): copies table, clones exactly 2 entries, consumes owned ref.
        unsafe { avocet_dup(map) };
        let snap = map;
        reset_map_ownership_stats();
        let mut forked = std::ptr::null_mut();
        assert_eq!(unsafe { avocet_map_cow_owned_v1(map, &mut forked) }, MAP_OK);
        assert_ne!(forked, snap);
        assert_eq!(
            unsafe { &*crate::alloc::header_ptr_const(snap) }.ref_count(),
            0
        );
        assert_eq!(
            unsafe { &*crate::alloc::header_ptr_const(forked) }.ref_count(),
            0
        );
        let s = map_ownership_stats();
        assert_eq!(
            (
                s.cow_shared_copies,
                s.map_copies,
                s.clone_callbacks,
                s.map_drop_calls,
                s.map_final_drops
            ),
            (1, 1, 2, 1, 0)
        );

        // Remove (hit & miss): moves value out with 0 clones, 1 raw move, 0 drops on remove itself.
        reset_map_ownership_stats();
        assert_eq!(
            unsafe {
                avocet_map_remove_owned_v1(
                    forked,
                    miss_probe as u64,
                    (&mut out as *mut Pair).cast(),
                    &mut found,
                )
            },
            MAP_OK
        );
        assert_eq!(found, 0);
        assert_eq!(
            unsafe {
                avocet_map_remove_owned_v1(
                    forked,
                    k1_probe as u64,
                    (&mut out as *mut Pair).cast(),
                    &mut found,
                )
            },
            MAP_OK
        );
        assert_eq!((found, out), (1, Pair([10, 20])));
        let s = map_ownership_stats();
        assert_eq!(
            (
                s.remove_hits,
                s.remove_misses,
                s.raw_moves,
                s.clone_callbacks,
                s.drop_callbacks
            ),
            (1, 1, 1, 0, 0)
        );
        unsafe { drop_16((&mut out as *mut Pair).cast()) };

        // Final drops: `forked` has 1 entry, `snap` has 2 entries -> 3 drop callbacks total.
        reset_map_ownership_stats();
        unsafe {
            avocet_str_drop(k1_probe);
            avocet_str_drop(miss_probe);
            avocet_map_drop_v1(forked);
            avocet_map_drop_v1(snap);
        }
        let s = map_ownership_stats();
        assert_eq!(
            (s.map_drop_calls, s.map_final_drops, s.drop_callbacks),
            (2, 2, 3)
        );
        let alloc = crate::alloc::alloc_stats();
        assert_eq!((alloc.live_objects, alloc.live_bytes), (0, 0));

        // 2. Indirect (32B, align 16) tracks indirect_allocs == indirect_frees across insert/replace/remove/copy/drop.
        reset_map_ownership_stats();
        let desc32 = ValueDescriptorV1 {
            clone_into: Some(clone_large_failing_after),
            drop_at: Some(drop_word),
            ..ValueDescriptorV1::trivial(32, 16)
        };
        let mut imap = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &desc32, &mut imap) },
            MAP_OK
        );
        let mut a = Large([1; 32]);
        let mut b = Large([2; 32]);
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(imap, 1, (&mut a as *mut Large).cast()) },
            MAP_OK
        );
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(imap, 1, (&mut b as *mut Large).cast()) },
            MAP_OK
        );
        let mut out32 = Large([0; 32]);
        assert_eq!(
            unsafe {
                avocet_map_remove_owned_v1(imap, 1, (&mut out32 as *mut Large).cast(), &mut found)
            },
            MAP_OK
        );
        assert_eq!((found, out32), (1, Large([2; 32])));
        unsafe { avocet_map_drop_v1(imap) };
        let s = map_ownership_stats();
        assert_eq!(s.indirect_allocs, 2);
        assert_eq!(s.indirect_frees, 2);
        assert_eq!(
            (
                s.duplicate_replacements,
                s.drop_callbacks,
                s.clone_callbacks,
                s.raw_moves
            ),
            (1, 1, 0, 3)
        );
    }

    #[test]
    fn v1_preflight_validation_rejects_all_invalid_inputs_without_touching_ownership() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        reset_map_ownership_stats();
        let sentinel = std::ptr::dangling_mut::<u8>();

        // Invalid descriptors & key kinds on avocet_map_new_v1.
        let bad_descriptors = [
            ValueDescriptorV1 {
                abi_version: 0,
                ..ValueDescriptorV1::trivial(8, 8)
            },
            ValueDescriptorV1 {
                abi_version: 2,
                ..ValueDescriptorV1::trivial(8, 8)
            },
            ValueDescriptorV1 {
                flags: 1,
                ..ValueDescriptorV1::trivial(8, 8)
            },
            ValueDescriptorV1 {
                align: 0,
                ..ValueDescriptorV1::trivial(8, 8)
            },
            ValueDescriptorV1 {
                align: 3,
                ..ValueDescriptorV1::trivial(8, 8)
            },
            ValueDescriptorV1 {
                size: 0,
                align: 2,
                ..ValueDescriptorV1::trivial(0, 1)
            },
            ValueDescriptorV1 {
                size: usize::MAX,
                align: 8,
                ..ValueDescriptorV1::trivial(8, 8)
            },
        ];
        for bad in &bad_descriptors {
            let mut out = sentinel;
            assert_eq!(
                unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, bad, &mut out) },
                MAP_INVALID
            );
            assert_eq!(out, sentinel);
        }
        let valid = ValueDescriptorV1 {
            clone_into: Some(clone_16),
            drop_at: Some(drop_16),
            ..ValueDescriptorV1::trivial(16, 8)
        };
        for bad_key_kind in [2u32, u32::MAX] {
            let mut out = sentinel;
            assert_eq!(
                unsafe { avocet_map_new_v1(bad_key_kind, &valid, &mut out) },
                MAP_INVALID
            );
            assert_eq!(out, sentinel);
        }
        let mut out = sentinel;
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, std::ptr::null(), &mut out) },
            MAP_INVALID
        );
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &valid, std::ptr::null_mut()) },
            MAP_INVALID
        );
        assert_eq!(map_ownership_stats().map_news, 0);

        // Valid map to test preflight failures on insert/get/remove/copy/cow.
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &valid, &mut map) },
            MAP_OK
        );
        let mut val = Pair([7, 8]);
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 1, (&mut val as *mut Pair).cast()) },
            MAP_OK
        );

        reset_map_ownership_stats();
        let unaligned_buf = [0u8; 32];
        let unaligned_ptr = unsafe { unaligned_buf.as_ptr().add(1) as *mut u8 };
        let mut found = 9u8;
        // Preflight failures must not call drop_at or clone_into or consume map.
        assert_eq!(
            unsafe {
                avocet_map_insert_owned_v1(std::ptr::null_mut(), 2, (&mut val as *mut Pair).cast())
            },
            MAP_INVALID
        );
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 2, std::ptr::null_mut()) },
            MAP_INVALID
        );
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 2, unaligned_ptr) },
            MAP_INVALID
        );
        assert_eq!(
            unsafe {
                avocet_map_get_owned_v1(
                    std::ptr::null(),
                    1,
                    (&mut val as *mut Pair).cast(),
                    &mut found,
                )
            },
            MAP_INVALID
        );
        assert_eq!(
            unsafe { avocet_map_get_owned_v1(map, 1, std::ptr::null_mut(), &mut found) },
            MAP_INVALID
        );
        assert_eq!(
            unsafe { avocet_map_get_owned_v1(map, 1, unaligned_ptr, &mut found) },
            MAP_INVALID
        );
        assert_eq!(
            unsafe {
                avocet_map_get_owned_v1(
                    map,
                    1,
                    (&mut val as *mut Pair).cast(),
                    std::ptr::null_mut(),
                )
            },
            MAP_INVALID
        );
        assert_eq!(
            unsafe { avocet_map_remove_owned_v1(map, 1, unaligned_ptr, &mut found) },
            MAP_INVALID
        );
        assert_eq!(
            unsafe {
                avocet_map_remove_owned_v1(
                    map,
                    1,
                    (&mut val as *mut Pair).cast(),
                    std::ptr::null_mut(),
                )
            },
            MAP_INVALID
        );
        assert_eq!(
            unsafe { avocet_map_copy_v1(map, std::ptr::null_mut()) },
            MAP_INVALID
        );
        assert_eq!(
            unsafe { avocet_map_cow_owned_v1(map, std::ptr::null_mut()) },
            MAP_INVALID
        );
        assert_eq!(found, 9);
        let s = map_ownership_stats();
        assert_eq!(
            (
                s.clone_callbacks,
                s.drop_callbacks,
                s.raw_moves,
                s.map_drop_calls
            ),
            (0, 0, 0, 0)
        );
        assert_eq!(unsafe { avocet_map_len(map) }, 1);
        unsafe { avocet_map_drop_v1(map) };
    }

    #[test]
    fn v1_get_clone_failure_preserves_map_and_leaves_output_uninitialized() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        DROPS.store(0, Ordering::SeqCst);
        CLONES_BEFORE_FAILURE.store(usize::MAX, Ordering::SeqCst);
        let desc = ValueDescriptorV1 {
            clone_into: Some(clone_failing_after_one),
            drop_at: Some(drop_word),
            ..ValueDescriptorV1::trivial(8, 8)
        };
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &desc, &mut map) },
            MAP_OK
        );
        let mut val = 1234u64;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 1, (&mut val as *mut u64).cast()) },
            MAP_OK
        );

        CLONES_BEFORE_FAILURE.store(0, Ordering::SeqCst);
        let mut out = 0xDEAD_BEEFu64;
        let mut found = 9u8;
        assert_eq!(
            unsafe { avocet_map_get_owned_v1(map, 1, (&mut out as *mut u64).cast(), &mut found) },
            MAP_CLONE
        );
        assert_eq!(out, 0xDEAD_BEEF);
        assert_eq!(found, 9);
        assert_eq!(DROPS.load(Ordering::SeqCst), 0);

        // Subsequent get succeeds once clone failure is cleared.
        CLONES_BEFORE_FAILURE.store(usize::MAX, Ordering::SeqCst);
        assert_eq!(
            unsafe { avocet_map_get_owned_v1(map, 1, (&mut out as *mut u64).cast(), &mut found) },
            MAP_OK
        );
        assert_eq!((found, out), (1, 1234));
        unsafe { drop_word((&mut out as *mut u64).cast()) };
        unsafe { avocet_map_drop_v1(map) };
        assert_eq!(DROPS.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn v1_string_key_copy_and_cow_partial_clone_failure_clean_every_failure_index() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        for use_indirect in [false, true] {
            crate::alloc::reset_alloc_stats();
            let desc = if use_indirect {
                ValueDescriptorV1 {
                    clone_into: Some(clone_large_failing_after),
                    drop_at: Some(drop_word),
                    ..ValueDescriptorV1::trivial(32, 16)
                }
            } else {
                ValueDescriptorV1 {
                    clone_into: Some(clone_failing_after_one),
                    drop_at: Some(drop_word),
                    ..ValueDescriptorV1::trivial(8, 8)
                }
            };
            let mut map = std::ptr::null_mut();
            assert_eq!(
                unsafe { avocet_map_new_v1(MapKeyKind::String as u32, &desc, &mut map) },
                MAP_OK
            );
            for i in 0..4u8 {
                let label = format!("partial-key-{i}");
                let k = unsafe { avocet_str_new(label.as_ptr(), label.len()) };
                if use_indirect {
                    let mut v = Large([i; 32]);
                    assert_eq!(
                        unsafe {
                            avocet_map_insert_owned_v1(map, k as u64, (&mut v as *mut Large).cast())
                        },
                        MAP_OK
                    );
                } else {
                    let mut v = u64::from(i);
                    assert_eq!(
                        unsafe {
                            avocet_map_insert_owned_v1(map, k as u64, (&mut v as *mut u64).cast())
                        },
                        MAP_OK
                    );
                }
            }

            // Inject clone failure at every index k = 0..4 for both copy_v1 and cow_owned_v1.
            for fail_at in 0..4usize {
                reset_map_ownership_stats();
                DROPS.store(0, Ordering::SeqCst);
                CLONES_BEFORE_FAILURE.store(fail_at, Ordering::SeqCst);
                let mut out = std::ptr::dangling_mut::<u8>();
                assert_eq!(unsafe { avocet_map_copy_v1(map, &mut out) }, MAP_CLONE);
                assert_eq!(out, std::ptr::dangling_mut::<u8>());
                assert_eq!(DROPS.load(Ordering::SeqCst), fail_at);
                let s = map_ownership_stats();
                assert_eq!(s.drop_callbacks, fail_at as u64);
                assert_eq!(s.indirect_allocs, s.indirect_frees);

                // COW failure must also consume the owned input reference.
                unsafe { avocet_dup(map) };
                let header = unsafe { &*crate::alloc::header_ptr_const(map) };
                assert_eq!(header.ref_count(), 1);
                reset_map_ownership_stats();
                DROPS.store(0, Ordering::SeqCst);
                CLONES_BEFORE_FAILURE.store(fail_at, Ordering::SeqCst);
                let mut cow_out = std::ptr::dangling_mut::<u8>();
                assert_eq!(
                    unsafe { avocet_map_cow_owned_v1(map, &mut cow_out) },
                    MAP_CLONE
                );
                assert_eq!(cow_out, std::ptr::dangling_mut::<u8>());
                assert_eq!(header.ref_count(), 0);
                assert_eq!(DROPS.load(Ordering::SeqCst), fail_at);
                let s = map_ownership_stats();
                assert_eq!(
                    (
                        s.cow_failed_copies,
                        s.drop_callbacks,
                        s.map_drop_calls,
                        s.map_final_drops
                    ),
                    (1, fail_at as u64, 1, 0)
                );
                assert_eq!(s.indirect_allocs, s.indirect_frees);
            }

            CLONES_BEFORE_FAILURE.store(usize::MAX, Ordering::SeqCst);
            assert_eq!(unsafe { avocet_map_len(map) }, 4);
            unsafe { avocet_map_drop_v1(map) };
            let alloc = crate::alloc::alloc_stats();
            assert_eq!((alloc.live_objects, alloc.live_bytes), (0, 0));
        }
    }
}
