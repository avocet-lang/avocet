//! Integration tests for `NativeMap` storage efficiency, zero-allocation string key lookups,
//! `Inline8` vs `Inline16` memory/throughput measurements, and `proptest` reference-model checks.

#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::sync::Barrier;

use avocet_rt::{
    MAP_COUNTERS_FEATURE, MapKeyKind, ValueDescriptorV1, alloc_stats, avocet_dup, avocet_list_drop,
    avocet_list_drop_str, avocet_list_len, avocet_map_contains_v1, avocet_map_copy_v1,
    avocet_map_cow_owned_v1, avocet_map_drop_v1, avocet_map_get_owned_v1,
    avocet_map_insert_owned_v1, avocet_map_iter_begin_v1, avocet_map_iter_end_v1,
    avocet_map_iter_next_v1, avocet_map_iter_state_size_v1, avocet_map_keys_v1, avocet_map_len,
    avocet_map_lookup_borrowed_v1, avocet_map_new_v1, avocet_map_remove_owned_v1, avocet_pin,
    avocet_str_drop, avocet_str_new, avocet_unpin, header_ptr_const, map_ownership_stats,
    map_table_capacity, reset_alloc_stats, reset_map_ownership_stats,
};
use proptest::prelude::*;

struct CountingAllocator;

thread_local! {
    /// Per-thread counts, so that a measurement ignores the test harness and other tests.
    static ALLOC_CALLS: Cell<usize> = const { Cell::new(0) };
    static DEALLOC_CALLS: Cell<usize> = const { Cell::new(0) };
    /// Negative on a thread that frees more than it allocated.
    static LIVE_BYTES: Cell<isize> = const { Cell::new(0) };
    /// Per-thread OOM countdown so injecting allocation failures never affects other test threads.
    static FAIL_ALLOC_AFTER: Cell<usize> = const { Cell::new(usize::MAX) };
}

fn should_inject_oom() -> bool {
    FAIL_ALLOC_AFTER.with(|cell| {
        let cur = cell.get();
        if cur == usize::MAX {
            return false;
        }
        if cur == 0 {
            cell.set(usize::MAX);
            return true;
        }
        cell.set(cur - 1);
        false
    })
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if should_inject_oom() {
            return std::ptr::null_mut();
        }
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_CALLS.set(ALLOC_CALLS.get() + 1);
            LIVE_BYTES.set(LIVE_BYTES.get() + layout.size() as isize);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOC_CALLS.set(DEALLOC_CALLS.get() + 1);
        LIVE_BYTES.set(LIVE_BYTES.get() - layout.size() as isize);
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if should_inject_oom() {
            return std::ptr::null_mut();
        }
        let next = unsafe { System.realloc(ptr, layout, new_size) };
        if !next.is_null() {
            ALLOC_CALLS.set(ALLOC_CALLS.get() + 1);
            DEALLOC_CALLS.set(DEALLOC_CALLS.get() + 1);
            LIVE_BYTES.set(LIVE_BYTES.get() + new_size as isize - layout.size() as isize);
        }
        next
    }
}

struct OomGuard;
impl OomGuard {
    fn fail_after(n: usize) -> Self {
        FAIL_ALLOC_AFTER.with(|cell| cell.set(n));
        Self
    }
}
impl Drop for OomGuard {
    fn drop(&mut self) {
        FAIL_ALLOC_AFTER.with(|cell| cell.set(usize::MAX));
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

fn alloc_calls() -> usize {
    ALLOC_CALLS.get()
}

fn dealloc_calls() -> usize {
    DEALLOC_CALLS.get()
}

fn live_bytes() -> isize {
    LIVE_BYTES.get()
}

fn new_str(s: &str) -> *mut u8 {
    unsafe { avocet_str_new(s.as_ptr(), s.len()) }
}

#[test]
fn cow_allocation_failures_leave_original_and_release_copied_state() {
    for key_kind in [MapKeyKind::Scalar, MapKeyKind::String] {
        for size in [0, 8, 16, 32] {
            for len in [0, 1, 8] {
                let initial = live_bytes();
                let desc = ValueDescriptorV1::trivial(size, if size == 0 { 1 } else { 8 });
                let mut map = std::ptr::null_mut();
                // SAFETY: Every ABI call uses a live map, owned keys on insert, and initialized,
                // sufficiently sized and aligned slots. The two map owners are dropped below.
                unsafe {
                    assert_eq!(avocet_map_new_v1(key_kind as u32, &desc, &mut map), 0);
                    for i in 0..len {
                        let key = match key_kind {
                            MapKeyKind::Scalar => i,
                            MapKeyKind::String => new_str(&format!("key-{i}")) as u64,
                        };
                        let mut value = [i, !i, i + 17, i + 31];
                        assert_eq!(
                            avocet_map_insert_owned_v1(map, key, value.as_mut_ptr().cast()),
                            0
                        );
                    }
                    let live = live_bytes();
                    let allocations = match (len, size, key_kind) {
                        (0, _, _) => 1,
                        (_, 32, MapKeyKind::Scalar) => 2 + len,
                        (_, 32, MapKeyKind::String) => 2 + 2 * len,
                        _ => 2,
                    };
                    for fail_at in 0..allocations as usize {
                        let sentinel = std::ptr::dangling_mut::<u8>();
                        let mut result = sentinel;
                        let status = {
                            let _oom = OomGuard::fail_after(fail_at);
                            avocet_map_copy_v1(map, &mut result)
                        };
                        assert_eq!((status, result), (2, sentinel));
                        assert_eq!(live_bytes(), live);

                        avocet_dup(map);
                        let status = {
                            let _oom = OomGuard::fail_after(fail_at);
                            avocet_map_cow_owned_v1(map, &mut result)
                        };
                        assert_eq!((status, result), (2, sentinel));
                        assert_eq!((*header_ptr_const(map)).ref_count(), 0);
                        assert_eq!(avocet_map_len(map), len as i64);
                        assert_eq!(live_bytes(), live);
                    }

                    avocet_dup(map);
                    let mut fork = std::ptr::null_mut();
                    assert_eq!(avocet_map_cow_owned_v1(map, &mut fork), 0);
                    assert_ne!(map, fork);
                    avocet_map_drop_v1(map);
                    for i in 0..len {
                        let key = match key_kind {
                            MapKeyKind::Scalar => i,
                            MapKeyKind::String => new_str(&format!("key-{i}")) as u64,
                        };
                        let mut out = [0u64; 4];
                        let mut found = 0;
                        assert_eq!(
                            avocet_map_get_owned_v1(fork, key, out.as_mut_ptr().cast(), &mut found),
                            0
                        );
                        assert_eq!(found, 1);
                        if key_kind == MapKeyKind::String {
                            avocet_str_drop(key as *mut u8);
                        }
                        if size >= 8 {
                            assert_eq!(out[0], i);
                        }
                        if size >= 16 {
                            assert_eq!(out[1], !i);
                        }
                        if size == 32 {
                            assert_eq!(out[2..], [i + 17, i + 31]);
                        }
                    }
                    avocet_map_drop_v1(fork);
                }
                assert_eq!(live_bytes(), initial);
            }
        }
    }
}

/// The harness and other tests allocate while a test measures.
#[test]
fn measurements_ignore_allocations_of_other_threads() {
    let step = Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            step.wait();
            step.wait();
            // Kept until the measurement ends, so that this thread holds live memory during it.
            let mut kept = Vec::new();
            for size in 1..=1_000 {
                let mut bytes = std::hint::black_box(vec![0u8; size]);
                bytes.reserve_exact(size + 1);
                kept.push(std::hint::black_box(Box::new(0u64)));
            }
            step.wait();
        });
        // The first use of a barrier allocates its lock and condition variable on macOS.
        step.wait();
        let before = (alloc_calls(), dealloc_calls(), live_bytes());
        step.wait();
        step.wait();
        assert_eq!((alloc_calls(), dealloc_calls(), live_bytes()), before);
    });
    let (calls, live) = (alloc_calls(), live_bytes());
    let own = std::hint::black_box(vec![0u8; 100]);
    assert_eq!((alloc_calls() - calls, live_bytes() - live), (1, 100));
    drop(own);
    assert_eq!(live_bytes(), live);
}

