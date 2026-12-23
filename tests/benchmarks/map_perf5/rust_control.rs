//! Rust `std::collections::HashMap` control for PERF-5 (`0.1.5-w8`).
//!
//! Uses the exact same `std::collections::HashMap` (default `RandomState` SipHash-1-3 and
//! default `HashMap::new()` capacity growth) and identical inputs/checksums as the Avocet
//! PERF-5 benchmarks in `tests/benchmarks/map_perf5/`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::HashMap;
use std::hint::black_box;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::time::Instant;

struct CountingAllocator;

static ALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
static DEALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);
static LIVE_BYTES: AtomicIsize = AtomicIsize::new(0);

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

fn run_scalar_insert(size: i64) {
    let op_start = Instant::now();
    let mut values: HashMap<i64, i64> = HashMap::new();
    for i in 0..size {
        values.insert(i * 7919 % 1_000_003, i);
    }
    let op_ns = op_start.elapsed().as_nanos();
    let checksum = values.len() as i64
        + values[&0]
        + values[&((size - 1) * 7919 % 1_000_003)];
    println!("0\n{op_ns}\n{}", black_box(checksum));
}

fn run_scalar_lookup(size: i64, rounds: i64) {
    let prep_start = Instant::now();
    let mut values: HashMap<i64, i64> = HashMap::new();
    for i in 0..size {
        values.insert(i * 7919 % 1_000_003, i);
    }
    let prep_ns = prep_start.elapsed().as_nanos();
    let op_start = Instant::now();
    let mut checksum = 0i64;
    for _ in 0..rounds {
        for i in 0..size {
            checksum += values[&(i * 7919 % 1_000_003)];
        }
    }
    let op_ns = op_start.elapsed().as_nanos();
    println!("{prep_ns}\n{op_ns}\n{}", black_box(checksum));
}

fn run_string_lookup(size: i64, rounds: i64) {
    let prep_start = Instant::now();
    let mut values: HashMap<Box<[u8]>, Rc<str>> = HashMap::new();
    for i in 0..size {
        let k = format!("perf5_str_key_{i}").into_bytes().into_boxed_slice();
        let v: Rc<str> = Rc::from(format!("val_{i}"));
        values.insert(k, v);
    }
    let keys: Vec<Box<[u8]>> = (0..size)
        .map(|i| format!("perf5_str_key_{i}").into_bytes().into_boxed_slice())
        .collect();
    let prep_ns = prep_start.elapsed().as_nanos();
    let op_start = Instant::now();
    let mut checksum = 0i64;
    for _ in 0..rounds {
        for k in &keys {
            let v = Rc::clone(&values[k.as_ref()]);
            checksum += v.len() as i64;
        }
    }
    let op_ns = op_start.elapsed().as_nanos();
    println!("{prep_ns}\n{op_ns}\n{}", black_box(checksum));
}

struct Rec {
    id: i64,
    tag: i64,
    label: Rc<str>,
}

fn run_record_insert(size: i64) {
    let prep_start = Instant::now();
    let labels: Vec<Rc<str>> = (0..64)
        .map(|i| Rc::from(format!("record_label_{i}")))
        .collect();
    let prep_ns = prep_start.elapsed().as_nanos();
    let op_start = Instant::now();
    let mut values: HashMap<i64, Rc<Rec>> = HashMap::new();
    for i in 0..size {
        values.insert(
            i * 7919 % 1_000_003,
            Rc::new(Rec {
                id: i,
                tag: i * 3,
                label: Rc::clone(&labels[(i % 64) as usize]),
            }),
        );
    }
    let op_ns = op_start.elapsed().as_nanos();
    let first = &values[&0];
    let last = &values[&((size - 1) * 7919 % 1_000_003)];
    let checksum = values.len() as i64 + first.tag + last.id + last.label.len() as i64;
    println!("{prep_ns}\n{op_ns}\n{}", black_box(checksum));
}

fn run_optional_lookup(size: i64, rounds: i64) {
    let prep_start = Instant::now();
    let id1 = (1u64, 1u64);
    let id2 = (2u64, 1u64);
    let mut tagged: HashMap<i64, Option<Rc<str>>> = HashMap::new();
    let mut niche: HashMap<i64, Option<(u64, u64)>> = HashMap::new();
    let opt_str: Rc<str> = Rc::from("opt_value");
    for i in 0..size {
        let k = i * 7919 % 1_000_003;
        if i % 2 == 0 {
            tagged.insert(k, Some(Rc::clone(&opt_str)));
        } else {
            tagged.insert(k, None);
        }
        if i % 4 == 0 {
            niche.insert(k, Some(id1));
        } else if i % 4 == 2 {
            niche.insert(k, Some(id2));
        } else {
            niche.insert(k, None);
        }
    }
    let prep_ns = prep_start.elapsed().as_nanos();
    let op_start = Instant::now();
    let mut checksum = 0i64;
    for _ in 0..rounds {
        for i in 0..size {
            let k = i * 7919 % 1_000_003;
            match tagged[&k].as_ref() {
                Some(s) => checksum += s.len() as i64,
                None => checksum += 1,
            }
            match niche[&k] {
                Some(id) => checksum += if id == id1 { 3 } else { 2 },
                None => checksum += 1,
            }
        }
    }
    let op_ns = op_start.elapsed().as_nanos();
    println!("{prep_ns}\n{op_ns}\n{}", black_box(checksum));
}

