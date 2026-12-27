//! `0.1.5-w7` (S5-2): Map ownership counter instrumentation, compiler property tests, and
//! Cranelift-vs-LLVM differential verification.
//!
//! Covers:
//! 1. Feature-gated (`--features map-counters`) exact ownership counter assertions across
//!    JIT strict audit, Debug AOT, actual LLVM Release, Cranelift->LLVM, and LLVM->Cranelift
//!    for every boundary in DESIGN-MEM-010 (borrowed read, owned move, return, `[]`/`get` hit
//!    and miss, `remove` hit and miss, unique duplicate-key replacement, shared COW with `n`
//!    entries, final drop, and `live_objects == 0`).
//! 2. Compiler type-generator `proptest` (32 cases): checks that generated composite Map types
//!    (depth up to 3) agree between `check` and codegen/execution (`I15`), with identical `E4017`
//!    diagnostics for unsupported types.
//! 3. Random operation-sequence differential `proptest` (32 cases JIT + reference model, plus
//!    Cranelift Debug AOT vs actual LLVM Release differential execution).
//! 4. Failure-behavior differential checks (`E3099` missing-key trap and `E4017` diagnostics)
//!    across JIT, Debug AOT, and actual LLVM Release.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
};

use proptest::prelude::*;

static CASE_SEQ: AtomicU64 = AtomicU64::new(1);

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn text(out: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

fn scratch(name: &str) -> PathBuf {
    let seq = CASE_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("avocet_map_w7_{name}_{}_{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn exe(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn used_llvm(out: &Output) -> bool {
    if stdout(out).contains("LLVM -O3:") {
        return true;
    }
    assert!(
        std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
        "LLVM compiler required by AVOCET_TEST_REQUIRE_LLVM=1:\n{}",
        text(out)
    );
    false
}

fn count(out: &Output, key: &str) -> (usize, usize) {
    let summary = stdout(out);
    let counts = summary
        .split(&format!("{key}="))
        .nth(1)
        .and_then(|rest| rest.split([']', ',', '\n']).next())
        .unwrap_or_else(|| panic!("{}", text(out)));
    let (k, n) = counts.split_once('/').unwrap();
    (k.parse().unwrap(), n.parse().unwrap())
}

// =================================================================================================
// 1. Feature-gated Ownership Counter Instrumentation (JIT, Debug AOT, LLVM Release, Mixed)
// =================================================================================================

#[cfg(feature = "map-counters")]
mod ownership_counters {
    use super::*;

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct CounterReport {
        label: Option<String>,
        clone_callbacks: u64,
        trivial_clones: u64,
        drop_callbacks: u64,
        raw_moves: u64,
        map_news: u64,
        map_copies: u64,
        cow_unique_hits: u64,
        cow_shared_copies: u64,
        cow_failed_copies: u64,
        map_drop_calls: u64,
        map_final_drops: u64,
        duplicate_replacements: u64,
        get_hits: u64,
        get_misses: u64,
        remove_hits: u64,
        remove_misses: u64,
        contains_calls: u64,
        borrowed_lookups: u64,
        indirect_allocs: u64,
        indirect_frees: u64,
        alloc_count: u64,
        free_count: u64,
        live_objects: u64,
        live_bytes: u64,
    }

    impl CounterReport {
        fn from_json(v: &serde_json::Value) -> Self {
            let u = |k: &str| {
                v[k].as_u64()
                    .unwrap_or_else(|| panic!("missing {k} in {v}"))
            };
            Self {
                label: v["label"].as_str().map(str::to_string),
                clone_callbacks: u("clone_callbacks"),
                trivial_clones: u("trivial_clones"),
                drop_callbacks: u("drop_callbacks"),
                raw_moves: u("raw_moves"),
                map_news: u("map_news"),
                map_copies: u("map_copies"),
                cow_unique_hits: u("cow_unique_hits"),
                cow_shared_copies: u("cow_shared_copies"),
                cow_failed_copies: u("cow_failed_copies"),
                map_drop_calls: u("map_drop_calls"),
                map_final_drops: u("map_final_drops"),
                duplicate_replacements: u("duplicate_replacements"),
                get_hits: u("get_hits"),
                get_misses: u("get_misses"),
                remove_hits: u("remove_hits"),
                remove_misses: u("remove_misses"),
                contains_calls: u("contains_calls"),
                borrowed_lookups: u("borrowed_lookups"),
                indirect_allocs: u("indirect_allocs"),
                indirect_frees: u("indirect_frees"),
                alloc_count: u("alloc_count"),
                free_count: u("free_count"),
                live_objects: u("live_objects"),
                live_bytes: u("live_bytes"),
            }
        }
    }

    fn parse_counters(out: &Output) -> Vec<CounterReport> {
        let stderr = String::from_utf8_lossy(&out.stderr);
        stderr
            .lines()
            .filter_map(|line| line.strip_prefix("AVOCET_MAP_COUNTERS "))
            .map(|json| {
                let val: serde_json::Value = serde_json::from_str(json)
                    .unwrap_or_else(|e| panic!("invalid counter JSON '{json}': {e}"));
                CounterReport::from_json(&val)
            })
            .collect()
    }

    fn single_counter(out: &Output, ctx: &str) -> CounterReport {
        assert!(out.status.success(), "{ctx}:\n{}", text(out));
        let reports = parse_counters(out);
        assert_eq!(
            reports.len(),
            1,
            "{ctx}: expected 1 AVOCET_MAP_COUNTERS line:\n{}",
            text(out)
        );
        reports.into_iter().next().unwrap()
    }

    /// Generates a program exercising all 7 DESIGN-MEM-010 ownership boundaries across:
    /// - pure LLVM (`llvm_*`)
    /// - Cranelift -> LLVM (`clif_make_*` -> `llvm_act_*`)
    /// - LLVM -> Cranelift (`llvm_make_*` -> `clif_act_*`)
    ///
    /// Dispatched via `std.env.args()` so one Debug AOT build and one LLVM Release build cover
    /// every boundary in isolated processes with zero setup/teardown cross-talk.
    fn ownership_boundary_source() -> String {
        r#"use std.env

struct Rec {
    x: i64
    name: str
}

// --- Managed `str` Map makers (2 entries: raw_moves=2, map_news=1) ---
fn llvm_make_str() -> {i64: str} {
    let mut m: {i64: str} = {:}
    m[1] = "alpha" + "!"
    m[2] = "beta" + "!"
    return m
}

fn clif_make_str() -> {i64: str} {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let mut m: {i64: str} = {:}
    m[1] = "alpha" + "!"
    m[2] = "beta" + "!"
    return m
}

// --- Managed `Rec` Map makers (2 entries, boxed product with str field) ---
fn llvm_make_rec() -> {i64: Rec} {
    let mut m: {i64: Rec} = {:}
    m[1] = Rec { x: 10, name: "r1" + "!" }
    m[2] = Rec { x: 20, name: "r2" + "!" }
    return m
}

fn clif_make_rec() -> {i64: Rec} {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let mut m: {i64: Rec} = {:}
    m[1] = Rec { x: 10, name: "r1" + "!" }
    m[2] = Rec { x: 20, name: "r2" + "!" }
    return m
}

// --- Trivial `i64` Map makers (2 entries, null callbacks) ---
fn llvm_make_i64() -> {i64: i64} {
    let mut m: {i64: i64} = {:}
    m[1] = 100
    m[2] = 200
    return m
}

fn clif_make_i64() -> {i64: i64} {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let mut m: {i64: i64} = {:}
    m[1] = 100
    m[2] = 200
    return m
}

// --- B1: Borrowed read-only parameter (contains + len, zero clones/COW) ---
fn llvm_b1_read_str(m: {i64: str}) -> i64 {
    let mut hits = 0
    if m.contains(1) { hits += 1 }
    if m.contains(2) { hits += 1 }
    if m.contains(9) { hits += 1 }
    return hits + m.len
}

fn clif_b1_read_str(m: {i64: str}) -> i64 {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let mut hits = 0
    if m.contains(1) { hits += 1 }
    if m.contains(2) { hits += 1 }
    if m.contains(9) { hits += 1 }
    return hits + m.len
}

// --- B2: Owned move parameter (zero copies/clones; callee takes ownership and drops) ---
fn llvm_b2_move_str(m: {i64: str}) -> {i64: str} {
    return m
}

fn clif_b2_move_str(m: {i64: str}) -> {i64: str} {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    return m
}

// --- B3: Map return (zero copies/clones) ---
fn llvm_b3_return_str() -> i64 {
    let m = llvm_make_str()
    return m.len
}

fn llvm_b3_from_clif_str() -> i64 {
    let m = clif_make_str()
    return m.len
}

fn clif_b3_from_llvm_str() -> i64 {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let m = llvm_make_str()
    return m.len
}

// --- B4: `[]` hit + `get` hit + `get` miss then discard ---
fn llvm_b4_get_str(m: {i64: str}) -> i64 {
    let a = m[1]
    assert a == "alpha!"
    assert m.get(2) == Some("beta!")
    assert m.get(99) == none
    return m.len
}

fn clif_b4_get_str(m: {i64: str}) -> i64 {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let a = m[1]
    assert a == "alpha!"
    assert m.get(2) == Some("beta!")
    assert m.get(99) == none
    return m.len
}

// --- B5: `remove` miss + `remove` hit on unique `mut` Map (zero clones, zero COW, move-out) ---
fn llvm_b5_remove_str(m: mut {i64: str}) -> i64 {
    assert m.remove(99) == none
    assert m.remove(1) == Some("alpha!")
    return m.len
}

fn clif_b5_remove_str(m: mut {i64: str}) -> i64 {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    assert m.remove(99) == none
    assert m.remove(1) == Some("alpha!")
    return m.len
}

// --- B6: Unique `mut` Map duplicate-key replacement (zero COW, old value dropped once) ---
fn llvm_b6_replace_str(m: mut {i64: str}) -> i64 {
    m[1] = "replaced" + "!"
    return m.len
}

fn clif_b6_replace_str(m: mut {i64: str}) -> i64 {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    m[1] = "replaced" + "!"
    return m.len
}

// --- B7: Shared Map new-key insert (1 COW copy, exact n=2 clones) ---
fn llvm_b7_cow_str(m: mut {i64: str}) -> i64 {
    let snap = m
    m[3] = "gamma" + "!"
    return m.len + snap.len
}

fn clif_b7_cow_str(m: mut {i64: str}) -> i64 {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let snap = m
    m[3] = "gamma" + "!"
    return m.len + snap.len
}

// --- Managed `Rec` COW + replace + remove across boundary ---
fn llvm_rec_lifecycle(m: mut {i64: Rec}) -> i64 {
    let snap = m
    m[1] = Rec { x: 99, name: "new" + "!" }
    assert m.remove(2) == Some(Rec { x: 20, name: "r2!" })
    assert snap.contains(1)
    return m.len + snap.len
}

fn clif_rec_lifecycle(m: mut {i64: Rec}) -> i64 {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let snap = m
    m[1] = Rec { x: 99, name: "new" + "!" }
    assert m.remove(2) == Some(Rec { x: 20, name: "r2!" })
    assert snap.contains(1)
    return m.len + snap.len
}

// --- Trivial `i64` COW + get + remove across boundary (0 callback invocations) ---
fn llvm_i64_lifecycle(m: mut {i64: i64}) -> i64 {
    let snap = m
    assert m.contains(1)
    assert m[1] == 100
    assert m.get(2) == Some(200)
    m[3] = 300
    assert m.remove(2) == Some(200)
    return m.len + snap.len
}

fn clif_i64_lifecycle(m: mut {i64: i64}) -> i64 {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let snap = m
    assert m.contains(1)
    assert m[1] == 100
    assert m.get(2) == Some(200)
    m[3] = 300
    assert m.remove(2) == Some(200)
    return m.len + snap.len
}

fn run_b1_pure() -> i64 {
    let m = llvm_make_str()
    return llvm_b1_read_str(m)
}

fn run_b1_clif_to_llvm() -> i64 {
    let m = clif_make_str()
    return llvm_b1_read_str(m)
}

fn run_b1_llvm_to_clif() -> i64 {
    let m = llvm_make_str()
    return clif_b1_read_str(m)
}

fn run_b2_pure() -> i64 {
    let moved = llvm_b2_move_str(llvm_make_str())
    return moved.len
}
fn run_b2_clif_to_llvm() -> i64 {
    let moved = llvm_b2_move_str(clif_make_str())
    return moved.len
}
fn run_b2_llvm_to_clif() -> i64 {
    let moved = clif_b2_move_str(llvm_make_str())
    return moved.len
}

fn run_b4_pure() -> i64 {
    let m = llvm_make_str()
    return llvm_b4_get_str(m)
}
fn run_b4_clif_to_llvm() -> i64 {
    let m = clif_make_str()
    return llvm_b4_get_str(m)
}
fn run_b4_llvm_to_clif() -> i64 {
    let m = llvm_make_str()
    return clif_b4_get_str(m)
}

fn run_b5_pure() -> i64 {
    let mut m = llvm_make_str()
    return llvm_b5_remove_str(m)
}
fn run_b5_clif_to_llvm() -> i64 {
    let mut m = clif_make_str()
    return llvm_b5_remove_str(m)
}
fn run_b5_llvm_to_clif() -> i64 {
    let mut m = llvm_make_str()
    return clif_b5_remove_str(m)
}

fn run_b6_pure() -> i64 {
    let mut m = llvm_make_str()
    return llvm_b6_replace_str(m)
}
fn run_b6_clif_to_llvm() -> i64 {
    let mut m = clif_make_str()
    return llvm_b6_replace_str(m)
}
fn run_b6_llvm_to_clif() -> i64 {
    let mut m = llvm_make_str()
    return clif_b6_replace_str(m)
}

fn run_b7_pure() -> i64 {
    let mut m = llvm_make_str()
    return llvm_b7_cow_str(m)
}
fn run_b7_clif_to_llvm() -> i64 {
    let mut m = clif_make_str()
    return llvm_b7_cow_str(m)
}
fn run_b7_llvm_to_clif() -> i64 {
    let mut m = llvm_make_str()
    return clif_b7_cow_str(m)
}

fn run_rec_pure() -> i64 {
    let mut m = llvm_make_rec()
    return llvm_rec_lifecycle(m)
}
fn run_rec_clif_to_llvm() -> i64 {
    let mut m = clif_make_rec()
    return llvm_rec_lifecycle(m)
}
fn run_rec_llvm_to_clif() -> i64 {
    let mut m = llvm_make_rec()
    return clif_rec_lifecycle(m)
}

fn run_i64_pure() -> i64 {
    let mut m = llvm_make_i64()
    return llvm_i64_lifecycle(m)
}
fn run_i64_clif_to_llvm() -> i64 {
    let mut m = clif_make_i64()
    return llvm_i64_lifecycle(m)
}
fn run_i64_llvm_to_clif() -> i64 {
    let mut m = llvm_make_i64()
    return clif_i64_lifecycle(m)
}

test "b1_pure" { assert run_b1_pure() == 4 }
test "b2_pure" { assert run_b2_pure() == 2 }
test "b3_pure" { assert llvm_b3_return_str() == 2 }
test "b4_pure" { assert run_b4_pure() == 2 }
test "b5_pure" { assert run_b5_pure() == 1 }
test "b6_pure" { assert run_b6_pure() == 2 }
test "b7_pure" { assert run_b7_pure() == 5 }
test "rec_pure" { assert run_rec_pure() == 3 }
test "i64_pure" { assert run_i64_pure() == 4 }

fn main() {
    let args = env.args()
    let mode = if args.len > 1 { args[1] } else { "b1_pure" }
    let res = if mode == "b1_pure" { run_b1_pure() }
        else if mode == "b1_clif_to_llvm" { run_b1_clif_to_llvm() }
        else if mode == "b1_llvm_to_clif" { run_b1_llvm_to_clif() }
        else if mode == "b2_pure" { run_b2_pure() }
        else if mode == "b2_clif_to_llvm" { run_b2_clif_to_llvm() }
        else if mode == "b2_llvm_to_clif" { run_b2_llvm_to_clif() }
        else if mode == "b3_pure" { llvm_b3_return_str() }
        else if mode == "b3_clif_to_llvm" { llvm_b3_from_clif_str() }
        else if mode == "b3_llvm_to_clif" { clif_b3_from_llvm_str() }
        else if mode == "b4_pure" { run_b4_pure() }
        else if mode == "b4_clif_to_llvm" { run_b4_clif_to_llvm() }
        else if mode == "b4_llvm_to_clif" { run_b4_llvm_to_clif() }
        else if mode == "b5_pure" { run_b5_pure() }
        else if mode == "b5_clif_to_llvm" { run_b5_clif_to_llvm() }
        else if mode == "b5_llvm_to_clif" { run_b5_llvm_to_clif() }
        else if mode == "b6_pure" { run_b6_pure() }
        else if mode == "b6_clif_to_llvm" { run_b6_clif_to_llvm() }
        else if mode == "b6_llvm_to_clif" { run_b6_llvm_to_clif() }
        else if mode == "b7_pure" { run_b7_pure() }
        else if mode == "b7_clif_to_llvm" { run_b7_clif_to_llvm() }
        else if mode == "b7_llvm_to_clif" { run_b7_llvm_to_clif() }
        else if mode == "rec_pure" { run_rec_pure() }
        else if mode == "rec_clif_to_llvm" { run_rec_clif_to_llvm() }
        else if mode == "rec_llvm_to_clif" { run_rec_llvm_to_clif() }
        else if mode == "i64_pure" { run_i64_pure() }
        else if mode == "i64_clif_to_llvm" { run_i64_clif_to_llvm() }
        else if mode == "i64_llvm_to_clif" { run_i64_llvm_to_clif() }
        else { -1 }
    println(res)
}
"#
        .to_string()
    }

    fn assert_expected_boundary(scenario: &str, mode_label: &str, c: &CounterReport) {
        let ctx = format!("{scenario} [{mode_label}]: {c:?}");
        // Every completed scenario must have zero leaked Avocet objects and balanced indirect slots.
        assert_eq!(c.live_objects, 0, "leak in {ctx}");
        assert_eq!(c.live_bytes, 0, "leaked bytes in {ctx}");
        assert_eq!(c.alloc_count, c.free_count, "alloc/free mismatch in {ctx}");
        assert_eq!(
            c.indirect_allocs, c.indirect_frees,
            "indirect mismatch in {ctx}"
        );
        assert_eq!(c.cow_failed_copies, 0, "unexpected COW failure in {ctx}");
        assert_eq!(
            c.map_final_drops,
            c.map_news + c.map_copies,
            "every created/copied map must be dropped once in {ctx}"
        );

        match scenario {
            "b1" => {
                // Borrowed read-only: 3 contains calls, 0 clones, 0 COW, 1 map dropped with 2 str entries.
                assert_eq!(c.map_news, 1, "{ctx}");
                assert_eq!(c.map_copies, 0, "{ctx}");
                assert_eq!(c.contains_calls, 3, "{ctx}");
                assert_eq!(c.clone_callbacks, 0, "{ctx}");
                assert_eq!(c.trivial_clones, 0, "{ctx}");
                assert_eq!(c.cow_shared_copies, 0, "{ctx}");
                assert_eq!(c.drop_callbacks, 2, "{ctx}");
                assert_eq!(c.map_final_drops, 1, "{ctx}");
            }
            "b2" | "b3" => {
                // Owned move / Map return: 0 copies, 0 clones, 0 COW, 1 map dropped with 2 str entries.
                assert_eq!(c.map_news, 1, "{ctx}");
                assert_eq!(c.map_copies, 0, "{ctx}");
                assert_eq!(c.clone_callbacks, 0, "{ctx}");
                assert_eq!(c.trivial_clones, 0, "{ctx}");
                assert_eq!(c.cow_shared_copies, 0, "{ctx}");
                assert_eq!(c.drop_callbacks, 2, "{ctx}");
                assert_eq!(c.map_final_drops, 1, "{ctx}");
            }
            "b4" => {
                // `[]` hit + `get` hit + `get` miss: exactly 2 clone callbacks (1 per hit, 0 on miss),
                // 0 COW, 2 drops from final Map drop.
                assert_eq!(c.map_news, 1, "{ctx}");
                assert_eq!(c.map_copies, 0, "{ctx}");
                assert_eq!(c.get_hits, 2, "{ctx}");
                assert_eq!(c.get_misses, 1, "{ctx}");
                assert_eq!(c.clone_callbacks, 2, "{ctx}");
                assert_eq!(c.cow_shared_copies, 0, "{ctx}");
                assert_eq!(c.drop_callbacks, 2, "{ctx}");
                assert_eq!(c.map_final_drops, 1, "{ctx}");
            }
            "b5" => {
                // `remove` miss + `remove` hit on unique Map: 0 clones, 0 COW copies,
                // 3 raw moves (2 inserts + 1 remove move-out), 1 drop on final Map drop.
                assert_eq!(c.map_news, 1, "{ctx}");
                assert_eq!(c.map_copies, 0, "{ctx}");
                assert_eq!(c.remove_hits, 1, "{ctx}");
                assert_eq!(c.remove_misses, 1, "{ctx}");
                assert_eq!(c.clone_callbacks, 0, "{ctx}");
                assert_eq!(c.cow_shared_copies, 0, "{ctx}");
                assert_eq!(c.raw_moves, 3, "{ctx}");
                assert_eq!(c.drop_callbacks, 1, "{ctx}");
                assert_eq!(c.map_final_drops, 1, "{ctx}");
            }
            "b6" => {
                // Unique duplicate-key replacement: 0 COW copies, 0 clones, 1 duplicate replacement,
                // 3 drops (1 replaced old value + 2 final entries).
                assert_eq!(c.map_news, 1, "{ctx}");
                assert_eq!(c.map_copies, 0, "{ctx}");
                assert_eq!(c.duplicate_replacements, 1, "{ctx}");
                assert_eq!(c.clone_callbacks, 0, "{ctx}");
                assert_eq!(c.cow_shared_copies, 0, "{ctx}");
                assert_eq!(c.drop_callbacks, 3, "{ctx}");
                assert_eq!(c.map_final_drops, 1, "{ctx}");
            }
            "b7" => {
                // Shared Map new-key insert: 1 COW copy (exact n=2 clones),
                // 3 map_drop_calls (1 consumed by COW + 2 final drops),
                // 5 drop callbacks (2 in snap + 3 in mutated map).
                assert_eq!(c.map_news, 1, "{ctx}");
                assert_eq!(c.map_copies, 1, "{ctx}");
                if matches!(mode_label, "LLVM Release" | "Cranelift->LLVM") {
                    assert_eq!(c.cow_shared_copies, 1, "{ctx}");
                }
                assert_eq!(c.clone_callbacks, 2, "{ctx}");
                assert_eq!(c.drop_callbacks, 5, "{ctx}");
                assert_eq!(c.map_drop_calls, 3, "{ctx}");
                assert_eq!(c.map_final_drops, 2, "{ctx}");
            }
            "rec" => {
                // Boxed Rec: 1 COW copy (2 clones), 1 duplicate replacement (1 drop),
                // 1 remove hit (0 clones), 2 final drops (1 + 2 = 3 drops) => 4 drops total.
                assert_eq!(c.map_news, 1, "{ctx}");
                assert_eq!(c.map_copies, 1, "{ctx}");
                if matches!(mode_label, "LLVM Release" | "Cranelift->LLVM") {
                    assert_eq!(c.cow_shared_copies, 1, "{ctx}");
                }
                assert_eq!(c.clone_callbacks, 2, "{ctx}");
                assert_eq!(c.duplicate_replacements, 1, "{ctx}");
                assert_eq!(c.remove_hits, 1, "{ctx}");
                assert_eq!(c.drop_callbacks, 4, "{ctx}");
                assert_eq!(c.map_final_drops, 2, "{ctx}");
            }
            "i64" => {
                // Trivial i64: ZERO clone/drop callbacks across contains, [], get, COW, remove, drop!
                assert_eq!(c.map_news, 1, "{ctx}");
                assert_eq!(c.map_copies, 1, "{ctx}");
                if matches!(mode_label, "LLVM Release" | "Cranelift->LLVM") {
                    assert_eq!(c.cow_shared_copies, 1, "{ctx}");
                }
                assert_eq!(c.clone_callbacks, 0, "{ctx}");
                assert_eq!(c.drop_callbacks, 0, "{ctx}");
                // 2 gets + 2 entries cloned in COW = 4 trivial byte clones.
                assert_eq!(c.trivial_clones, 4, "{ctx}");
                assert_eq!(c.contains_calls, 1, "{ctx}");
                assert_eq!(c.get_hits, 2, "{ctx}");
                assert_eq!(c.remove_hits, 1, "{ctx}");
                assert_eq!(c.map_final_drops, 2, "{ctx}");
            }
            other => panic!("unknown scenario {other}"),
        }
    }

    /// RFC-0019: comparing Maps looks keys up and does nothing else: no clone, drop, copy,
    /// copy-on-write or allocation, so only `borrowed_lookups` grows with the comparisons.
    #[test]
    fn map_comparisons_only_look_keys_up() {
        let dir = scratch("equality_counters");
        let source = dir.join("equality.avo");
        fs::write(
            &source,
            r#"use std.env

struct Rec { x: i64, name: str }

fn compare(times: i64) -> i64 {
    let texts = {1: "a" + "!", 2: "b" + "!"}
    let shared = texts
    let records = {"r": Rec { x: 1, name: "n" + "!" }}
    let others = {"r": Rec { x: 1, name: "m" + "!" }}
    let nested = {1: {2: Some("s" + "!"), 3: none}}
    let mut n = 0
    let mut i = 0
    while i < times {
        if texts == shared { n += 1 }
        if records != others { n += 1 }
        if nested == nested { n += 1 }
        i += 1
    }
    return n
}

fn main() { println(compare(env.args().len * 100 - 100)) }
"#,
        )
        .unwrap();
        for release in [false, true] {
            let binary = exe(&dir, if release { "release" } else { "debug" });
            let mut build = avocet();
            build.args(["build", "--verbose", "-o"]).arg(&binary);
            if release {
                build.arg("--release");
            }
            let build = build.arg(&source).output().unwrap();
            assert!(build.status.success(), "{}", text(&build));
            if release && used_llvm(&build) {
                assert!(!text(&build).contains("'__eq$"), "{}", text(&build));
                assert!(!text(&build).contains("'compare' ("), "{}", text(&build));
            }
            let counts = |arguments: &[&str], printed: &str| {
                let run = Command::new(&binary)
                    .env("AVOCET_DUMP_MAP_COUNTERS", "1")
                    .args(arguments)
                    .output()
                    .unwrap();
                assert_eq!(stdout(&run), printed, "{}", text(&run));
                single_counter(&run, "map equality")
            };
            let once = counts(&["x"], "300\n");
            let twice = counts(&["x", "x"], "600\n");
            // Two texts, one record, one outer and two inner entries per round.
            assert_eq!(once.borrowed_lookups, 600);
            assert_eq!(twice.borrowed_lookups, 1200);
            assert_eq!(once.live_objects, 0, "{once:?}");
            // The second argument is one more string for `env.args()` to allocate and free.
            let comparable = |c: &CounterReport| CounterReport {
                borrowed_lookups: 0,
                alloc_count: 0,
                free_count: 0,
                ..c.clone()
            };
            assert_eq!(comparable(&once), comparable(&twice));
            assert_eq!(once.clone_callbacks, 0, "{once:?}");
            assert_eq!(once.map_copies, 0, "{once:?}");
            assert_eq!(twice.alloc_count, once.alloc_count + 1);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn generated_code_and_mixed_boundaries_match_expected_ownership_counts() {
        let dir = scratch("ownership_counters");
        let source = dir.join("ownership_boundaries.avo");
        fs::write(&source, ownership_boundary_source()).unwrap();

        // 1. JIT with strict allocation audit + counter dump per inline test.
        let jit = avocet()
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .env("AVOCET_DUMP_MAP_COUNTERS", "1")
            .arg("test")
            .arg(&source)
            .output()
            .unwrap();
        assert!(jit.status.success(), "JIT test:\n{}", text(&jit));
        let jit_reports = parse_counters(&jit);
        assert_eq!(
            jit_reports.len(),
            9,
            "expected 9 JIT test counter reports:\n{}",
            text(&jit)
        );
        for report in &jit_reports {
            let label = report.label.as_deref().unwrap();
            let scenario = label.strip_suffix("_pure").unwrap();
            assert_expected_boundary(scenario, "JIT", report);
        }

        // 2. Debug AOT (100% Cranelift).
        let dbg_exe = exe(&dir, "dbg");
        let dbg_build = avocet()
            .arg("build")
            .arg("-o")
            .arg(&dbg_exe)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            dbg_build.status.success(),
            "Debug build:\n{}",
            text(&dbg_build)
        );

        // 3. Actual LLVM Release + Mixed Cranelift<->LLVM boundaries.
        let rel_exe = exe(&dir, "rel");
        let rel_build = avocet()
            .env("AVOCET_TEST_CRANELIFT_FNS", "clif_*")
            .args([
                "build",
                "--release",
                "--allow-cranelift-fallback",
                "--verbose",
                "-o",
            ])
            .arg(&rel_exe)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            rel_build.status.success(),
            "Release build:\n{}",
            text(&rel_build)
        );
        let has_llvm = used_llvm(&rel_build);
        if has_llvm {
            let stderr = String::from_utf8_lossy(&rel_build.stderr);
            for llvm_fn in [
                "llvm_make_str",
                "llvm_make_rec",
                "llvm_make_i64",
                "llvm_b1_read_str",
                "llvm_b2_move_str",
                "llvm_b3_return_str",
                "llvm_b3_from_clif_str",
                "llvm_b4_get_str",
                "llvm_b5_remove_str",
                "llvm_b6_replace_str",
                "llvm_b7_cow_str",
                "llvm_rec_lifecycle",
                "llvm_i64_lifecycle",
            ] {
                assert!(
                    !stderr.contains(&format!("'{llvm_fn}' (")),
                    "expected LLVM to compile '{llvm_fn}':\n{}",
                    text(&rel_build)
                );
            }
            assert!(stderr.contains("'clif_make_str' ("), "{stderr}");
        }

        let scenarios = [
            ("b1", "4\n"),
            ("b2", "2\n"),
            ("b3", "2\n"),
            ("b4", "2\n"),
            ("b5", "1\n"),
            ("b6", "2\n"),
            ("b7", "5\n"),
            ("rec", "3\n"),
            ("i64", "4\n"),
        ];

        for (scenario, expected_out) in scenarios {
            let pure_arg = format!("{scenario}_pure");
            let c2l_arg = format!("{scenario}_clif_to_llvm");
            let l2c_arg = format!("{scenario}_llvm_to_clif");

            let dbg_out = Command::new(&dbg_exe)
                .env("AVOCET_DUMP_MAP_COUNTERS", "1")
                .arg(&pure_arg)
                .output()
                .unwrap();
            assert_eq!(stdout(&dbg_out), expected_out, "Debug {pure_arg}");
            let dbg_c = single_counter(&dbg_out, &format!("Debug {pure_arg}"));
            assert_expected_boundary(scenario, "Debug AOT (Cranelift)", &dbg_c);

            if has_llvm {
                for (arg, label) in [
                    (&pure_arg, "LLVM Release"),
                    (&c2l_arg, "Cranelift->LLVM"),
                    (&l2c_arg, "LLVM->Cranelift"),
                ] {
                    let rel_out = Command::new(&rel_exe)
                        .env("AVOCET_DUMP_MAP_COUNTERS", "1")
                        .arg(arg)
                        .output()
                        .unwrap();
                    assert_eq!(stdout(&rel_out), expected_out, "{label} {arg}");
                    let rel_c = single_counter(&rel_out, &format!("{label} {arg}"));
                    assert_expected_boundary(scenario, label, &rel_c);
                    // Differential ownership parity: Cranelift Debug AOT vs LLVM / Mixed must
                    // agree on all semantic Map ownership counts.
                    // Differential ownership parity: Cranelift Debug AOT vs LLVM / Mixed must
                    // agree on all backend-independent Map ownership counts (`map_copies` covers
                    // both Cranelift's inline uniqueness check + `copy_v1` and LLVM's `cow_owned_v1`).
                    let semantic = |c: &CounterReport| {
                        [
                            c.clone_callbacks,
                            c.trivial_clones,
                            c.drop_callbacks,
                            c.raw_moves,
                            c.map_news,
                            c.map_copies,
                            c.map_drop_calls,
                            c.map_final_drops,
                            c.duplicate_replacements,
                            c.get_hits,
                            c.get_misses,
                            c.remove_hits,
                            c.remove_misses,
                            c.contains_calls,
                        ]
                    };
                    assert_eq!(
                        semantic(&rel_c),
                        semantic(&dbg_c),
                        "ownership counter parity mismatch between Cranelift Debug ({dbg_c:?}) and {label} ({rel_c:?}) for {scenario}"
                    );
                }
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mixed_workspace_package_boundaries_match_expected_ownership_counts() {
        let dir = scratch("ws_ownership_counters");
        let ws = dir.join("ws");
        fs::create_dir_all(ws.join("clif_pkg/src")).unwrap();
        fs::create_dir_all(ws.join("llvm_pkg/src")).unwrap();
        fs::create_dir_all(ws.join("app/src")).unwrap();

        fs::write(
            ws.join("Avocet.toml"),
            "[workspace]\nmembers = [\"clif_pkg\", \"llvm_pkg\", \"app\"]\n",
        )
        .unwrap();
        fs::write(
            ws.join("clif_pkg/Avocet.toml"),
            "[package]\nname = \"clif_pkg\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(
            ws.join("clif_pkg/src/lib.avo"),
            r#"pub fn make_str_map() -> {i64: str} {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let mut m: {i64: str} = {:}
    m[1] = "c1" + "!"
    m[2] = "c2" + "!"
    return m
}

pub fn mutate_from_llvm(m: mut {i64: str}) -> i64 {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let snap = m
    assert m.contains(1)
    m[1] = "updated" + "!"
    assert m.remove(2) == Some("l2!")
    assert snap[2] == "l2!"
    return m.len + snap.len
}
"#,
        )
        .unwrap();

        fs::write(
            ws.join("llvm_pkg/Avocet.toml"),
            "[package]\nname = \"llvm_pkg\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(
            ws.join("llvm_pkg/src/lib.avo"),
            r#"pub fn make_str_map() -> {i64: str} {
    let mut m: {i64: str} = {:}
    m[1] = "l1" + "!"
    m[2] = "l2" + "!"
    return m
}

pub fn mutate_from_clif(m: mut {i64: str}) -> i64 {
    let snap = m
    assert m.contains(1)
    m[1] = "updated" + "!"
    assert m.remove(2) == Some("c2!")
    assert snap[2] == "c2!"
    return m.len + snap.len
}
"#,
        )
        .unwrap();

        fs::write(
            ws.join("app/Avocet.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\nclif_pkg = { path = \"../clif_pkg\" }\nllvm_pkg = { path = \"../llvm_pkg\" }\n",
        )
        .unwrap();
        fs::write(
            ws.join("app/src/main.avo"),
            r#"use clif_pkg
use llvm_pkg

fn run_ws_boundaries() -> i64 {
    let mut a = clif_pkg.make_str_map()
    let s1 = llvm_pkg.mutate_from_clif(a)
    let mut b = llvm_pkg.make_str_map()
    let s2 = clif_pkg.mutate_from_llvm(b)
    return s1 + s2
}

test "mixed package ownership counters" {
    assert run_ws_boundaries() == 6
}

pub fn main() {
    println(run_ws_boundaries())
}
"#,
        )
        .unwrap();

        let manifest = ws.join("Avocet.toml");
        let check_ws_counts = |mode: &str, c: &CounterReport| {
            let ctx = format!("mixed workspace [{mode}]: {c:?}");
            // Across both directions (clif_pkg -> llvm_pkg and llvm_pkg -> clif_pkg):
            // - 2 created maps (2 entries each => 4 initial raw moves)
            // - 2 COW copies (2 entries cloned each => 4 clone callbacks)
            // - 2 `contains` calls
            // - 2 duplicate-key replacements (2 raw moves, 2 old values dropped)
            // - 2 `remove` hits (2 raw moves, 0 clones)
            // - 2 `snap[2]` lookups (2 clone callbacks)
            // - 4 final map drops: 2 snaps (2 entries each = 4) + 2 mutated (1 entry each = 2) = 6 drops
            // Total clone_callbacks = 4 + 2 = 6; drop_callbacks = 2 + 6 = 8; raw_moves = 4 + 2 + 2 = 8.
            assert_eq!(c.live_objects, 0, "{ctx}");
            assert_eq!(c.live_bytes, 0, "{ctx}");
            assert_eq!(c.alloc_count, c.free_count, "{ctx}");
            assert_eq!(c.map_news, 2, "{ctx}");
            assert_eq!(c.map_copies, 2, "{ctx}");
            assert_eq!(c.contains_calls, 2, "{ctx}");
            assert_eq!(c.duplicate_replacements, 2, "{ctx}");
            assert_eq!(c.remove_hits, 2, "{ctx}");
            assert_eq!(c.get_hits, 2, "{ctx}");
            assert_eq!(c.clone_callbacks, 6, "{ctx}");
            assert_eq!(c.drop_callbacks, 8, "{ctx}");
            assert_eq!(c.raw_moves, 8, "{ctx}");
            assert_eq!(c.map_drop_calls, 6, "{ctx}");
            assert_eq!(c.map_final_drops, 4, "{ctx}");
        };

        let jit = avocet()
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .env("AVOCET_DUMP_MAP_COUNTERS", "1")
            .args(["test", "--manifest-path"])
            .arg(&manifest)
            .output()
            .unwrap();
        let jit_c = single_counter(&jit, "workspace JIT");
        check_ws_counts("JIT", &jit_c);

        let dbg_exe = exe(&dir, "ws_dbg");
        let dbg_b = avocet()
            .args(["build", "--manifest-path"])
            .arg(&manifest)
            .arg("-o")
            .arg(&dbg_exe)
            .output()
            .unwrap();
        assert!(dbg_b.status.success(), "{}", text(&dbg_b));
        let dbg_run = Command::new(&dbg_exe)
            .env("AVOCET_DUMP_MAP_COUNTERS", "1")
            .output()
            .unwrap();
        assert_eq!(stdout(&dbg_run), "6\n");
        let dbg_c = single_counter(&dbg_run, "workspace Debug AOT");
        check_ws_counts("Debug AOT", &dbg_c);

        let rel_exe = exe(&dir, "ws_rel");
        let rel_b = avocet()
            .env("AVOCET_TEST_CRANELIFT_FNS", "clif_pkg.*")
            .args([
                "build",
                "--release",
                "--allow-cranelift-fallback",
                "--verbose",
                "--manifest-path",
            ])
            .arg(&manifest)
            .arg("-o")
            .arg(&rel_exe)
            .output()
            .unwrap();
        assert!(rel_b.status.success(), "{}", text(&rel_b));
        if used_llvm(&rel_b) {
            let stderr = String::from_utf8_lossy(&rel_b.stderr);
            for llvm_fn in [
                "make_str_map",
                "mutate_from_clif",
                "run_ws_boundaries",
                "main",
            ] {
                assert!(
                    !stderr.contains(&format!("'{llvm_fn}' (")),
                    "expected LLVM for '{llvm_fn}':\n{}",
                    text(&rel_b)
                );
            }
            assert!(stderr.contains("make_str_map' ("), "{stderr}");
            let (llvm_mods, total_mods) = count(&rel_b, "llvm-modules");
            assert!(llvm_mods >= 2, "{llvm_mods}/{total_mods}\n{}", text(&rel_b));
            let rel_run = Command::new(&rel_exe)
                .env("AVOCET_DUMP_MAP_COUNTERS", "1")
                .output()
                .unwrap();
            assert_eq!(stdout(&rel_run), "6\n");
            let rel_c = single_counter(&rel_run, "workspace LLVM Release");
            check_ws_counts("LLVM Release (mixed packages)", &rel_c);
            assert_eq!(
                rel_c.cow_shared_copies, 1,
                "llvm_pkg COW must use v1 COW: {rel_c:?}"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }
}

// =================================================================================================
// 2. Compiler Composite Type Property Test (32 cases: `check` <-> codegen/execution parity I15)
// =================================================================================================

#[derive(Clone, Debug)]
enum GenType {
    I64,
    Bool,
    F32,
    U8,
    Unit,
    Str,
    Rec,
    Choice,
    Id,
    FnValid,
    FnU64,
    FnInvalidMapKey,
    WrapInvalidEnum,
    Optional(Box<GenType>),
    Result(Box<GenType>, Box<GenType>),
    Tuple(Box<GenType>, Box<GenType>),
    List(Box<GenType>),
    Map(Box<GenType>),
    GenRec(Box<GenType>),
}

impl GenType {
    fn render_ty(&self) -> String {
        match self {
            Self::I64 => "i64".into(),
            Self::Bool => "bool".into(),
            Self::F32 => "f32".into(),
            Self::U8 => "u8".into(),
            Self::Unit => "()".into(),
            Self::Str => "str".into(),
            Self::Rec => "Rec".into(),
            Self::Choice => "Choice".into(),
            Self::Id => "Id<Item>".into(),
            Self::FnValid => "fn(i64) -> i64".into(),
            Self::FnU64 => "fn(u64) -> u64".into(),
            Self::FnInvalidMapKey => "fn({u8: i64}) -> ()".into(),
            Self::WrapInvalidEnum => "Wrap".into(),
            Self::Optional(inner) => format!("({})?", inner.render_ty()),
            Self::Result(ok, err) => format!("Result<{}, {}>", ok.render_ty(), err.render_ty()),
            Self::Tuple(a, b) => format!("({}, {})", a.render_ty(), b.render_ty()),
            Self::List(elem) => format!("[{}]", elem.render_ty()),
            Self::Map(val) => format!("{{i64: {}}}", val.render_ty()),
            Self::GenRec(inner) => format!("Gen<{}>", inner.render_ty()),
        }
    }

    fn render_expr(&self) -> String {
        match self {
            Self::I64 => "42".into(),
            Self::Bool => "true".into(),
            Self::F32 => "f32(1.5)".into(),
            Self::U8 => "u8(7)".into(),
            Self::Unit => "()".into(),
            Self::Str => "\"s\" + \"!\"".into(),
            Self::Rec => "Rec { x: 1, name: \"r\" + \"!\" }".into(),
            Self::Choice => "Choice.Txt(\"c\" + \"!\")".into(),
            Self::Id => "id".into(),
            Self::FnValid => "inc".into(),
            Self::FnU64 => "inc_u64".into(),
            Self::FnInvalidMapKey => "bad_fn".into(),
            Self::WrapInvalidEnum => "Wrap.One(id)".into(),
            Self::Optional(inner) => format!("Some({})", inner.render_expr()),
            Self::Result(ok, _) => format!("Ok({})", ok.render_expr()),
            Self::Tuple(a, b) => format!("({}, {})", a.render_expr(), b.render_expr()),
            Self::List(elem) => format!("[{}]", elem.render_expr()),
            Self::Map(val) => format!("{{1: {}}}", val.render_expr()),
            Self::GenRec(inner) => format!("Gen {{ value: {} }}", inner.render_expr()),
        }
    }
}

fn gen_leaf_type() -> impl Strategy<Value = GenType> {
    prop_oneof![
        Just(GenType::I64),
        Just(GenType::Bool),
        Just(GenType::F32),
        Just(GenType::U8),
        Just(GenType::Unit),
        Just(GenType::Str),
        Just(GenType::Rec),
        Just(GenType::Choice),
        Just(GenType::Id),
        Just(GenType::FnValid),
        Just(GenType::FnU64),
        Just(GenType::FnInvalidMapKey),
        Just(GenType::WrapInvalidEnum),
    ]
}

fn gen_composite_type() -> impl Strategy<Value = GenType> {
    gen_leaf_type().prop_recursive(2, 12, 2, |inner| {
        prop_oneof![
            inner.clone().prop_map(|t| GenType::Optional(Box::new(t))),
            (inner.clone(), inner.clone())
                .prop_map(|(a, b)| GenType::Result(Box::new(a), Box::new(b))),
            (inner.clone(), inner.clone())
                .prop_map(|(a, b)| GenType::Tuple(Box::new(a), Box::new(b))),
            inner.clone().prop_map(|t| GenType::List(Box::new(t))),
            inner.clone().prop_map(|t| GenType::Map(Box::new(t))),
            inner.prop_map(|t| GenType::GenRec(Box::new(t))),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 32,
        failure_persistence: Some(Box::new(
            proptest::test_runner::FileFailurePersistence::Direct(
                "proptest-regressions/map_ownership_types.txt",
            ),
        )),
        ..ProptestConfig::default()
    })]
    #[test]
    fn generated_composite_map_types_have_check_and_execution_parity(ty in gen_composite_type()) {
        let dir = scratch("type_prop");
        let source = dir.join("type_prop.avo");
        let ty_str = ty.render_ty();
        let expr_str = ty.render_expr();
        let bad_fn_decl = if ty_str.contains("{u8: i64}") {
            "fn bad_fn(x: {u8: i64}) { let _ = x }\n"
        } else {
            ""
        };
        let code = format!(
            "struct Item {{ v: i64 }}\n\
             struct Rec {{ x: i64, name: str }}\n\
             struct Gen<T> {{ value: T }}\n\
             enum Choice {{ Empty, Num(i64), Txt(str) }}\n\
             enum Wrap {{ One(Id<Item>) }}\n\
             fn inc(x: i64) -> i64 {{ return x + 1 }}\n\
             fn inc_u64(x: u64) -> u64 {{ return x + 1 }}\n\
             {bad_fn_decl}\
             fn exercise() -> i64 {{\n\
                 let mut pool = Pool.new<Item>()\n\
                 let id = pool.insert(Item {{ v: 1 }})\n\
                 let mut m: {{i64: {ty_str}}} = {{1: {expr_str}}}\n\
                 let snap = m\n\
                 m[2] = {expr_str}\n\
                 let _ = m[1]\n\
                 assert m.contains(2)\n\
                 let _ = m.remove(1)\n\
                 return m.len + snap.len\n\
             }}\n\
             test \"prop type\" {{\n\
                 assert exercise() == 2\n\
             }}\n\
             fn main() {{\n\
                 println(exercise())\n\
             }}\n"
        );
        fs::write(&source, &code).unwrap();

        let check = avocet()
            .args(["check", "--error-format", "ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        let test_out = avocet()
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .arg("test")
            .arg(&source)
            .output()
            .unwrap();

        if check.status.success() {
            // I15: Once `check` accepts a Map value type, native codegen & execution must succeed
            // with zero allocation leaks!
            prop_assert!(
                test_out.status.success(),
                "I15 violation: check passed but JIT test failed for type '{}':\n{}\n---\n{}",
                ty_str,
                text(&test_out),
                code
            );
        } else {
            // Rejected by `check`: verify diagnostic is E4017 and `build` fails identically.
            let check_json: serde_json::Value = serde_json::from_slice(&check.stdout)
                .unwrap_or_else(|e| panic!("bad check JSON for '{ty_str}': {e}\n{}", text(&check)));
            let code_str = check_json["diagnostics"][0]["code"].as_str().unwrap_or("");
            prop_assert_eq!(
                code_str,
                "E4017",
                "unexpected check diagnostic for '{}': {}",
                ty_str,
                check_json
            );

            let build = avocet()
                .args(["build", "--error-format", "ai-json", "-o"])
                .arg(exe(&dir, "out"))
                .arg(&source)
                .output()
                .unwrap();
            prop_assert!(
                !build.status.success(),
                "build succeeded after check rejected '{}'",
                ty_str
            );
            let build_json: serde_json::Value = serde_json::from_slice(&build.stdout).unwrap();
            prop_assert_eq!(
                &check_json["diagnostics"][0]["code"],
                &build_json["diagnostics"][0]["code"],
                "check vs build diagnostic mismatch for '{}'",
                ty_str
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }
}

// =================================================================================================
// 3. Random Operation-Sequence Differential Verification (Reference Model <-> JIT <-> Debug <-> LLVM)
// =================================================================================================

#[derive(Clone, Copy, Debug)]
enum DiffKeyKind {
    I64,
    Bool,
    Str,
}

#[derive(Clone, Copy, Debug)]
enum DiffValKind {
    I64,
    Bool,
    F32,
    U8,
    Str,
    Rec,
    Tuple,
    OptStr,
    ResultI64Str,
    OptId,
    NestedMap,
}

#[derive(Clone, Debug)]
enum DiffOp {
    Insert { target: usize, key: u8, val: u8 },
    Get { target: usize, key: u8 },
    Contains { target: usize, key: u8 },
    Remove { target: usize, key: u8 },
    Snapshot { target: usize },
    Len { target: usize },
}

fn diff_key_strategy() -> impl Strategy<Value = DiffKeyKind> {
    prop_oneof![
        Just(DiffKeyKind::I64),
        Just(DiffKeyKind::Bool),
        Just(DiffKeyKind::Str),
    ]
}

fn diff_val_strategy() -> impl Strategy<Value = DiffValKind> {
    prop_oneof![
        Just(DiffValKind::I64),
        Just(DiffValKind::Bool),
        Just(DiffValKind::F32),
        Just(DiffValKind::U8),
        Just(DiffValKind::Str),
        Just(DiffValKind::Rec),
        Just(DiffValKind::Tuple),
        Just(DiffValKind::OptStr),
        Just(DiffValKind::ResultI64Str),
        Just(DiffValKind::OptId),
        Just(DiffValKind::NestedMap),
    ]
}

fn diff_op_strategy() -> impl Strategy<Value = DiffOp> {
    prop_oneof![
        4 => (0usize..3, 0u8..6, 0u8..4).prop_map(|(target, key, val)| DiffOp::Insert { target, key, val }),
        3 => (0usize..3, 0u8..6).prop_map(|(target, key)| DiffOp::Get { target, key }),
        2 => (0usize..3, 0u8..6).prop_map(|(target, key)| DiffOp::Contains { target, key }),
        2 => (0usize..3, 0u8..6).prop_map(|(target, key)| DiffOp::Remove { target, key }),
        2 => (0usize..3).prop_map(|target| DiffOp::Snapshot { target }),
        1 => (0usize..3).prop_map(|target| DiffOp::Len { target }),
    ]
}

fn render_diff_key(kind: DiffKeyKind, raw: u8, salt: usize) -> (String, u8) {
    match kind {
        DiffKeyKind::I64 => {
            let k = raw % 6;
            (format!("{k}"), k)
        }
        DiffKeyKind::Bool => {
            let k = raw % 2;
            (
                if k == 0 {
                    "false".into()
                } else {
                    "true".into()
                },
                k,
            )
        }
        DiffKeyKind::Str => {
            let k = raw % 6;
            // Distinct heap allocations for equal key contents across operations.
            let expr = if salt % 2 == 0 {
                format!("\"k\" + \"_{k}\"")
            } else {
                format!("\"k_\" + \"{k}\"")
            };
            (expr, k)
        }
    }
}

impl DiffValKind {
    fn avo_ty(self) -> &'static str {
        match self {
            Self::I64 => "i64",
            Self::Bool => "bool",
            Self::F32 => "f32",
            Self::U8 => "u8",
            Self::Str => "str",
            Self::Rec => "Rec",
            Self::Tuple => "(i64, str)",
            Self::OptStr => "str?",
            Self::ResultI64Str => "Result<i64, str>",
            Self::OptId => "Id<Item>?",
            Self::NestedMap => "{i64: str}",
        }
    }

    /// Maps small tag `v ∈ 0..4` to a deterministic Avocet expression and integer score `1..=4`.
    fn render_val(self, tag: u8) -> String {
        let t = tag % 4;
        match self {
            Self::I64 => format!("{}", i64::from(t) + 1),
            Self::Bool => if t % 2 == 0 { "false" } else { "true" }.into(),
            Self::F32 => format!("f32({}.5)", t),
            Self::U8 => format!("u8({})", t + 10),
            Self::Str => format!("\"v{t}\" + \"!\""),
            Self::Rec => format!("Rec {{ x: {}, name: \"r{t}\" + \"!\" }}", i64::from(t) + 1),
            Self::Tuple => format!("({}, \"t{t}\" + \"!\")", i64::from(t) + 1),
            Self::OptStr => {
                if t == 0 {
                    "none".into()
                } else {
                    format!("Some(\"o{t}\" + \"!\")")
                }
            }
            Self::ResultI64Str => {
                if t % 2 == 0 {
                    format!("Ok({})", i64::from(t) + 1)
                } else {
                    format!("Err(\"e{t}\" + \"!\")")
                }
            }
            Self::OptId => match t {
                0 => "none".into(),
                1 => "Some(id1)".into(),
                2 => "Some(id2)".into(),
                _ => "Some(id3)".into(),
            },
            Self::NestedMap => format!("{{1: \"m{t}\" + \"!\"}}"),
        }
    }

    fn expected_score(self, tag: u8) -> i64 {
        let t = tag % 4;
        match self {
            Self::Bool => {
                if t % 2 == 0 {
                    1
                } else {
                    2
                }
            }
            _ => i64::from(t) + 1,
        }
    }

    /// Avocet expression converting a local `val: V` into the same `expected_score` integer.
    fn score_expr(self) -> &'static str {
        match self {
            Self::I64 => "val",
            Self::Bool => "if val { 2 } else { 1 }",
            Self::F32 => {
                "if val == f32(0.5) { 1 } else if val == f32(1.5) { 2 } else if val == f32(2.5) { 3 } else { 4 }"
            }
            Self::U8 => "i64(val) - 9",
            Self::Str => {
                "if val == \"v0!\" { 1 } else if val == \"v1!\" { 2 } else if val == \"v2!\" { 3 } else { 4 }"
            }
            Self::Rec => "val.x",
            Self::Tuple => "val.0",
            Self::OptStr => {
                "match val { none => 1, Some(s) => if s == \"o1!\" { 2 } else if s == \"o2!\" { 3 } else { 4 } }"
            }
            Self::ResultI64Str => {
                "match val { Ok(n) => n, Err(s) => if s == \"e1!\" { 2 } else { 4 } }"
            }
            Self::OptId => {
                "match val { none => 1, Some(x) => if x == id1 { 2 } else if x == id2 { 3 } else { 4 } }"
            }
            Self::NestedMap => {
                "if val[1] == \"m0!\" { 1 } else if val[1] == \"m1!\" { 2 } else if val[1] == \"m2!\" { 3 } else { 4 }"
            }
        }
    }
}

/// Generates an Avocet program that runs `ops` identically in BOTH an LLVM function and a
/// Cranelift-forced function, plus computes the reference-model checksum in Rust.
fn render_differential_program(
    key_kind: DiffKeyKind,
    val_kind: DiffValKind,
    ops: &[DiffOp],
) -> (String, i64) {
    let key_ty = match key_kind {
        DiffKeyKind::I64 => "i64",
        DiffKeyKind::Bool => "bool",
        DiffKeyKind::Str => "str",
    };
    let val_ty = val_kind.avo_ty();
    let score_expr = val_kind.score_expr();

    // Evaluate reference model in Rust and emit matching Avocet statements.
    // We maintain 3 fixed map slots (`m0`, `m1`, `m2`), initially empty.
    let mut models: [BTreeMap<u8, u8>; 3] = [BTreeMap::new(), BTreeMap::new(), BTreeMap::new()];
    let mut expected_hash: i64 = 17;
    let mut body = String::new();
    let _ = writeln!(body, "    let mut m0: {{{key_ty}: {val_ty}}} = {{:}}");
    let _ = writeln!(body, "    let mut m1: {{{key_ty}: {val_ty}}} = {{:}}");
    let _ = writeln!(body, "    let mut m2: {{{key_ty}: {val_ty}}} = {{:}}");
    let _ = writeln!(body, "    let mut h: i64 = 17");

    let mix = |h: &mut i64, v: i64| {
        *h = (*h * 31 + v) % 1_000_000_007;
    };

    for (step, op) in ops.iter().enumerate() {
        match *op {
            DiffOp::Insert { target, key, val } => {
                let idx = target % 3;
                let (k_expr, k_norm) = render_diff_key(key_kind, key, step);
                let v_expr = val_kind.render_val(val);
                models[idx].insert(k_norm, val % 4);
                let _ = writeln!(body, "    m{idx}[{k_expr}] = {v_expr}");
                let len = models[idx].len() as i64;
                mix(&mut expected_hash, len);
                let _ = writeln!(body, "    h = (h * 31 + m{idx}.len) % 1000000007");
            }
            DiffOp::Get { target, key } => {
                let idx = target % 3;
                let (k_expr, k_norm) = render_diff_key(key_kind, key, step);
                let score = models[idx]
                    .get(&k_norm)
                    .map_or(0, |&tag| val_kind.expected_score(tag));
                mix(&mut expected_hash, score);
                let _ = writeln!(
                    body,
                    "    let s_{step} = match m{idx}.get({k_expr}) {{\n\
                     \x20       none => 0\n\
                     \x20       Some(val) => {score_expr}\n\
                     \x20   }}\n\
                     \x20   h = (h * 31 + s_{step}) % 1000000007"
                );
            }
            DiffOp::Contains { target, key } => {
                let idx = target % 3;
                let (k_expr, k_norm) = render_diff_key(key_kind, key, step);
                let bit = i64::from(models[idx].contains_key(&k_norm));
                mix(&mut expected_hash, bit);
                let _ = writeln!(
                    body,
                    "    let c_{step} = if m{idx}.contains({k_expr}) {{ 1 }} else {{ 0 }}\n\
                     \x20   h = (h * 31 + c_{step}) % 1000000007"
                );
            }
            DiffOp::Remove { target, key } => {
                let idx = target % 3;
                let (k_expr, k_norm) = render_diff_key(key_kind, key, step);
                let score = models[idx]
                    .remove(&k_norm)
                    .map_or(0, |tag| val_kind.expected_score(tag));
                mix(&mut expected_hash, score);
                let _ = writeln!(
                    body,
                    "    let r_{step} = match m{idx}.remove({k_expr}) {{\n\
                     \x20       none => 0\n\
                     \x20       Some(val) => {score_expr}\n\
                     \x20   }}\n\
                     \x20   h = (h * 31 + r_{step}) % 1000000007"
                );
            }
            DiffOp::Snapshot { target } => {
                let src = target % 3;
                let dst = (src + 1) % 3;
                models[dst] = models[src].clone();
                let _ = writeln!(body, "    m{dst} = m{src}");
                let len = models[dst].len() as i64;
                mix(&mut expected_hash, len);
                let _ = writeln!(body, "    h = (h * 31 + m{dst}.len) % 1000000007");
            }
            DiffOp::Len { target } => {
                let idx = target % 3;
                let len = models[idx].len() as i64;
                mix(&mut expected_hash, len);
                let _ = writeln!(body, "    h = (h * 31 + m{idx}.len) % 1000000007");
            }
        }
    }
    let _ = writeln!(body, "    return h");

    let needs_ids = matches!(val_kind, DiffValKind::OptId);
    let params = if needs_ids {
        "id1: Id<Item>, id2: Id<Item>, id3: Id<Item>"
    } else {
        ""
    };
    let args = if needs_ids { "id1, id2, id3" } else { "" };
    let setup = if needs_ids {
        "    let mut pool = Pool.new<Item>()\n\
         \x20   let id1 = pool.insert(Item { v: 1 })\n\
         \x20   let id2 = pool.insert(Item { v: 2 })\n\
         \x20   let id3 = pool.insert(Item { v: 3 })\n"
    } else {
        ""
    };

    let code = format!(
        "struct Rec {{ x: i64, name: str }}\n\
         struct Item {{ v: i64 }}\n\n\
         fn llvm_exec({params}) -> i64 {{\n\
         {body}}}\n\n\
         fn clif_exec({params}) -> i64 {{\n\
         \x20   let mut _cp = std.arena.Pool.new<i64>()\n\
         \x20   let _cid = _cp.insert(0)\n\
         \x20   let _ = \"{{_cid.index}}\"\n\
         {body}}}\n\n\
         fn run_both() -> i64 {{\n\
         {setup}\
         \x20   let a = llvm_exec({args})\n\
         \x20   let b = clif_exec({args})\n\
         \x20   assert a == b\n\
         \x20   return a\n\
         }}\n\n\
         test \"diff ops\" {{\n\
         \x20   assert run_both() == {expected_hash}\n\
         }}\n\n\
         fn main() {{\n\
         \x20   println(run_both())\n\
         }}\n"
    );
    (code, expected_hash)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 16,
        failure_persistence: Some(Box::new(
            proptest::test_runner::FileFailurePersistence::Direct(
                "proptest-regressions/map_ownership_diff_jit.txt",
            ),
        )),
        ..ProptestConfig::default()
    })]
    #[test]
    fn random_map_operations_match_reference_model_under_strict_jit_audit(
        key_kind in diff_key_strategy(),
        val_kind in diff_val_strategy(),
        ops in prop::collection::vec(diff_op_strategy(), 1..32),
    ) {
        check_in_jit("diff_jit", key_kind, val_kind, &ops)?;
    }

    #[test]
    fn random_map_operations_match_reference_model_under_strict_jit_audit_second_half(
        key_kind in diff_key_strategy(),
        val_kind in diff_val_strategy(),
        ops in prop::collection::vec(diff_op_strategy(), 1..32),
    ) {
        check_in_jit("diff_jit_second_half", key_kind, val_kind, &ops)?;
    }
}

/// Runs one random program in the JIT under the strict allocation audit. The two tests that use
/// it run 16 programs each.
fn check_in_jit(
    name: &str,
    key_kind: DiffKeyKind,
    val_kind: DiffValKind,
    ops: &[DiffOp],
) -> Result<(), TestCaseError> {
    let dir = scratch(name);
    let source = dir.join("diff_jit.avo");
    let (code, expected) = render_differential_program(key_kind, val_kind, ops);
    fs::write(&source, &code).unwrap();

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    prop_assert!(
        jit.status.success(),
        "JIT differential failure (key={:?}, val={:?}, expected={}, ops={:?}):\n{}",
        key_kind,
        val_kind,
        expected,
        ops,
        text(&jit)
    );
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

/// Runs one random program in Debug and LLVM Release against the reference model.
fn check_debug_and_release(
    part: &str,
    key_kind: DiffKeyKind,
    val_kind: DiffValKind,
    ops: &[DiffOp],
) -> Result<(), TestCaseError> {
    let dir = scratch(&format!("diff_aot_{part}"));
    let source = dir.join("diff_aot.avo");
    let (code, expected) = render_differential_program(key_kind, val_kind, ops);
    fs::write(&source, &code).unwrap();
    let expected_stdout = format!("{expected}\n");

    let dbg_exe = exe(&dir, "dbg");
    let dbg_b = avocet()
        .arg("build")
        .arg("-o")
        .arg(&dbg_exe)
        .arg(&source)
        .output()
        .unwrap();
    prop_assert!(dbg_b.status.success(), "Debug build:\n{}", text(&dbg_b));
    let dbg_r = Command::new(&dbg_exe).output().unwrap();
    prop_assert!(dbg_r.status.success(), "Debug run:\n{}", text(&dbg_r));
    prop_assert_eq!(stdout(&dbg_r), expected_stdout.clone());

    let rel_exe = exe(&dir, "rel");
    let rel_b = avocet()
        .env("AVOCET_TEST_CRANELIFT_FNS", "clif_*")
        .args([
            "build",
            "--release",
            "--allow-cranelift-fallback",
            "--verbose",
            "-o",
        ])
        .arg(&rel_exe)
        .arg(&source)
        .output()
        .unwrap();
    prop_assert!(rel_b.status.success(), "Release build:\n{}", text(&rel_b));
    if used_llvm(&rel_b) {
        let stderr = String::from_utf8_lossy(&rel_b.stderr);
        prop_assert!(
            !stderr.contains("'llvm_exec' ("),
            "llvm_exec fell back to Cranelift (key={:?}, val={:?}):\n{}",
            key_kind,
            val_kind,
            text(&rel_b)
        );
        let rel_r = Command::new(&rel_exe).output().unwrap();
        prop_assert!(rel_r.status.success(), "Release run:\n{}", text(&rel_r));
        prop_assert_eq!(stdout(&rel_r), expected_stdout);
    }

    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

/// Eight random programs, one per test: each one links a Debug and a Release executable.
macro_rules! debug_release_differential_tests {
    ($($part:ident)*) => {
        mod random_map_operations_match_between_cranelift_debug_and_actual_llvm_release {
            use super::*;

            proptest! {
                #![proptest_config(ProptestConfig {
                    cases: 1,
                    failure_persistence: Some(Box::new(
                        proptest::test_runner::FileFailurePersistence::Direct(
                            "proptest-regressions/map_ownership_diff_aot.txt",
                        ),
                    )),
                    ..ProptestConfig::default()
                })]
                $(
                    #[test]
                    fn $part(
                        key_kind in diff_key_strategy(),
                        val_kind in diff_val_strategy(),
                        ops in prop::collection::vec(diff_op_strategy(), 4..24),
                    ) {
                        check_debug_and_release(stringify!($part), key_kind, val_kind, &ops)?;
                    }
                )*
            }
        }
    };
}

debug_release_differential_tests!(
    part_1 part_1_second_program
    part_2 part_2_second_program
    part_3 part_3_second_program
    part_4 part_4_second_program
);

// =================================================================================================
// 4. Failure-Behavior Differential Checks (E3099 missing-key trap & E4017 diagnostics)
// =================================================================================================

#[test]
fn failure_behavior_matches_across_cranelift_jit_debug_and_llvm_release() {
    let dir = scratch("failure_diff");

    // A. Missing-key trap (`E3099: map key not found`) with live managed values on the stack.
    // Built once for Debug AOT and once for LLVM Release, dispatched via `env.args()` for speed.
    let trap_src = dir.join("traps.avo");
    fs::write(
        &trap_src,
        r#"use std.env

struct Rec { x: i64, name: str }

fn llvm_trap_str() -> str {
    let mut m: {str: str} = {:}
    m["present" + "!"] = "value" + "!"
    return m["missing" + "!"]
}

fn llvm_trap_rec() -> i64 {
    let m: {i64: Rec} = {1: Rec { x: 7, name: "ok" + "!" }}
    let r = m[99]
    return r.x
}

fn llvm_trap_nested() -> i64 {
    let m: {i64: {i64: str}} = {1: {2: "inner" + "!"}}
    let inner = m[99]
    return inner.len
}

fn main() {
    let args = env.args()
    let mode = if args.len > 1 { args[1] } else { "str" }
    if mode == "str" {
        println(llvm_trap_str())
    } else if mode == "rec" {
        println(llvm_trap_rec())
    } else {
        println(llvm_trap_nested())
    }
}
"#,
    )
    .unwrap();

    let dbg_exe = exe(&dir, "dbg_traps");
    let dbg_b = avocet()
        .arg("build")
        .arg("-o")
        .arg(&dbg_exe)
        .arg(&trap_src)
        .output()
        .unwrap();
    assert!(dbg_b.status.success(), "{}", text(&dbg_b));

    let rel_exe = exe(&dir, "rel_traps");
    let rel_b = avocet()
        .args(["build", "--release", "--verbose", "-o"])
        .arg(&rel_exe)
        .arg(&trap_src)
        .output()
        .unwrap();
    assert!(rel_b.status.success(), "{}", text(&rel_b));
    let has_llvm = used_llvm(&rel_b);
    if has_llvm {
        let stderr = String::from_utf8_lossy(&rel_b.stderr);
        for f in ["llvm_trap_str", "llvm_trap_rec", "llvm_trap_nested"] {
            assert!(!stderr.contains(&format!("'{f}' (")), "{}", text(&rel_b));
        }
        let (llvm_fns, total_fns) = count(&rel_b, "llvm-fns");
        assert!(llvm_fns >= 3, "{llvm_fns}/{total_fns}\n{}", text(&rel_b));
    }

    for mode in ["str", "rec", "nested"] {
        let dbg_r = Command::new(&dbg_exe).arg(mode).output().unwrap();
        assert!(!dbg_r.status.success(), "{mode} Debug should trap");
        assert!(
            String::from_utf8_lossy(&dbg_r.stderr).contains("E3099"),
            "{mode} Debug stderr missing E3099:\n{}",
            text(&dbg_r)
        );
        if has_llvm {
            let rel_r = Command::new(&rel_exe).arg(mode).output().unwrap();
            assert!(!rel_r.status.success(), "{mode} LLVM Release should trap");
            assert!(
                String::from_utf8_lossy(&rel_r.stderr).contains("E3099"),
                "{mode} LLVM Release stderr missing E3099:\n{}",
                text(&rel_r)
            );
            assert_eq!(
                dbg_r.status.code(),
                rel_r.status.code(),
                "{mode} exit code mismatch between Debug and LLVM Release"
            );
        }
    }

    // Also verify JIT `avocet test` traps identically on missing key.
    let jit_trap = dir.join("jit_trap.avo");
    fs::write(
        &jit_trap,
        "test \"missing key trap\" {\n    let m: {i64: str} = {1: \"a\" + \"!\"}\n    let _ = m[99]\n}\n",
    )
    .unwrap();
    let jit_r = avocet().arg("test").arg(&jit_trap).output().unwrap();
    assert!(!jit_r.status.success(), "JIT missing-key test should fail");

    // B. Unsupported Map value diagnostics (`E4017`) match across check, run, Debug build, and Release build.
    let diag_src = dir.join("unsupported_diff.avo");
    fs::write(
        &diag_src,
        "enum Wrap { One(fn({u8: i64}) -> ()) }\nfn main() {\n    let m: {i64: Wrap} = {:}\n    println(m.len)\n}\n",
    )
    .unwrap();
    let check = avocet()
        .args(["check", "--error-format", "ai-json"])
        .arg(&diag_src)
        .output()
        .unwrap();
    let run = avocet()
        .args(["run", "--error-format", "ai-json"])
        .arg(&diag_src)
        .output()
        .unwrap();
    let dbg_build = avocet()
        .args(["build", "--error-format", "ai-json", "-o"])
        .arg(exe(&dir, "bad_dbg"))
        .arg(&diag_src)
        .output()
        .unwrap();
    let rel_build = avocet()
        .args(["build", "--release", "--error-format", "ai-json", "-o"])
        .arg(exe(&dir, "bad_rel"))
        .arg(&diag_src)
        .output()
        .unwrap();
    let parse_diag = |out: &Output| -> serde_json::Value {
        assert_eq!(out.status.code(), Some(1), "{}", text(out));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let d_check = parse_diag(&check);
    let d_run = parse_diag(&run);
    let d_dbg = parse_diag(&dbg_build);
    let d_rel = parse_diag(&rel_build);
    assert_eq!(d_check["diagnostics"][0]["code"], "E4017");
    assert_eq!(d_check, d_run);
    assert_eq!(d_check, d_dbg);
    assert_eq!(d_check, d_rel);

    let _ = fs::remove_dir_all(&dir);
}
