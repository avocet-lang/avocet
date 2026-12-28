//! Hotfix 24a: recursive enums in LLVM Release (`docs/hotfix/2026-12-28-llvm-recursive-enum.md`).
//!
//! Verifies across JIT (`avocet test` / `avocet run` with `AVOCET_STRICT_ALLOC_AUDIT=1`),
//! Debug AOT (`avocet build`), and strict LLVM Release (`avocet build --release` with zero
//! Cranelift fallback):
//! 1. Direct, struct-variant, struct-mediated (+ COW), struct-list-mediated (+ COW), mutually
//!    recursive, existing list-recursive `Column([UiNode<M>])`, generic, and Option/Tuple/Map
//!    recursive enums match across all backends with zero leaks or double-frees.
//! 2. Depth 1,000,000 creation and drop (iterative construction, deferred drop reclamation)
//!    succeeds without stack overflow across JIT, Debug, and Release.
//! 3. Unsupported recursive enum shapes (polymorphic recursion, unsupported Map keys, stored
//!    scoped capabilities) are rejected with source-located diagnostics in `check` and `build`.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "avocet_recursive_enum_{name}_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn exe(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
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

fn assert_all_llvm(build: &Output) {
    let summary = stdout(build);
    assert!(
        summary.contains("LLVM -O3:"),
        "expected LLVM -O3 compilation\n{}",
        text(build)
    );
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(
        !stderr.contains("to Cranelift"),
        "unexpected Cranelift fallback\n{}",
        text(build)
    );
    let counts = summary
        .split("llvm-fns=")
        .nth(1)
        .and_then(|rest| rest.split([']', '\n', ' ']).next())
        .and_then(|pair| pair.split_once('/'))
        .unwrap_or_else(|| panic!("missing llvm-fns summary\n{}", text(build)));
    assert_eq!(
        counts.0,
        counts.1,
        "unexpected Cranelift fallback\n{}",
        text(build)
    );
}

#[cfg(feature = "map-counters")]
fn assert_balanced_alloc_counters(out: &Output, label: &str) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let line = stderr
        .lines()
        .find_map(|line| line.strip_prefix("AVOCET_MAP_COUNTERS "))
        .unwrap_or_else(|| panic!("{label}: missing AVOCET_MAP_COUNTERS line\n{}", text(out)));
    let counts: serde_json::Value = serde_json::from_str(line).unwrap();
    assert!(
        counts["alloc_count"].as_u64().unwrap() > 0,
        "{label}: expected heap allocations: {counts}"
    );
    assert_eq!(
        counts["alloc_count"], counts["free_count"],
        "{label}: alloc/free mismatch: {counts}"
    );
    assert_eq!(counts["live_objects"], 0, "{label}: leak: {counts}");
    assert_eq!(counts["live_bytes"], 0, "{label}: leaked bytes: {counts}");
}

#[cfg(not(feature = "map-counters"))]
fn assert_balanced_alloc_counters(_out: &Output, _label: &str) {}