#[test]
fn string_key_get_contains_remove_and_duplicate_replace_make_zero_allocations() {
    let desc = ValueDescriptorV1::trivial(8, 8);
    let mut map = std::ptr::null_mut();
    assert_eq!(
        unsafe { avocet_map_new_v1(MapKeyKind::String as u32, &desc, &mut map) },
        0
    );
    for i in 0..64u64 {
        let label = format!("borrowed-lookup-key-{i:02}");
        let key = new_str(&label);
        let mut val = i * 10;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, key as u64, (&mut val as *mut u64).cast()) },
            0
        );
    }

    // Distinct string allocations for hit, miss, and duplicate-key replacement.
    let hit_key = new_str("borrowed-lookup-key-17");
    let miss_key = new_str("borrowed-lookup-key-missing");
    let dup_key = new_str("borrowed-lookup-key-17");

    let before = alloc_calls();
    assert_eq!(unsafe { avocet_map_contains_v1(map, hit_key as u64) }, 1);
    assert_eq!(unsafe { avocet_map_contains_v1(map, miss_key as u64) }, 0);
    assert_eq!(
        alloc_calls(),
        before,
        "contains must not allocate for string keys"
    );

    let mut out = 0u64;
    let mut found = 0u8;
    let before = alloc_calls();
    assert_eq!(
        unsafe {
            avocet_map_get_owned_v1(
                map,
                hit_key as u64,
                (&mut out as *mut u64).cast(),
                &mut found,
            )
        },
        0
    );
    assert_eq!((found, out), (1, 170));
    assert_eq!(
        unsafe {
            avocet_map_get_owned_v1(
                map,
                miss_key as u64,
                (&mut out as *mut u64).cast(),
                &mut found,
            )
        },
        0
    );
    assert_eq!(found, 0);
    assert_eq!(
        alloc_calls(),
        before,
        "get must not allocate for string keys"
    );

    let mut borrowed_ptr = std::ptr::null();
    let raw = b"borrowed-lookup-key-17";
    let before = alloc_calls();
    assert_eq!(
        unsafe {
            avocet_map_lookup_borrowed_v1(
                map,
                0,
                raw.as_ptr(),
                raw.len() as u64,
                &mut borrowed_ptr,
                &mut found,
            )
        },
        0
    );
    assert_eq!(found, 1);
    assert_eq!(unsafe { borrowed_ptr.cast::<u64>().read() }, 170);
    assert_eq!(alloc_calls(), before, "borrowed lookup must not allocate");

    // Replacing an existing string key preserves the stored key and makes zero allocations.
    let mut replacement = 999u64;
    let before = alloc_calls();
    assert_eq!(
        unsafe {
            avocet_map_insert_owned_v1(map, dup_key as u64, (&mut replacement as *mut u64).cast())
        },
        0
    );
    assert_eq!(
        alloc_calls(),
        before,
        "duplicate string key replacement must not allocate a new key buffer"
    );

    // Removing by string key (miss and hit) makes zero allocations.
    let before = alloc_calls();
    assert_eq!(
        unsafe {
            avocet_map_remove_owned_v1(
                map,
                miss_key as u64,
                (&mut out as *mut u64).cast(),
                &mut found,
            )
        },
        0
    );
    assert_eq!(found, 0);
    assert_eq!(
        unsafe {
            avocet_map_remove_owned_v1(
                map,
                hit_key as u64,
                (&mut out as *mut u64).cast(),
                &mut found,
            )
        },
        0
    );
    assert_eq!((found, out), (1, 999));
    assert_eq!(
        alloc_calls(),
        before,
        "remove must not allocate for string keys"
    );

    unsafe {
        avocet_str_drop(hit_key);
        avocet_str_drop(miss_key);
        avocet_map_drop_v1(map);
    }
}