fn run_cow_clone(size: i64, rounds: i64) {
    let prep_start = Instant::now();
    let mut base_i64: HashMap<i64, i64> = HashMap::new();
    let mut base_str: HashMap<i64, Rc<str>> = HashMap::new();
    let shared: Rc<str> = Rc::from("shared_entry");
    let mutated: Rc<str> = Rc::from("mutated_entry");
    for i in 0..size {
        let k = i * 7919 % 1_000_003;
        base_i64.insert(k, i);
        base_str.insert(k, Rc::clone(&shared));
    }
    let prep_ns = prep_start.elapsed().as_nanos();
    let op_start = Instant::now();
    let mut checksum = 0i64;
    for r in 0..rounds {
        let mut c1 = base_i64.clone();
        c1.insert(0, r);
        checksum += c1.len() as i64 + c1[&0];

        let mut c2 = base_str.clone();
        c2.insert(0, Rc::clone(&mutated));
        checksum += c2.len() as i64 + c2[&0].len() as i64;
    }
    let op_ns = op_start.elapsed().as_nanos();
    println!("{prep_ns}\n{op_ns}\n{}", black_box(checksum));
}

fn run_nested_drop(outer: i64, inner: i64) {
    let prep_start = Instant::now();
    let mut root: HashMap<i64, HashMap<i64, String>> = HashMap::new();
    for i in 0..outer {
        let mut child: HashMap<i64, String> = HashMap::new();
        for j in 0..inner {
            child.insert(j, format!("leaf_{j}"));
        }
        root.insert(i, child);
    }
    let checksum = root.len() as i64 * inner;
    let prep_ns = prep_start.elapsed().as_nanos();
    let op_start = Instant::now();
    drop(root);
    let op_ns = op_start.elapsed().as_nanos();
    println!("{prep_ns}\n{op_ns}\n{}", black_box(checksum));
}

fn run_memory_usage() {
    let measure_i64 = |n: usize| {
        let b0 = LIVE_BYTES.load(Ordering::SeqCst);
        let a0 = ALLOC_CALLS.load(Ordering::SeqCst);
        let mut m: HashMap<u64, u64> = HashMap::new();
        for i in 0..n as u64 {
            m.insert(i, i);
        }
        let live = (LIVE_BYTES.load(Ordering::SeqCst) - b0) as usize;
        let allocs = ALLOC_CALLS.load(Ordering::SeqCst) - a0;
        let cap = m.capacity();
        let entry_bytes = std::mem::size_of::<(u64, u64)>();
        drop(m);
        (n, cap, entry_bytes, live, allocs)
    };
    let measure_id = |n: usize| {
        let b0 = LIVE_BYTES.load(Ordering::SeqCst);
        let a0 = ALLOC_CALLS.load(Ordering::SeqCst);
        let mut m: HashMap<u64, [u64; 2]> = HashMap::new();
        for i in 0..n as u64 {
            m.insert(i, [i, i ^ 0x55AA]);
        }
        let live = (LIVE_BYTES.load(Ordering::SeqCst) - b0) as usize;
        let allocs = ALLOC_CALLS.load(Ordering::SeqCst) - a0;
        let cap = m.capacity();
        let entry_bytes = std::mem::size_of::<(u64, [u64; 2])>();
        drop(m);
        (n, cap, entry_bytes, live, allocs)
    };
    let measure_str = |n: usize| {
        let b0 = LIVE_BYTES.load(Ordering::SeqCst);
        let a0 = ALLOC_CALLS.load(Ordering::SeqCst);
        let mut m: HashMap<Box<[u8]>, u64> = HashMap::new();
        for i in 0..n as u64 {
            let k = format!("map_key_20b_{i:08}").into_bytes().into_boxed_slice();
            m.insert(k, i);
        }
        let live = (LIVE_BYTES.load(Ordering::SeqCst) - b0) as usize;
        let allocs = ALLOC_CALLS.load(Ordering::SeqCst) - a0;
        let cap = m.capacity();
        let entry_bytes = std::mem::size_of::<(Box<[u8]>, u64)>();
        drop(m);
        (n, cap, entry_bytes, live, allocs)
    };

    let mut rows = Vec::new();
    for (label, (n, cap, eb, live, allocs)) in [
        ("rust_i64_100k", measure_i64(100_000)),
        ("rust_i64_1m", measure_i64(1_000_000)),
        ("rust_id16_100k", measure_id(100_000)),
        ("rust_id16_1m", measure_id(1_000_000)),
        ("rust_str20_100k", measure_str(100_000)),
    ] {
        rows.push(format!(
            "\"{label}\":{{\"len\":{n},\"capacity\":{cap},\"load_factor\":{:.4},\"entry_bytes\":{eb},\"live_bytes\":{live},\"bytes_per_entry\":{:.2},\"bucket_allocs\":{allocs}}}",
            n as f64 / cap as f64,
            live as f64 / n as f64,
        ));
    }
    println!("{{{}}}", rows.join(","));
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("");
    let p1: i64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
    let p2: i64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1);
    match mode {
        "map_scalar_insert" => run_scalar_insert(p1),
        "map_scalar_lookup" => run_scalar_lookup(p1, p2),
        "map_string_lookup" => run_string_lookup(p1, p2),
        "map_record_insert" => run_record_insert(p1),
        "map_optional_lookup" => run_optional_lookup(p1, p2),
        "map_cow_clone" => run_cow_clone(p1, p2),
        "map_nested_drop" => run_nested_drop(p1, p2),
        "map_memory_usage" => run_memory_usage(),
        _ => {
            eprintln!("unknown mode '{mode}'");
            std::process::exit(2);
        }
    }
}