#[test]
fn recursive_enums_fixture_matches_across_jit_debug_and_llvm_release() {
    let source = repo().join("tests/llvm_values/recursive_enums.avo");
    let dir = scratch("fixture");
    let expected = "\
direct 6 6 3
named -7 7
via 41 31
list 20 12
mutual -9 -15
ui 36
generic 30 10 7 hi
opt 106
tup 12
map 4 15 2
";

    let check = avocet().arg("check").arg(&source).output().unwrap();
    assert!(check.status.success(), "check failed\n{}", text(&check));

    // 1. JIT inline tests with strict allocation audit.
    let jit_test = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        jit_test.status.success(),
        "JIT test failed\n{}",
        text(&jit_test)
    );

    // 2. JIT `run` stdout parity.
    let jit_run = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        jit_run.status.success(),
        "JIT run failed\n{}",
        text(&jit_run)
    );
    assert_eq!(stdout(&jit_run), expected, "JIT stdout mismatch");

    // 3. Debug AOT build + run.
    let debug_bin = exe(&dir, "recursive_enums_debug");
    let build_dbg = avocet()
        .args(["build", "-o"])
        .arg(&debug_bin)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        build_dbg.status.success(),
        "Debug build failed\n{}",
        text(&build_dbg)
    );
    let run_dbg = Command::new(&debug_bin)
        .env("AVOCET_DUMP_MAP_COUNTERS", "1")
        .output()
        .unwrap();
    assert!(
        run_dbg.status.success(),
        "Debug run failed\n{}",
        text(&run_dbg)
    );
    assert_eq!(stdout(&run_dbg), expected, "Debug stdout mismatch");
    assert_balanced_alloc_counters(&run_dbg, "debug");

    // 4. Strict LLVM Release build (zero Cranelift fallback) + IR check + run.
    let release_bin = exe(&dir, "recursive_enums_release");
    let ir_path = dir.join("recursive_enums.ll");
    let build_rel = avocet()
        .args(["build", "--release", "--verbose", "--emit-llvm-ir"])
        .arg(&ir_path)
        .arg("-o")
        .arg(&release_bin)
        .arg(&source)
        .output()
        .unwrap();
    if !build_rel.status.success()
        && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
        && String::from_utf8_lossy(&build_rel.stderr).contains("LLVM compiler unavailable")
    {
        let _ = fs::remove_dir_all(&dir);
        return;
    }
    assert!(
        build_rel.status.success(),
        "Release build failed\n{}",
        text(&build_rel)
    );
    assert_all_llvm(&build_rel);

    let ir = fs::read_to_string(&ir_path).unwrap();
    assert!(ir.contains("call i1 @avocet_drop_deferred("), "{ir}");
    assert!(
        ir.contains("call void @avocet_enqueue_deferred_child("),
        "{ir}"
    );
    assert!(ir.contains("call i1 @avocet_list_drop_boxed("), "{ir}");
    assert!(ir.contains("call void @avocet_list_drop_sized("), "{ir}");

    let run_rel = Command::new(&release_bin)
        .env("AVOCET_DUMP_MAP_COUNTERS", "1")
        .output()
        .unwrap();
    assert!(
        run_rel.status.success(),
        "Release run failed\n{}",
        text(&run_rel)
    );
    assert_eq!(stdout(&run_rel), expected, "Release stdout mismatch");
    assert_balanced_alloc_counters(&run_rel, "release");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn deep_recursive_enum_depth_1m_drops_without_stack_overflow() {
    let dir = scratch("deep_1m");
    let source = dir.join("deep_recursive_enum.avo");
    // Build depth 1,000,000 iteratively (no recursive Avocet calls) so stack usage measures
    // construction and deferred-drop reclamation rather than recursive `match` traversal.
    let code = r#"
pub enum Op {
    Leaf
    Neg(Op)
}

pub struct ViaNode {
    pub op: ViaOp
    pub id: i64
}

pub enum ViaOp {
    Leaf
    Neg(ViaNode)
}

pub enum Expr {
    Lit(i64)
    Neg(Term)
}

pub enum Term {
    One
    Wrap(Expr)
}

fn direct_depth_1m() -> i64 {
    let mut cur = Op.Leaf
    let mut i = 0
    while i < 1000000 {
        cur = Op.Neg(cur)
        i += 1
    }
    let mut peeled = 0
    while peeled < 5 {
        cur = match cur {
            Op.Neg(inner) => inner
            Op.Leaf => Op.Leaf
        }
        peeled += 1
    }
    let tag = match cur {
        Op.Neg(_) => 1
        Op.Leaf => 0
    }
    // Dropping `cur` reclaims the remaining 999,996 boxes via `avocet_drop_deferred`.
    return i + peeled * 10 + tag
}

fn via_struct_depth_1m_boxes() -> i64 {
    let mut cur = ViaOp.Leaf
    let mut i = 0
    while i < 500000 {
        cur = ViaOp.Neg(ViaNode { op: cur, id: i })
        i += 1
    }
    return match cur {
        ViaOp.Neg(n) => n.id
        ViaOp.Leaf => -1
    }
}

fn mutual_depth_1m_boxes() -> i64 {
    let mut cur = Expr.Lit(42)
    let mut i = 0
    while i < 500000 {
        cur = Expr.Neg(Term.Wrap(cur))
        i += 1
    }
    return match cur {
        Expr.Neg(t) => match t {
            Term.Wrap(_) => i
            Term.One => -1
        }
        Expr.Lit(v) => v
    }
}

pub fn main() {
    // Touch a tiny Map so `AVOCET_DUMP_MAP_COUNTERS=1` emits process-exit allocation totals.
    let marker: {i64: i64} = {0: 1}
    let a = direct_depth_1m()
    let b = via_struct_depth_1m_boxes()
    let c = mutual_depth_1m_boxes()
    println("{a} {b} {c} {marker.len}")
}

test "deep_1m_direct_and_mutual_no_overflow_or_leak" {
    assert direct_depth_1m() == 1000051
    assert via_struct_depth_1m_boxes() == 499999
    assert mutual_depth_1m_boxes() == 500000
}
"#;
    fs::write(&source, code).unwrap();
    let expected = "1000051 499999 500000 1\n";

    // 1. JIT inline test with strict allocation audit.
    let jit_test = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        jit_test.status.success(),
        "JIT deep 1M test failed\n{}",
        text(&jit_test)
    );

    // 2. Debug AOT build + run.
    let debug_bin = exe(&dir, "deep_1m_debug");
    let build_dbg = avocet()
        .args(["build", "-o"])
        .arg(&debug_bin)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        build_dbg.status.success(),
        "Debug deep 1M build failed\n{}",
        text(&build_dbg)
    );
    let run_dbg = Command::new(&debug_bin)
        .env("AVOCET_DUMP_MAP_COUNTERS", "1")
        .output()
        .unwrap();
    assert!(
        run_dbg.status.success(),
        "Debug deep 1M run failed\n{}",
        text(&run_dbg)
    );
    assert_eq!(stdout(&run_dbg), expected);
    assert_balanced_alloc_counters(&run_dbg, "deep_1m_debug");

    // 3. Strict LLVM Release build + run.
    let release_bin = exe(&dir, "deep_1m_release");
    let build_rel = avocet()
        .args(["build", "--release", "--verbose", "-o"])
        .arg(&release_bin)
        .arg(&source)
        .output()
        .unwrap();
    if !build_rel.status.success()
        && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
        && String::from_utf8_lossy(&build_rel.stderr).contains("LLVM compiler unavailable")
    {
        let _ = fs::remove_dir_all(&dir);
        return;
    }
    assert!(
        build_rel.status.success(),
        "Release deep 1M build failed\n{}",
        text(&build_rel)
    );
    assert_all_llvm(&build_rel);

    let run_rel = Command::new(&release_bin)
        .env("AVOCET_DUMP_MAP_COUNTERS", "1")
        .output()
        .unwrap();
    assert!(
        run_rel.status.success(),
        "Release deep 1M run failed\n{}",
        text(&run_rel)
    );
    assert_eq!(stdout(&run_rel), expected);
    assert_balanced_alloc_counters(&run_rel, "deep_1m_release");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unsupported_recursive_enum_shapes_report_source_located_diagnostics() {
    let dir = scratch("unsupported");
    let cases = [
        (
            "poly_rec.avo",
            "pub enum Poly<T> {\n    Nil\n    More(Poly<[T]>)\n}\n\npub fn main() {\n    let x: Poly<i64> = Poly.Nil\n    let _ = x\n}\n",
            "E4017",
            "storage planning limit",
        ),
        (
            "bad_map_key.avo",
            "pub enum BadMap {\n    Leaf\n    Hold({f64: BadMap})\n}\n\npub fn main() {\n    let x = BadMap.Leaf\n    let _ = x\n}\n",
            "E4017",
            "unsupported Map key",
        ),
        (
            "scoped_rec.avo",
            "pub enum BadScoped {\n    Leaf\n    Hold(TaskScope, BadScoped)\n}\n\npub fn main() {\n    let x = BadScoped.Leaf\n    let _ = x\n}\n",
            "E2044",
            "TaskScope",
        ),
    ];

    for (file, code, expected_code, expected_fragment) in cases {
        let path = dir.join(file);
        fs::write(&path, code).unwrap();
        let out_bin = exe(&dir, file.trim_end_matches(".avo"));
        let mut reports = Vec::new();
        for mode in ["check", "build", "release"] {
            let mut cmd = avocet();
            match mode {
                "check" => {
                    cmd.args(["check", "--error-format", "ai-json"]).arg(&path);
                }
                "build" => {
                    cmd.args(["build", "--error-format", "ai-json", "-o"])
                        .arg(&out_bin)
                        .arg(&path);
                }
                _ => {
                    cmd.args(["build", "--release", "--error-format", "ai-json", "-o"])
                        .arg(&out_bin)
                        .arg(&path);
                }
            }
            let out = cmd.output().unwrap();
            assert_eq!(
                out.status.code(),
                Some(1),
                "{mode} {file} must fail\n{}",
                text(&out)
            );
            let report: serde_json::Value = serde_json::from_slice(&out.stdout)
                .unwrap_or_else(|e| panic!("{mode} {file}: invalid ai-json: {e}\n{}", text(&out)));
            let diags = report["diagnostics"].as_array().unwrap();
            assert!(!diags.is_empty(), "{mode} {file}: {report}");
            assert!(
                diags.iter().any(|d| {
                    let code_ok = d["code"].as_str() == Some(expected_code);
                    let msg_ok = d["message"]
                        .as_str()
                        .is_some_and(|m| m.contains(expected_fragment));
                    let span_ok = d["spans"].as_array().is_some_and(|spans| {
                        spans.iter().any(|s| s["line"].as_u64().unwrap_or(0) >= 1)
                    });
                    code_ok && msg_ok && span_ok
                }),
                "{mode} {file}: expected {expected_code} with '{expected_fragment}' and source span\n{report}"
            );
            reports.push(report);
        }
        assert_eq!(reports[0], reports[1], "{file}: check vs build");
        assert_eq!(reports[0], reports[2], "{file}: check vs release");
    }

    let _ = fs::remove_dir_all(&dir);
}