/// RFC-0019: the runtime calls of a Map comparison (a walk of one Map with a borrowed lookup in
/// the other) allocate no memory, free none and copy no value, for every storage policy and any
/// number of entries.
#[test]
fn comparing_maps_makes_zero_allocations() {
    const ENTRIES: u64 = 10_000;
    for (size, align) in [(0, 1), (1, 1), (8, 8), (16, 16), (24, 8), (64, 8)] {
        for string_keys in [false, true] {
            let kind = if string_keys {
                MapKeyKind::String
            } else {
                MapKeyKind::Scalar
            };
            let descriptor = ValueDescriptorV1::trivial(size, align);
            let build = |keys: &mut dyn Iterator<Item = u64>| {
                let mut map = std::ptr::null_mut();
                assert_eq!(
                    unsafe { avocet_map_new_v1(kind as u32, &descriptor, &mut map) },
                    0
                );
                for key in keys {
                    let word = if string_keys {
                        new_str(&key.to_string()) as u64
                    } else {
                        key
                    };
                    let mut value = [key as u128; 4];
                    assert_eq!(
                        unsafe { avocet_map_insert_owned_v1(map, word, value.as_mut_ptr().cast()) },
                        0
                    );
                }
                map
            };
            let left = build(&mut (0..ENTRIES));
            let right = build(&mut (0..ENTRIES).rev());
            let mut state = [0u128; 8];
            assert!(avocet_map_iter_state_size_v1() as usize <= size_of_val(&state));

            let (allocations, frees, live) = (alloc_calls(), dealloc_calls(), live_bytes());
            let mut pairs = 0;
            unsafe {
                avocet_map_iter_begin_v1(left, state.as_mut_ptr().cast());
                loop {
                    let (mut word, mut bytes, mut len) = (0, std::ptr::null(), 0);
                    let (mut a, mut b, mut found) = (std::ptr::null(), std::ptr::null(), 0);
                    avocet_map_iter_next_v1(
                        state.as_mut_ptr().cast(),
                        &mut word,
                        &mut bytes,
                        &mut len,
                        &mut a,
                        &mut found,
                    );
                    if found == 0 {
                        break;
                    }
                    avocet_map_lookup_borrowed_v1(right, word, bytes, len, &mut b, &mut found);
                    assert_eq!(found, 1);
                    let bytes_of = |value: *const u8| std::slice::from_raw_parts(value, size);
                    assert!(size == 0 || bytes_of(a) == bytes_of(b));
                    pairs += 1;
                }
                avocet_map_iter_end_v1(state.as_mut_ptr().cast());
            }
            assert_eq!(pairs, ENTRIES);
            assert_eq!(
                (alloc_calls(), dealloc_calls(), live_bytes()),
                (allocations, frees, live),
                "{size}-byte values, string keys: {string_keys}"
            );
            unsafe {
                avocet_map_drop_v1(left);
                avocet_map_drop_v1(right);
            }
        }
    }
}

#[test]
fn inline8_reduces_live_bytes_per_entry_below_50_percent_of_legacy_baseline() {
    let count = 100_000u64;

    let bytes_before_8 = live_bytes();
    let desc8 = ValueDescriptorV1::trivial(8, 8);
    let mut map8 = std::ptr::null_mut();
    assert_eq!(
        unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &desc8, &mut map8) },
        0
    );
    for i in 0..count {
        let mut val = i;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map8, i, (&mut val as *mut u64).cast()) },
            0
        );
    }
    let live_8 = (live_bytes() - bytes_before_8) as usize;
    let cap_8 = unsafe { map_table_capacity(map8) };
    let bpe_8 = live_8 as f64 / count as f64;
    unsafe { avocet_map_drop_v1(map8) };

    let bytes_before_16 = live_bytes();
    let desc16 = ValueDescriptorV1::trivial(16, 8);
    let mut map16 = std::ptr::null_mut();
    assert_eq!(
        unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &desc16, &mut map16) },
        0
    );
    for i in 0..count {
        let mut val = [i, i ^ 0x55AA];
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map16, i, val.as_mut_ptr().cast()) },
            0
        );
    }
    let live_16 = (live_bytes() - bytes_before_16) as usize;
    let cap_16 = unsafe { map_table_capacity(map16) };
    let bpe_16 = live_16 as f64 / count as f64;
    unsafe { avocet_map_drop_v1(map16) };

    assert!(cap_8 >= count as usize && cap_16 >= count as usize);
    // Legacy baseline was 186.7 bytes/entry; 50% target is 93.35 B/entry.
    // Inline8 achieves ~37-45 B/entry (16B entry * capacity + control bytes).
    assert!(
        bpe_8 < 60.0,
        "Inline8 bytes/entry should be well under 60B (got {bpe_8:.2}B, live={live_8}, cap={cap_8})"
    );
    assert!(
        live_8 < live_16,
        "Inline8 ({live_8}B, {bpe_8:.2}B/entry) must use strictly less memory than Inline16 ({live_16}B, {bpe_16:.2}B/entry)"
    );
}

// State of the `prop_*` callbacks, which run on the thread of the test that uses the Map.
thread_local! {
    static PROP_LIVE: Cell<isize> = const { Cell::new(0) };
    static PROP_SIZE: Cell<usize> = const { Cell::new(8) };
    static PROP_FAIL_AT: Cell<usize> = const { Cell::new(usize::MAX) };
}

unsafe extern "C" fn prop_clone(dst: *mut u8, src: *const u8) -> i32 {
    let remaining = PROP_FAIL_AT.get();
    if remaining == 0 {
        PROP_FAIL_AT.set(usize::MAX);
        return 3;
    }
    PROP_FAIL_AT.set(remaining - 1);
    let size = PROP_SIZE.get();
    if size != 0 {
        unsafe { std::ptr::copy_nonoverlapping(src, dst, size) };
    }
    PROP_LIVE.set(PROP_LIVE.get() + 1);
    0
}

unsafe extern "C" fn prop_drop(_slot: *mut u8) {
    PROP_LIVE.set(PROP_LIVE.get() - 1);
}

#[derive(Clone, Debug)]
enum MapOp {
    Insert { target: usize, key: u8, val: u64 },
    Get { target: usize, key: u8 },
    BorrowedLookup { target: usize, key: u8 },
    Contains { target: usize, key: u8 },
    Remove { target: usize, key: u8 },
    Keys { target: usize },
    Snapshot { target: usize },
    DropSnapshot { target: usize },
    FailCopy { target: usize, fail_after: u8 },
    FailCow { target: usize, fail_after: u8 },
}

fn op_strategy() -> impl Strategy<Value = MapOp> {
    prop_oneof![
        4 => (0usize..4, 0u8..8, any::<u64>()).prop_map(|(target, key, val)| MapOp::Insert {
            target,
            key,
            val
        }),
        3 => (0usize..4, 0u8..8).prop_map(|(target, key)| MapOp::Get { target, key }),
        2 => (0usize..4, 0u8..8).prop_map(|(target, key)| MapOp::BorrowedLookup { target, key }),
        2 => (0usize..4, 0u8..8).prop_map(|(target, key)| MapOp::Contains { target, key }),
        2 => (0usize..4, 0u8..8).prop_map(|(target, key)| MapOp::Remove { target, key }),
        1 => (0usize..4).prop_map(|target| MapOp::Keys { target }),
        2 => (0usize..4).prop_map(|target| MapOp::Snapshot { target }),
        1 => (0usize..4).prop_map(|target| MapOp::DropSnapshot { target }),
        1 => (0usize..4, 0u8..4).prop_map(|(target, fail_after)| MapOp::FailCopy {
            target,
            fail_after
        }),
        1 => (0usize..4, 0u8..4).prop_map(|(target, fail_after)| MapOp::FailCow {
            target,
            fail_after
        }),
    ]
}

