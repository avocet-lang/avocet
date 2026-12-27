//! Week 49 `std.core` / `std.collections` / `std.arena` end-to-end suite.
//!
//! 1. The inline tests of the collection, string, formatting and arena UI files and of the
//!    new recipes pass on the Cranelift JIT (`avocet test`).
//! 2. The same APIs produce identical output from the Debug (Cranelift AOT) and `--release`
//!    native binaries.
//! 3. The arena graph benchmark (`tests/benchmarks/cpu/arena_graph.avo`) runs natively and
//!    reports the closed-form BFS checksum; a speed test prints its wall time.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Instant;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives under <root>/crates/avocet-cli")
        .to_path_buf()
}

fn avocet() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_avocet"));
    cmd.current_dir(workspace_root());
    cmd
}

fn assert_success(out: &Output, what: &str) {
    assert!(
        out.status.success(),
        "{what} failed ({:?})\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

#[test]
fn collection_string_and_arena_tests_pass_on_the_jit() {
    for (file, tests) in [
        ("tests/ui/pass/std_core_collections.avo", 7),
        ("tests/ui/pass/std_arena_graph.avo", 4),
        ("examples/recipes/09-text-report.avo", 1),
        ("examples/recipes/10-arena-cycle.avo", 2),
    ] {
        let out = avocet().args(["test", file]).output().unwrap();
        assert_success(&out, &format!("avocet test {file}"));
        let text = stdout(&out);
        assert!(
            text.contains(&format!("{tests} passed; 0 failed")),
            "{file}: {text}"
        );
    }
}

#[test]
fn text_report_recipe_matches_between_debug_and_release_binaries() {
    let expected = "\
skip dave
alice |  12|000c
carol |   7|0007
bob   |   7|0007
ALICE CAROL BOB
total=26 max=12
brown,fox,quick,the 3.142 2.5
len=2 stale=false reused=true gen=2
dangling=true
";
    let file = "examples/recipes/09-text-report.avo";
    let debug = avocet().args(["run", file]).output().unwrap();
    assert_success(&debug, "avocet run (debug)");
    assert_eq!(stdout(&debug), expected);
    let release = avocet()
        .args(["run", "--release", "--allow-cranelift-fallback", file])
        .output()
        .unwrap();
    assert_success(&release, "avocet run --release");
    assert_eq!(stdout(&release), expected);

    let cycle = avocet()
        .args(["run", "examples/recipes/10-arena-cycle.avo"])
        .output()
        .unwrap();
    assert_success(&cycle, "avocet run 10-arena-cycle.avo");
    assert_eq!(stdout(&cycle), "cycle sum=40\n");
}

/// Builds the arena graph benchmark in Debug and Release, runs it `runs` times and checks its
/// output. Returns the median wall times in milliseconds.
fn run_arena_graph(runs: usize) -> [f64; 2] {
    let file = "tests/benchmarks/cpu/arena_graph.avo";
    [false, true].map(|release| {
        let exe = std::env::temp_dir().join(format!(
            "avocet_w49_arena_graph_{}_{}{}",
            std::process::id(),
            u8::from(release),
            std::env::consts::EXE_SUFFIX
        ));
        let mut build = avocet();
        build.args(["build", file, "-o"]).arg(&exe);
        if release {
            build.arg("--release");
        }
        assert_success(&build.output().unwrap(), "avocet build arena_graph.avo");
        let mut times = Vec::new();
        let mut text = String::new();
        for _ in 0..runs {
            let t0 = Instant::now();
            let out = Command::new(&exe).output().unwrap();
            times.push(t0.elapsed().as_secs_f64() * 1e3);
            assert_success(&out, "arena_graph binary");
            text = stdout(&out);
        }
        assert_eq!(text, "vertices=14400 bfs_sum=1713600 ok=true\n");
        times.sort_by(f64::total_cmp);
        let _ = std::fs::remove_file(&exe);
        times[runs / 2]
    })
}

#[test]
fn arena_graph_benchmark_reports_the_closed_form_checksum() {
    run_arena_graph(1);
}

#[test]
#[ignore = "speed test: run tools/run-local-tests.py --speed"]
fn arena_graph_benchmark_wall_time() {
    let [debug, release] = run_arena_graph(5);
    println!(
        "arena_graph 120x120 grid, 20 BFS rounds, median of 5: debug {debug:.1} ms, release {release:.1} ms"
    );
}

fn rfc0023_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_rfc0023_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Generation u32::MAX - 1 -> u32::MAX -> Retired, skipping retired slot on reuse & COW.
#[test]
fn rfc0023_generation_retirement_matches_across_backends() {
    let dir = rfc0023_dir("retire");
    let retire_src = dir.join("retire.avo");
    std::fs::write(
        &retire_src,
        r#"struct Node { value: i64, tag: str }

fn run_retire() -> i64 {
    let mut pool = Pool.new<Node>()
    let id1 = pool.insert(Node { value: 10, tag: "a" + "!" })
    assert id1.index == 0
    assert id1.generation == 4294967294
    assert pool.remove(id1) != none

    // Reuses slot 0 at u32::MAX
    let id2 = pool.insert(Node { value: 20, tag: "b" + "!" })
    assert id2.index == 0
    assert id2.generation == 4294967295
    assert id1 != id2
    assert pool.get(id1) == none

    // Removing Live(u32::MAX) retires slot 0 permanently; stale ID preserves equality but fails validity.
    let removed = pool.remove(id2)
    assert removed != none
    let id2_copy = id2
    assert id2 == id2_copy
    assert pool.get(id2) == none
    assert not pool.contains(id2)
    assert not pool.set(id2, Node { value: 99, tag: "x" })
    assert pool.remove(id2) == none

    // COW copy preserves retired slot 0; next insert must use fresh slot index 1.
    let mut cow_copy = pool
    let id3 = pool.insert(Node { value: 30, tag: "c" + "!" })
    let id3_cow = cow_copy.insert(Node { value: 40, tag: "d" + "!" })
    assert id3.index == 1
    assert id3_cow.index == 1
    assert id3 != id2
    return i64(id3.index) * 100 + i64(id3_cow.index) * 10 + pool.len
}

test "rfc0023 retirement" {
    assert run_retire() == 111
}

pub fn main() {
    println(run_retire())
}
"#,
    )
    .unwrap();

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .env("AVOCET_TEST_POOL_INITIAL_GENERATION", "4294967294")
        .arg("test")
        .arg(&retire_src)
        .output()
        .unwrap();
    assert_success(&jit, "rfc0023 retirement jit");

    for release in [false, true] {
        let exe = dir.join(format!(
            "retire_{}{}",
            u8::from(release),
            std::env::consts::EXE_SUFFIX
        ));
        let mut build = avocet();
        build.arg("build");
        if release {
            build.args(["--release", "--verbose"]);
        }
        let built = build.arg("-o").arg(&exe).arg(&retire_src).output().unwrap();
        assert_success(&built, "rfc0023 retirement build");
        if release && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_some() {
            let summary = stdout(&built);
            assert!(summary.contains("LLVM -O3:"), "{summary}");
            let counts = summary
                .split("llvm-fns=")
                .nth(1)
                .and_then(|s| s.split([']', '\n', ' ']).next())
                .and_then(|s| s.split_once('/'))
                .expect("llvm-fns count");
            assert_eq!(counts.0, counts.1, "{summary}");
        }
        let run = Command::new(&exe)
            .env("AVOCET_TEST_POOL_INITIAL_GENERATION", "4294967294")
            .output()
            .unwrap();
        assert_success(&run, "rfc0023 retirement run");
        assert_eq!(stdout(&run), "111\n");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// E3026 pool_slot_identity_exhausted in Pool.insert across JIT, Debug, and LLVM Release.
#[test]
fn rfc0023_slot_exhaustion_traps_match_across_backends() {
    let dir = rfc0023_dir("slot");
    let slot_src = dir.join("slot_exhausted.avo");
    std::fs::write(
        &slot_src,
        r#"struct Item { label: str }

fn trigger() -> i64 {
    let mut pool = Pool.new<Item>()
    let a = pool.insert(Item { label: "a" + "1" })
    let b = pool.insert(Item { label: "b" + "2" })
    let _ = pool.remove(a)
    let _ = pool.remove(b)
    let _c = pool.insert(Item { label: "c" + "3" })
    return pool.len
}

test "slot exhausted" {
    let _ = trigger()
}

pub fn main() {
    println(trigger())
}
"#,
    )
    .unwrap();

    let jit_slot = avocet()
        .env("AVOCET_TEST_POOL_INITIAL_GENERATION", "4294967295")
        .env("AVOCET_TEST_POOL_MAX_SLOTS", "2")
        .args(["test", "--error-format=ai-json"])
        .arg(&slot_src)
        .output()
        .unwrap();
    assert!(!jit_slot.status.success(), "{}", stdout(&jit_slot));
    let report: serde_json::Value = serde_json::from_slice(&jit_slot.stdout).unwrap();
    assert_eq!(report["diagnostics"][0]["code"], "E3026", "{report}");
    assert_eq!(
        report["diagnostics"][0]["category"], "pool_slot_identity_exhausted",
        "{report}"
    );
    assert!(
        report["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("Pool.insert"),
        "{report}"
    );
    assert_eq!(report["diagnostics"][0]["spans"][0]["line"], 9, "{report}");

    for release in [false, true] {
        let exe = dir.join(format!(
            "slot_{}{}",
            u8::from(release),
            std::env::consts::EXE_SUFFIX
        ));
        let mut build = avocet();
        build.arg("build");
        if release {
            build.arg("--release");
        }
        let built = build.arg("-o").arg(&exe).arg(&slot_src).output().unwrap();
        assert_success(&built, "slot_exhausted build");
        let run = Command::new(&exe)
            .env("AVOCET_TEST_POOL_INITIAL_GENERATION", "4294967295")
            .env("AVOCET_TEST_POOL_MAX_SLOTS", "2")
            .output()
            .unwrap();
        assert_eq!(run.status.code(), Some(101));
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(
            stderr.contains("E3026 pool_slot_identity_exhausted: Pool.insert"),
            "{stderr}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// E3026 pool_identity_exhausted across JIT, Debug, and LLVM Release.
fn check_pool_identity_exhaustion(op_name: &str, second_ctor: &str) {
    let dir = rfc0023_dir(op_name);
    let pool_src = dir.join(format!("{}.avo", op_name.replace('.', "_")));
    std::fs::write(
        &pool_src,
        format!(
            r#"fn trigger() -> i64 {{
    let p1 = Pool.new<i64>()
    let p2 = {second_ctor}
    return p1.len + p2.len
}}

test "pool id exhausted" {{
    let _ = trigger()
}}

pub fn main() {{
    println(trigger())
}}
"#
        ),
    )
    .unwrap();

    let jit_pool = avocet()
        .env("AVOCET_TEST_POOL_ID_LIMIT", "1")
        .args(["test", "--error-format=ai-json"])
        .arg(&pool_src)
        .output()
        .unwrap();
    assert!(!jit_pool.status.success(), "{}", stdout(&jit_pool));
    let report: serde_json::Value = serde_json::from_slice(&jit_pool.stdout).unwrap();
    assert_eq!(report["diagnostics"][0]["code"], "E3026", "{report}");
    assert_eq!(
        report["diagnostics"][0]["category"], "pool_identity_exhausted",
        "{report}"
    );
    assert!(
        report["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains(op_name),
        "{report}"
    );
    assert_eq!(report["diagnostics"][0]["spans"][0]["line"], 3, "{report}");

    for release in [false, true] {
        let exe = dir.join(format!(
            "{}_{}{}",
            op_name.replace('.', "_"),
            u8::from(release),
            std::env::consts::EXE_SUFFIX
        ));
        let mut build = avocet();
        build.arg("build");
        if release {
            build.arg("--release");
        }
        let built = build.arg("-o").arg(&exe).arg(&pool_src).output().unwrap();
        assert_success(&built, "pool_exhausted build");
        let run = Command::new(&exe)
            .env("AVOCET_TEST_POOL_ID_LIMIT", "1")
            .output()
            .unwrap();
        assert_eq!(run.status.code(), Some(101));
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(
            stderr.contains(&format!("E3026 pool_identity_exhausted: {op_name}")),
            "{stderr}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rfc0023_pool_exhaustion_in_new_traps_match_across_backends() {
    check_pool_identity_exhaustion("Pool.new", "Pool.new<i64>()");
}

#[test]
fn rfc0023_pool_exhaustion_in_with_capacity_traps_match_across_backends() {
    check_pool_identity_exhaustion("Pool.with_capacity", "Pool.with_capacity<i64>(4)");
}
