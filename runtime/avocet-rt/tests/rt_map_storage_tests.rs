//! Integration tests for `NativeMap` storage efficiency, zero-allocation string key lookups,
//! `Inline8` vs `Inline16` memory/throughput measurements, and `proptest` reference-model checks.

#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

use avocet_rt::{
    MapKeyKind, ValueDescriptorV1, avocet_dup, avocet_map_contains_v1, avocet_map_copy_v1,
    avocet_map_cow_owned_v1, avocet_map_drop_v1, avocet_map_get_owned_v1,
    avocet_map_insert_owned_v1, avocet_map_len, avocet_map_lookup_borrowed_v1, avocet_map_new_v1,
    avocet_map_remove_owned_v1, avocet_str_drop, avocet_str_new, map_table_capacity,
};
use proptest::prelude::*;

struct CountingAllocator;

static ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
static DEALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
static LIVE_BYTES: AtomicIsize = AtomicIsize::new(0);
static GLOBAL_ALLOC_LOCK: Mutex<()> = Mutex::new(());

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
            LIVE_BYTES.fetch_add(layout.size() as isize, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
        LIVE_BYTES.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let next = unsafe { System.realloc(ptr, layout, new_size) };
        if !next.is_null() {
            ALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
            DEALLOC_CALLS.fetch_add(1, Ordering::Relaxed);
            LIVE_BYTES.fetch_add(new_size as isize - layout.size() as isize, Ordering::Relaxed);
        }
        next
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

fn alloc_calls() -> usize {
    ALLOC_CALLS.load(Ordering::SeqCst)
}

fn live_bytes() -> isize {
    LIVE_BYTES.load(Ordering::SeqCst)
}

fn new_str(s: &str) -> *mut u8 {
    unsafe { avocet_str_new(s.as_ptr(), s.len()) }
}

#[test]
fn string_key_get_contains_remove_and_duplicate_replace_make_zero_allocations() {
    let _guard = GLOBAL_ALLOC_LOCK.lock().unwrap();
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
            avocet_map_insert_owned_v1(
                map,
                dup_key as u64,
                (&mut replacement as *mut u64).cast(),
            )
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

#[test]
fn inline8_reduces_live_bytes_per_entry_below_50_percent_of_legacy_baseline() {
    let _guard = GLOBAL_ALLOC_LOCK.lock().unwrap();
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

static PROP_LIVE: AtomicIsize = AtomicIsize::new(0);
static PROP_SIZE: AtomicUsize = AtomicUsize::new(8);
static PROP_FAIL_AT: AtomicUsize = AtomicUsize::new(usize::MAX);

unsafe extern "C" fn prop_clone(dst: *mut u8, src: *const u8) -> i32 {
    let remaining = PROP_FAIL_AT.fetch_sub(1, Ordering::SeqCst);
    if remaining == 0 {
        PROP_FAIL_AT.store(usize::MAX, Ordering::SeqCst);
        return 3;
    }
    let size = PROP_SIZE.load(Ordering::SeqCst);
    if size != 0 {
        unsafe { std::ptr::copy_nonoverlapping(src, dst, size) };
    }
    PROP_LIVE.fetch_add(1, Ordering::SeqCst);
    0
}

unsafe extern "C" fn prop_drop(_slot: *mut u8) {
    PROP_LIVE.fetch_sub(1, Ordering::SeqCst);
}

#[derive(Clone, Debug)]
enum MapOp {
    Insert { target: usize, key: u8, val: u64 },
    Get { target: usize, key: u8 },
    Contains { target: usize, key: u8 },
    Remove { target: usize, key: u8 },
    Snapshot { target: usize },
    DropSnapshot { target: usize },
    FailCopy { target: usize, fail_after: u8 },
}

fn op_strategy() -> impl Strategy<Value = MapOp> {
    prop_oneof![
        (0usize..4, 0u8..8, any::<u64>()).prop_map(|(target, key, val)| MapOp::Insert {
            target,
            key,
            val
        }),
        (0usize..4, 0u8..8).prop_map(|(target, key)| MapOp::Get { target, key }),
        (0usize..4, 0u8..8).prop_map(|(target, key)| MapOp::Contains { target, key }),
        (0usize..4, 0u8..8).prop_map(|(target, key)| MapOp::Remove { target, key }),
        (0usize..4).prop_map(|target| MapOp::Snapshot { target }),
        (0usize..4).prop_map(|target| MapOp::DropSnapshot { target }),
        (0usize..4, 0u8..4).prop_map(|(target, fail_after)| MapOp::FailCopy {
            target,
            fail_after
        }),
    ]
}

#[repr(align(16))]
#[derive(Clone, Copy)]
struct AlignedBuf([u8; 32]);

fn encode_value(size: usize, val: u64) -> AlignedBuf {
    let mut buf = AlignedBuf([0u8; 32]);
    for i in 0..size {
        buf.0[i] = val.wrapping_add((i as u64).wrapping_mul(31)) as u8;
    }
    buf
}

fn decode_value_matches(size: usize, buf: &AlignedBuf, expected: u64) -> bool {
    let want = encode_value(size, expected);
    buf.0[..size] == want.0[..size]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn map_operations_match_reference_model_across_all_storage_policies(
        use_string_key in any::<bool>(),
        layout_idx in 0usize..8,
        tracked in any::<bool>(),
        ops in prop::collection::vec(op_strategy(), 1..64),
    ) {
        let _guard = GLOBAL_ALLOC_LOCK.lock().unwrap();
        let layouts = [
            (0usize, 1usize),
            (1, 1),
            (2, 2),
            (4, 4),
            (8, 8),
            (12, 8),
            (16, 8),
            (32, 16),
        ];
        let (size, align) = layouts[layout_idx];
        let tracked = tracked && size > 0;
        PROP_LIVE.store(0, Ordering::SeqCst);
        PROP_SIZE.store(size, Ordering::SeqCst);
        PROP_FAIL_AT.store(usize::MAX, Ordering::SeqCst);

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
                        PROP_LIVE.fetch_add(1, Ordering::SeqCst);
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
                            PROP_FAIL_AT.store(limit, Ordering::SeqCst);
                            let mut copy = std::ptr::dangling_mut::<u8>();
                            let status = unsafe { avocet_map_copy_v1(maps[idx].0, &mut copy) };
                            PROP_FAIL_AT.store(usize::MAX, Ordering::SeqCst);
                            prop_assert_eq!(status, 3);
                            prop_assert_eq!(copy, std::ptr::dangling_mut::<u8>());
                        }
                    }
                }
            }
        }

        for (ptr, _) in maps {
            unsafe { avocet_map_drop_v1(ptr) };
        }
        if tracked {
            prop_assert_eq!(PROP_LIVE.load(Ordering::SeqCst), 0);
        }
    }
}

#[test]
#[ignore = "release measurement benchmark for 0.1.5-w4"]
fn measure_1m_memory_and_inline8_vs_inline16_throughput() {
    use std::hint::black_box;
    use std::time::Instant;

    let _guard = GLOBAL_ALLOC_LOCK.lock().unwrap();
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
        let _ = unsafe {
            avocet_map_get_owned_v1(map8, i, (&mut out8 as *mut u64).cast(), &mut found)
        };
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
        let _ = unsafe {
            avocet_map_get_owned_v1(map16, i, out16.as_mut_ptr().cast(), &mut found)
        };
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
            unsafe { avocet_map_insert_owned_v1(smap, insert_k as u64, (&mut v as *mut u64).cast()) },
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