/// All valid `(size, align)` combinations from DESIGN-MEM-010:
/// `size ∈ {0, 1, 2, 4, 8, 12, 16, 24, 32}`, `align ∈ {1, 2, 4, 8, 16}` (`size == 0 => align == 1`).
fn valid_layout_strategy() -> impl Strategy<Value = (usize, usize)> {
    const SIZES: [usize; 9] = [0, 1, 2, 4, 8, 12, 16, 24, 32];
    const ALIGNS: [usize; 5] = [1, 2, 4, 8, 16];
    let mut combos = Vec::new();
    for size in SIZES {
        for align in ALIGNS {
            if size == 0 && align != 1 {
                continue;
            }
            combos.push((size, align));
        }
    }
    proptest::sample::select(combos)
}

#[repr(align(16))]
#[derive(Clone, Copy)]
struct AlignedBuf([u8; 32]);

fn encode_value(size: usize, val: u64) -> AlignedBuf {
    let mut buf = AlignedBuf([0u8; 32]);
    for (i, slot) in buf.0.iter_mut().enumerate().take(size) {
        *slot = val.wrapping_add((i as u64).wrapping_mul(31)) as u8;
    }
    buf
}

fn decode_value_matches(size: usize, buf: &AlignedBuf, expected: u64) -> bool {
    let want = encode_value(size, expected);
    buf.0[..size] == want.0[..size]
}

fn expected_live_entries(maps: &[(*mut u8, BTreeMap<u8, u64>)]) -> isize {
    let mut by_ptr: HashMap<usize, usize> = HashMap::new();
    for (ptr, model) in maps {
        by_ptr.entry(*ptr as usize).or_insert(model.len());
    }
    by_ptr.values().sum::<usize>() as isize
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]
    #[test]
    fn map_operations_match_reference_model_across_all_storage_policies(
        use_string_key in any::<bool>(),
        (size, align) in valid_layout_strategy(),
        tracked in any::<bool>(),
        ops in prop::collection::vec(op_strategy(), 1..64),
    ) {
        let tracked = tracked && size > 0;
        PROP_LIVE.set(0);
        PROP_SIZE.set(size);
        PROP_FAIL_AT.set(usize::MAX);
        reset_map_ownership_stats();

        let desc = if tracked {
            ValueDescriptorV1 {
                clone_into: Some(prop_clone),
                drop_at: Some(prop_drop),
                ..ValueDescriptorV1::trivial(size, align)
            }
        } else {
            ValueDescriptorV1::trivial(size, align)
        };
        let key_kind = if use_string_key {
            MapKeyKind::String
        } else {
            MapKeyKind::Scalar
        };

        let make_key = |k: u8| -> (u64, Option<*mut u8>) {
            if use_string_key {
                let s = format!("k{k}");
                let p = new_str(&s);
                (p as u64, Some(p))
            } else {
                (u64::from(k), None)
            }
        };

        let mut root = std::ptr::null_mut();
        prop_assert_eq!(unsafe { avocet_map_new_v1(key_kind as u32, &desc, &mut root) }, 0);
        let mut maps: Vec<(*mut u8, BTreeMap<u8, u64>)> = vec![(root, BTreeMap::new())];

        let ensure_unique = |maps: &mut Vec<(*mut u8, BTreeMap<u8, u64>)>, idx: usize| {
            let mut out = std::ptr::null_mut();
            let status = unsafe { avocet_map_cow_owned_v1(maps[idx].0, &mut out) };
            assert_eq!(status, 0);
            maps[idx].0 = out;
        };

        for op in ops {
            match op {
                MapOp::Insert { target, key, val } => {
                    let idx = target % maps.len();
                    ensure_unique(&mut maps, idx);
                    let (raw_key, _) = make_key(key);
                    let mut buf = encode_value(size, val);
                    if tracked {
                        PROP_LIVE.set(PROP_LIVE.get() + 1);
                    }
                    let status = unsafe {
                        avocet_map_insert_owned_v1(maps[idx].0, raw_key, buf.0.as_mut_ptr())
                    };
                    prop_assert_eq!(status, 0);
                    maps[idx].1.insert(key, val);
                    prop_assert_eq!(unsafe { avocet_map_len(maps[idx].0) } as usize, maps[idx].1.len());
                }
                MapOp::Get { target, key } => {
                    let idx = target % maps.len();
                    let (raw_key, borrowed) = make_key(key);
                    let mut out = AlignedBuf([0xA5; 32]);
                    let mut found = 9u8;
                    let status = unsafe {
                        avocet_map_get_owned_v1(maps[idx].0, raw_key, out.0.as_mut_ptr(), &mut found)
                    };
                    if let Some(p) = borrowed {
                        unsafe { avocet_str_drop(p) };
                    }
                    prop_assert_eq!(status, 0);
                    match maps[idx].1.get(&key) {
                        Some(&expected) => {
                            prop_assert_eq!(found, 1);
                            prop_assert!(decode_value_matches(size, &out, expected));
                            if tracked {
                                unsafe { prop_drop(out.0.as_mut_ptr()) };
                            }
                        }
                        None => prop_assert_eq!(found, 0),
                    }
                }
                MapOp::BorrowedLookup { target, key } => {
                    let idx = target % maps.len();
                    let mut ptr = std::ptr::null();
                    let mut found = 9u8;
                    let key_str = format!("k{key}");
                    let status = if use_string_key {
                        unsafe {
                            avocet_map_lookup_borrowed_v1(
                                maps[idx].0,
                                0,
                                key_str.as_ptr(),
                                key_str.len() as u64,
                                &mut ptr,
                                &mut found,
                            )
                        }
                    } else {
                        unsafe {
                            avocet_map_lookup_borrowed_v1(
                                maps[idx].0,
                                u64::from(key),
                                std::ptr::null(),
                                0,
                                &mut ptr,
                                &mut found,
                            )
                        }
                    };
                    prop_assert_eq!(status, 0);
                    match maps[idx].1.get(&key) {
                        Some(&expected) => {
                            prop_assert_eq!(found, 1);
                            let mut copy = AlignedBuf([0u8; 32]);
                            if size != 0 {
                                unsafe {
                                    std::ptr::copy_nonoverlapping(ptr, copy.0.as_mut_ptr(), size);
                                }
                            }
                            prop_assert!(decode_value_matches(size, &copy, expected));
                        }
                        None => prop_assert_eq!(found, 0),
                    }
                }
                MapOp::Contains { target, key } => {
                    let idx = target % maps.len();
                    let (raw_key, borrowed) = make_key(key);
                    let present = unsafe { avocet_map_contains_v1(maps[idx].0, raw_key) };
                    if let Some(p) = borrowed {
                        unsafe { avocet_str_drop(p) };
                    }
                    prop_assert_eq!(present != 0, maps[idx].1.contains_key(&key));
                }
                MapOp::Remove { target, key } => {
                    let idx = target % maps.len();
                    ensure_unique(&mut maps, idx);
                    let (raw_key, borrowed) = make_key(key);
                    let mut out = AlignedBuf([0xA5; 32]);
                    let mut found = 9u8;
                    let status = unsafe {
                        avocet_map_remove_owned_v1(maps[idx].0, raw_key, out.0.as_mut_ptr(), &mut found)
                    };
                    if let Some(p) = borrowed {
                        unsafe { avocet_str_drop(p) };
                    }
                    prop_assert_eq!(status, 0);
                    match maps[idx].1.remove(&key) {
                        Some(expected) => {
                            prop_assert_eq!(found, 1);
                            prop_assert!(decode_value_matches(size, &out, expected));
                            if tracked {
                                unsafe { prop_drop(out.0.as_mut_ptr()) };
                            }
                        }
                        None => prop_assert_eq!(found, 0),
                    }
                    prop_assert_eq!(unsafe { avocet_map_len(maps[idx].0) } as usize, maps[idx].1.len());
                }
                MapOp::Keys { target } => {
                    let idx = target % maps.len();
                    let keys_list = unsafe { avocet_map_keys_v1(maps[idx].0, 8) };
                    prop_assert_eq!(unsafe { avocet_list_len(keys_list) } as usize, maps[idx].1.len());
                    if use_string_key {
                        unsafe { avocet_list_drop_str(keys_list) };
                    } else {
                        unsafe { avocet_list_drop(keys_list) };
                    }
                }
                MapOp::Snapshot { target } => {
                    if maps.len() < 4 {
                        let idx = target % maps.len();
                        let ptr = maps[idx].0;
                        unsafe { avocet_dup(ptr) };
                        let model = maps[idx].1.clone();
                        maps.push((ptr, model));
                    }
                }
                MapOp::DropSnapshot { target } => {
                    if maps.len() > 1 {
                        let idx = target % maps.len();
                        let (ptr, _) = maps.swap_remove(idx);
                        unsafe { avocet_map_drop_v1(ptr) };
                    }
                }
                MapOp::FailCopy { target, fail_after } => {
                    if tracked {
                        let idx = target % maps.len();
                        let len = maps[idx].1.len();
                        if len > 0 {
                            let limit = usize::from(fail_after) % len;
                            PROP_FAIL_AT.set(limit);
                            let mut copy = std::ptr::dangling_mut::<u8>();
                            let status = unsafe { avocet_map_copy_v1(maps[idx].0, &mut copy) };
                            PROP_FAIL_AT.set(usize::MAX);
                            prop_assert_eq!(status, 3);
                            prop_assert_eq!(copy, std::ptr::dangling_mut::<u8>());
                        }
                    }
                }
                MapOp::FailCow { target, fail_after } => {
                    if tracked {
                        let idx = target % maps.len();
                        let len = maps[idx].1.len();
                        if len > 0 {
                            let ptr = maps[idx].0;
                            // Dup a temporary owned ref so COW takes the shared-copy path,
                            // fails cleanly, and consumes that temporary ref.
                            unsafe { avocet_dup(ptr) };
                            let limit = usize::from(fail_after) % len;
                            PROP_FAIL_AT.set(limit);
                            let mut copy = std::ptr::dangling_mut::<u8>();
                            let status = unsafe { avocet_map_cow_owned_v1(ptr, &mut copy) };
                            PROP_FAIL_AT.set(usize::MAX);
                            prop_assert_eq!(status, 3);
                            prop_assert_eq!(copy, std::ptr::dangling_mut::<u8>());
                        }
                    }
                }
            }
            if tracked {
                prop_assert_eq!(
                    PROP_LIVE.get(),
                    expected_live_entries(&maps),
                    "live value count diverged from reference model"
                );
            }
        }

        for (ptr, _) in maps {
            unsafe { avocet_map_drop_v1(ptr) };
        }
        if tracked {
            prop_assert_eq!(PROP_LIVE.get(), 0);
        }
        if MAP_COUNTERS_FEATURE {
            let s = map_ownership_stats();
            prop_assert_eq!(s.map_final_drops, s.map_news + s.map_copies);
            prop_assert_eq!(s.indirect_allocs, s.indirect_frees);
        }
    }
}

#[test]
fn allocation_failure_injection_cleans_owned_inputs_and_partial_state() {
    PROP_SIZE.set(32);
    PROP_FAIL_AT.set(usize::MAX);

    let desc = ValueDescriptorV1 {
        clone_into: Some(prop_clone),
        drop_at: Some(prop_drop),
        ..ValueDescriptorV1::trivial(32, 16)
    };

    // 1. Insert OOM injection on both scalar-key and string-key Indirect (32B, align 16) maps.
    // Fails at allocation 0, 1, 2, ... until the insert succeeds, covering:
    //   - IndirectSlot::alloc_uninit OOM (drops incoming value + owned string key)
    //   - MapStringKey allocation OOM, for a pinned key only: the map stores the others as they are
    //     (drops incoming slot + owned string key)
    //   - HashMap::try_reserve(1) OOM (drops the stored key, slot and owned string key)
    for (use_string_key, pinned_key) in [(false, false), (true, false), (true, true)] {
        PROP_LIVE.set(0);
        reset_alloc_stats();
        reset_map_ownership_stats();
        let key_kind = if use_string_key {
            MapKeyKind::String
        } else {
            MapKeyKind::Scalar
        };
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(key_kind as u32, &desc, &mut map) },
            0
        );
        // Empty map guarantees that inserting a new key allocates Indirect storage,
        // string key bytes (when string-keyed), and the initial HashMap table.
        let mut observed_ooms = 0usize;
        for fail_at in 0..16usize {
            let live_before = PROP_LIVE.get();
            let alloc_live_before = alloc_stats().live_objects;
            let raw_key = if use_string_key {
                new_str("oom-insert-key") as u64
            } else {
                42u64
            };
            if pinned_key {
                unsafe {
                    avocet_dup(raw_key as *mut u8);
                    avocet_pin(raw_key as *mut u8);
                }
            }
            let mut val = encode_value(32, 999);
            PROP_LIVE.set(PROP_LIVE.get() + 1);

            let status = {
                let _oom = OomGuard::fail_after(fail_at);
                unsafe { avocet_map_insert_owned_v1(map, raw_key, val.0.as_mut_ptr()) }
            };
            if pinned_key {
                // The insert consumed one reference, so this one is the last.
                unsafe {
                    avocet_unpin(raw_key as *mut u8);
                    assert!(avocet_str_drop(raw_key as *mut u8));
                }
            }
            if status == 0 {
                assert_eq!(unsafe { avocet_map_len(map) }, 1);
                assert_eq!(PROP_LIVE.get(), live_before + 1);
                break;
            }
            assert_eq!(status, 2, "expected MAP_ALLOC on OOM (fail_at={fail_at})");
            observed_ooms += 1;
            // Callee must have dropped both the incoming value and the owned string key.
            assert_eq!(
                PROP_LIVE.get(),
                live_before,
                "insert OOM leaked incoming value (use_string_key={use_string_key}, fail_at={fail_at})"
            );
            assert_eq!(
                alloc_stats().live_objects,
                alloc_live_before,
                "insert OOM leaked owned string key (use_string_key={use_string_key}, fail_at={fail_at})"
            );
            assert_eq!(unsafe { avocet_map_len(map) }, 0);
        }
        assert!(
            observed_ooms >= if pinned_key { 3 } else { 2 },
            "expected multiple distinct OOM points on insert (got {observed_ooms})"
        );
        unsafe { avocet_map_drop_v1(map) };
        assert_eq!(PROP_LIVE.get(), 0);
        assert_eq!(alloc_stats().live_objects, 0);
        if MAP_COUNTERS_FEATURE {
            let s = map_ownership_stats();
            assert_eq!(s.indirect_allocs, s.indirect_frees);
        }
    }

    // 2. Copy and COW OOM injection on a 4-entry string-keyed Indirect map.
    // Fails at every allocation inside copy_string_table:
    //   - dst.try_reserve(4)
    //   - MapStringKey allocation for key_i for i = 0..4
    //   - IndirectSlot::alloc_uninit for i = 0..4
    // The final Map object allocation is covered by the trivial COW OOM test above.
    PROP_LIVE.set(0);
    reset_alloc_stats();
    reset_map_ownership_stats();
    let mut map = std::ptr::null_mut();
    assert_eq!(
        unsafe { avocet_map_new_v1(MapKeyKind::String as u32, &desc, &mut map) },
        0
    );
    for i in 0..4u64 {
        let label = format!("cow-oom-key-{i}");
        let k = new_str(&label);
        let mut val = encode_value(32, i + 10);
        PROP_LIVE.set(PROP_LIVE.get() + 1);
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, k as u64, val.0.as_mut_ptr()) },
            0
        );
    }
    assert_eq!(PROP_LIVE.get(), 4);

    // 1 table reserve + 4 * (1 key copy + 1 indirect slot) before the object allocation.
    for fail_at in 0..9usize {
        let mut copy = std::ptr::dangling_mut::<u8>();
        let status = {
            let _oom = OomGuard::fail_after(fail_at);
            unsafe { avocet_map_copy_v1(map, &mut copy) }
        };
        assert_eq!(status, 2, "copy OOM at step {fail_at}");
        assert_eq!(copy, std::ptr::dangling_mut::<u8>());
        assert_eq!(
            PROP_LIVE.get(),
            4,
            "copy OOM at step {fail_at} leaked partial clones"
        );

        // Shared COW OOM must also consume the owned input reference and leave shared map unique.
        unsafe { avocet_dup(map) };
        let hdr = unsafe { &*header_ptr_const(map) };
        assert_eq!(hdr.ref_count(), 1);
        let mut cow_out = std::ptr::dangling_mut::<u8>();
        let status = {
            let _oom = OomGuard::fail_after(fail_at);
            unsafe { avocet_map_cow_owned_v1(map, &mut cow_out) }
        };
        assert_eq!(status, 2, "cow OOM at step {fail_at}");
        assert_eq!(cow_out, std::ptr::dangling_mut::<u8>());
        assert_eq!(hdr.ref_count(), 0, "cow OOM must consume owned input ref");
        assert_eq!(
            PROP_LIVE.get(),
            4,
            "cow OOM at step {fail_at} leaked partial clones"
        );
    }

    // Verify all 4 entries in `map` are still intact after 18 injected OOMs!
    for i in 0..4u64 {
        let label = format!("cow-oom-key-{i}");
        let k = new_str(&label);
        let mut out = AlignedBuf([0u8; 32]);
        let mut found = 0u8;
        assert_eq!(
            unsafe { avocet_map_get_owned_v1(map, k as u64, out.0.as_mut_ptr(), &mut found) },
            0
        );
        unsafe { avocet_str_drop(k) };
        assert_eq!(found, 1);
        assert!(decode_value_matches(32, &out, i + 10));
        unsafe { prop_drop(out.0.as_mut_ptr()) };
    }
    unsafe { avocet_map_drop_v1(map) };
    assert_eq!(PROP_LIVE.get(), 0);
    assert_eq!(alloc_stats().live_objects, 0);
    if MAP_COUNTERS_FEATURE {
        let s = map_ownership_stats();
        assert_eq!(s.indirect_allocs, s.indirect_frees);
        assert_eq!(s.cow_failed_copies, 9);
    }
}

#[test]
#[ignore = "speed test: run tools/run-local-tests.py --speed"]
fn measure_1m_memory_and_inline8_vs_inline16_throughput() {
    use std::hint::black_box;
    use std::time::Instant;

    let n = 1_000_000u64;

    // 1. Inline8 (8B value, 16B entry)
    let b0 = live_bytes();
    let desc8 = ValueDescriptorV1::trivial(8, 8);
    let mut map8 = std::ptr::null_mut();
    assert_eq!(
        unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &desc8, &mut map8) },
        0
    );
    let t_ins8 = Instant::now();
    for i in 0..n {
        let mut v = i;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map8, i, (&mut v as *mut u64).cast()) },
            0
        );
    }
    let ins8_ns = t_ins8.elapsed().as_nanos() as f64 / n as f64;
    let live8 = (live_bytes() - b0) as usize;
    let cap8 = unsafe { map_table_capacity(map8) };

    let t_get8 = Instant::now();
    let mut sum8 = 0u64;
    let mut out8 = 0u64;
    let mut found = 0u8;
    for i in 0..n {
        let _ =
            unsafe { avocet_map_get_owned_v1(map8, i, (&mut out8 as *mut u64).cast(), &mut found) };
        sum8 = sum8.wrapping_add(out8);
    }
    let get8_ns = t_get8.elapsed().as_nanos() as f64 / n as f64;
    black_box(sum8);

    let t_cow8 = Instant::now();
    let mut copy8 = std::ptr::null_mut();
    assert_eq!(unsafe { avocet_map_copy_v1(map8, &mut copy8) }, 0);
    let cow8_ms = t_cow8.elapsed().as_secs_f64() * 1000.0;

    let t_drop8 = Instant::now();
    unsafe { avocet_map_drop_v1(copy8) };
    let drop8_ms = t_drop8.elapsed().as_secs_f64() * 1000.0;
    unsafe { avocet_map_drop_v1(map8) };

    // 2. Inline16 (16B value, 24B entry)
    let b1 = live_bytes();
    let desc16 = ValueDescriptorV1::trivial(16, 8);
    let mut map16 = std::ptr::null_mut();
    assert_eq!(
        unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &desc16, &mut map16) },
        0
    );
    let t_ins16 = Instant::now();
    for i in 0..n {
        let mut v = [i, i ^ 0x55AA];
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map16, i, v.as_mut_ptr().cast()) },
            0
        );
    }
    let ins16_ns = t_ins16.elapsed().as_nanos() as f64 / n as f64;
    let live16 = (live_bytes() - b1) as usize;
    let cap16 = unsafe { map_table_capacity(map16) };

    let t_get16 = Instant::now();
    let mut sum16 = 0u64;
    let mut out16 = [0u64; 2];
    for i in 0..n {
        let _ = unsafe { avocet_map_get_owned_v1(map16, i, out16.as_mut_ptr().cast(), &mut found) };
        sum16 = sum16.wrapping_add(out16[0]);
    }
    let get16_ns = t_get16.elapsed().as_nanos() as f64 / n as f64;
    black_box(sum16);

    let t_cow16 = Instant::now();
    let mut copy16 = std::ptr::null_mut();
    assert_eq!(unsafe { avocet_map_copy_v1(map16, &mut copy16) }, 0);
    let cow16_ms = t_cow16.elapsed().as_secs_f64() * 1000.0;

    let t_drop16 = Instant::now();
    unsafe { avocet_map_drop_v1(copy16) };
    let drop16_ms = t_drop16.elapsed().as_secs_f64() * 1000.0;
    unsafe { avocet_map_drop_v1(map16) };

    // 3. String key (20-byte keys, 100k lookups)
    let str_n = 100_000u64;
    let mut smap = std::ptr::null_mut();
    assert_eq!(
        unsafe { avocet_map_new_v1(MapKeyKind::String as u32, &desc8, &mut smap) },
        0
    );
    let mut keys = Vec::with_capacity(str_n as usize);
    for i in 0..str_n {
        let text = format!("map_key_20b_{i:08}");
        let insert_k = new_str(&text);
        let lookup_k = new_str(&text);
        let mut v = i;
        assert_eq!(
            unsafe {
                avocet_map_insert_owned_v1(smap, insert_k as u64, (&mut v as *mut u64).cast())
            },
            0
        );
        keys.push((lookup_k, text));
    }
    let alloc_before = alloc_calls();
    let t_sget = Instant::now();
    let mut ssum = 0u64;
    for (k, _) in &keys {
        let _ = unsafe {
            avocet_map_get_owned_v1(smap, *k as u64, (&mut out8 as *mut u64).cast(), &mut found)
        };
        ssum = ssum.wrapping_add(out8);
    }
    let sget_ns = t_sget.elapsed().as_nanos() as f64 / str_n as f64;
    let sget_allocs = alloc_calls() - alloc_before;
    black_box(ssum);

    let alloc_before = alloc_calls();
    let t_sbor = Instant::now();
    let mut ptr = std::ptr::null();
    let mut bsum = 0u64;
    for (_, text) in &keys {
        let _ = unsafe {
            avocet_map_lookup_borrowed_v1(
                smap,
                0,
                text.as_ptr(),
                text.len() as u64,
                &mut ptr,
                &mut found,
            )
        };
        bsum = bsum.wrapping_add(unsafe { ptr.cast::<u64>().read() });
    }
    let sbor_ns = t_sbor.elapsed().as_nanos() as f64 / str_n as f64;
    let sbor_allocs = alloc_calls() - alloc_before;
    black_box(bsum);

    let alloc_before = alloc_calls();
    let t_scont = Instant::now();
    let mut csum = 0i64;
    for (k, _) in &keys {
        csum += unsafe { avocet_map_contains_v1(smap, *k as u64) };
    }
    let scont_ns = t_scont.elapsed().as_nanos() as f64 / str_n as f64;
    let scont_allocs = alloc_calls() - alloc_before;
    black_box(csum);

    for (k, _) in keys {
        unsafe { avocet_str_drop(k) };
    }
    unsafe { avocet_map_drop_v1(smap) };

    println!(
        "=== 0.1.5-w4 S3 Release Measurement (n={n}) ===\n\
         Inline8  (16B entry): cap={cap8}, live={live8}B ({:.2} B/entry), insert={ins8_ns:.2}ns, get={get8_ns:.2}ns, copy={cow8_ms:.2}ms, drop={drop8_ms:.2}ms\n\
         Inline16 (24B entry): cap={cap16}, live={live16}B ({:.2} B/entry), insert={ins16_ns:.2}ns, get={get16_ns:.2}ns, copy={cow16_ms:.2}ms, drop={drop16_ms:.2}ms\n\
         String 20B (100k):    get={sget_ns:.2}ns (allocs={sget_allocs}), borrowed={sbor_ns:.2}ns (allocs={sbor_allocs}), contains={scont_ns:.2}ns (allocs={scont_allocs})",
        live8 as f64 / n as f64,
        live16 as f64 / n as f64
    );
    assert_eq!((sget_allocs, sbor_allocs, scont_allocs), (0, 0, 0));
}

#[test]
#[ignore = "speed test: run tools/run-local-tests.py --speed"]
fn measure_perf5_memory_and_alloc_breakdown() {
    let mut rows = Vec::new();

    // Helper: measure scalar-keyed Map separating Avocet heap allocations from Rust HashMap
    // bucket / backing allocations.
    let mut measure_scalar = |name: &str,
                              policy: &str,
                              entry_bytes: usize,
                              size: usize,
                              align: usize,
                              n: usize| {
        reset_alloc_stats();
        let g_allocs0 = alloc_calls();
        let g_live0 = live_bytes();
        let desc = ValueDescriptorV1::trivial(size, align);
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &desc, &mut map) },
            0
        );
        for i in 0..n as u64 {
            let mut buf = encode_value(size, i);
            assert_eq!(
                unsafe { avocet_map_insert_owned_v1(map, i, buf.0.as_mut_ptr()) },
                0
            );
        }
        let avo = alloc_stats();
        let total_allocs = alloc_calls() - g_allocs0;
        let total_live = (live_bytes() - g_live0).max(0) as usize;
        let cap = unsafe { map_table_capacity(map) };
        let bucket_allocs = total_allocs.saturating_sub(avo.alloc_count as usize);
        let bucket_live = total_live.saturating_sub(avo.live_bytes as usize);
        unsafe { avocet_map_drop_v1(map) };

        rows.push(format!(
            "\"{name}\":{{\"policy\":\"{policy}\",\"len\":{n},\"capacity\":{cap},\"load_factor\":{:.4},\
            \"entry_bytes\":{entry_bytes},\"avocet_allocs\":{},\"avocet_live_bytes\":{},\
            \"bucket_allocs\":{bucket_allocs},\"bucket_live_bytes\":{bucket_live},\
            \"total_live_bytes\":{total_live},\"total_bytes_per_entry\":{:.2}}}",
            n as f64 / cap as f64,
            avo.alloc_count,
            avo.live_bytes,
            total_live as f64 / n as f64,
        ));
        // For trivial <=16B values, only the single NativeMap object uses the Avocet heap!
        if size <= 16 && align <= 8 {
            assert_eq!(
                avo.alloc_count, 1,
                "{name}: zero per-value Avocet allocations"
            );
        }
    };

    measure_scalar("i64_100k", "Inline8", 16, 8, 8, 100_000);
    measure_scalar("i64_1m", "Inline8", 16, 8, 8, 1_000_000);
    measure_scalar("id16_100k", "Inline16", 24, 16, 8, 100_000);
    measure_scalar("id16_1m", "Inline16", 24, 16, 8, 1_000_000);
    measure_scalar("unit_100k", "ZeroSized", 8, 0, 1, 100_000);
    measure_scalar("indirect32_100k", "Indirect", 16, 32, 16, 100_000);

    // String-keyed 20B keys, 100k entries + verify 0 allocations on get/contains/remove.
    {
        let n = 100_000usize;
        let key_texts: Vec<String> = (0..n).map(|i| format!("map_key_20b_{i:08}")).collect();
        let lookup_keys: Vec<*mut u8> = key_texts.iter().map(|s| new_str(s)).collect();

        reset_alloc_stats();
        let g_allocs0 = alloc_calls();
        let g_live0 = live_bytes();
        let desc = ValueDescriptorV1::trivial(8, 8);
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::String as u32, &desc, &mut map) },
            0
        );
        for (i, text) in key_texts.iter().enumerate() {
            let k = new_str(text);
            let mut v = i as u64;
            assert_eq!(
                unsafe { avocet_map_insert_owned_v1(map, k as u64, (&mut v as *mut u64).cast()) },
                0
            );
        }
        let avo = alloc_stats();
        let total_allocs = alloc_calls() - g_allocs0;
        let total_live = (live_bytes() - g_live0).max(0) as usize;
        let cap = unsafe { map_table_capacity(map) };
        let bucket_allocs = total_allocs.saturating_sub(avo.alloc_count as usize);
        let bucket_live = total_live.saturating_sub(avo.live_bytes as usize);

        // Verify zero temporary allocations on string-key get, contains, and remove.
        let mut out = 0u64;
        let mut found = 0u8;
        let a_get0 = alloc_calls();
        for &k in &lookup_keys {
            assert_eq!(
                unsafe {
                    avocet_map_get_owned_v1(
                        map,
                        k as u64,
                        (&mut out as *mut u64).cast(),
                        &mut found,
                    )
                },
                0
            );
            assert_eq!(found, 1);
        }
        let get_allocs = alloc_calls() - a_get0;

        let a_cont0 = alloc_calls();
        for &k in &lookup_keys {
            assert_eq!(unsafe { avocet_map_contains_v1(map, k as u64) }, 1);
        }
        let contains_allocs = alloc_calls() - a_cont0;

        let a_rem0 = alloc_calls();
        for &k in &lookup_keys {
            assert_eq!(
                unsafe {
                    avocet_map_remove_owned_v1(
                        map,
                        k as u64,
                        (&mut out as *mut u64).cast(),
                        &mut found,
                    )
                },
                0
            );
            assert_eq!(found, 1);
        }
        let remove_allocs = alloc_calls() - a_rem0;
        assert_eq!((get_allocs, contains_allocs, remove_allocs), (0, 0, 0));

        unsafe { avocet_map_drop_v1(map) };
        for k in lookup_keys {
            unsafe { avocet_str_drop(k) };
        }

        rows.push(format!(
            "\"str20_i64_100k\":{{\"policy\":\"Inline8\",\"len\":{n},\"capacity\":{cap},\"load_factor\":{:.4},\
            \"entry_bytes\":24,\"avocet_allocs\":{},\"avocet_live_bytes\":{},\
            \"bucket_allocs\":{bucket_allocs},\"bucket_live_bytes\":{bucket_live},\
            \"total_live_bytes\":{total_live},\"total_bytes_per_entry\":{:.2},\
            \"lookup_get_allocs\":{get_allocs},\"lookup_contains_allocs\":{contains_allocs},\"lookup_remove_allocs\":{remove_allocs}}}",
            n as f64 / cap as f64,
            avo.alloc_count,
            avo.live_bytes,
            total_live as f64 / n as f64,
        ));
    }

    println!(
        "AVOCET_PERF5_MEMORY_JSON {{\"entry_sizes\":{{\"scalar_zst\":8,\"scalar_inline8\":16,\"scalar_inline16\":24,\"scalar_indirect\":16,\"string_zst\":16,\"string_inline8\":24,\"string_inline16\":32,\"string_indirect\":24}},\"workloads\":{{{}}}}}",
        rows.join(",")
    );
}
