//! RFC-0019 structural equality through generated MIR equality functions (DESIGN-FE-003) on
//! the Cranelift JIT, Cranelift Debug/AOT, the actual LLVM Release backend and WASM.
//!
//! The values compared here hold their payloads in boxes, which an address comparison
//! reported as different; recursive Records compare deeper than the native stack.
//! `AVOCET_REQUIRE_WASMTIME` turns a missing Wasmtime into a failure.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "avocet_lang6_eq_functions_{name}_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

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

fn exe(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// Runs the inline tests with the strict JIT allocation audit, which fails on a leaked or
/// doubly released value.
fn jit_tests_pass(source: &Path) {
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    assert!(
        String::from_utf8_lossy(&jit.stdout).contains(" 0 failed"),
        "{}",
        text(&jit)
    );
}

/// Builds and runs `source` with Cranelift Debug/AOT and returns its standard output.
fn debug_stdout(source: &Path, dir: &Path) -> Vec<u8> {
    let binary = exe(dir, "debug");
    let build = avocet()
        .args(["build", "-o"])
        .arg(&binary)
        .arg(source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", text(&build));
    let run = Command::new(&binary).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    run.stdout
}

/// Builds `source` for Release, asserts that LLVM compiled every function but those of
/// `fallbacks` (`(function, operation)` pairs left to Cranelift for reasons unrelated to
/// equality), including every generated equality function as an internal definition that
/// LLVM may inline, and returns the program's standard output.
fn llvm_release_stdout(source: &Path, dir: &Path, fallbacks: &[(&str, &str)]) -> Vec<u8> {
    let binary = exe(dir, "release");
    let ir = dir.join("release.ll");
    let build = avocet()
        .args(["build", "--release", "--verbose", "--emit-llvm-ir"])
        .arg(&ir)
        .arg("-o")
        .arg(&binary)
        .arg(source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", text(&build));
    let summary = String::from_utf8_lossy(&build.stdout);
    let (llvm, total) = summary
        .split("llvm-fns=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|counts| counts.split_once('/'))
        .unwrap_or_else(|| panic!("no LLVM function count\n{}", text(&build)));
    let (llvm, total): (usize, usize) = (llvm.parse().unwrap(), total.parse().unwrap());
    assert_eq!(llvm + fallbacks.len(), total, "{}", text(&build));
    let stderr = String::from_utf8_lossy(&build.stderr);
    for (function, operation) in fallbacks {
        assert!(
            stderr.contains(&format!("'{function}' (operation '{operation}")),
            "{}",
            text(&build)
        );
    }
    assert!(!stderr.contains("'__eq$"), "{}", text(&build));
    let ir = fs::read_to_string(&ir).unwrap();
    // Every LLVM function also has an exported word-ABI bridge for Cranelift callers; the
    // native definition itself is internal and an inlining candidate.
    let definitions: Vec<&str> = ir
        .lines()
        .filter(|line| line.starts_with("define ") && line.contains("@avocet_native___eq$"))
        .collect();
    assert!(!definitions.is_empty(), "{ir}");
    assert!(
        definitions
            .iter()
            .all(|line| line.starts_with("define internal ")
                && (line.contains("inlinehint") || line.contains("alwaysinline"))),
        "{definitions:#?}"
    );
    // Values compare by type, never as raw bytes, which would include padding.
    assert!(!ir.contains("@memcmp") && !ir.contains("@bcmp"), "{ir}");
    let run = Command::new(&binary).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    run.stdout
}

fn wasmtime_available() -> bool {
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required for the WASM structural equality gate"
    );
    available
}

/// Builds `source` for `wasm32-wasip2` and runs its component under Wasmtime.
fn wasm_run(source: &Path, dir: &Path) -> Option<Output> {
    let wasm = dir.join("program.wasm");
    let build = avocet()
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&wasm)
        .arg(source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", text(&build));
    if !wasmtime_available() {
        return None;
    }
    Some(
        Command::new("wasmtime")
            .args([
                "run",
                "-C",
                "cache=n",
                "--invoke",
                "wasi:cli/run.run@0.2.3()",
            ])
            .arg(wasm.with_file_name("program.component.wasm"))
            .output()
            .unwrap(),
    )
}

const EXPECTED: &str = "true\nfalse\nfalse\ntrue\ntrue\nfalse\ntrue\nfalse\nfalse\nfalse\ntrue\ntrue\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\ntrue\nfalse\nfalse\ntrue\n";

#[test]
fn boxed_payloads_compare_by_value_on_every_backend() {
    let source = repo().join("tests/llvm_values/value_eq_functions.avo");
    let dir = scratch("boxed");
    jit_tests_pass(&source);
    assert_eq!(
        String::from_utf8(debug_stdout(&source, &dir)).unwrap(),
        EXPECTED
    );
    // RFC-0025 (`0.1.6-w3`): `Holder.Maybe(Some(..))` lowers directly in LLVM with zero fallback.
    assert_eq!(
        String::from_utf8(llvm_release_stdout(&source, &dir, &[])).unwrap(),
        EXPECTED
    );
    if let Some(run) = wasm_run(&source, &dir) {
        assert!(run.status.success(), "{}", text(&run));
        // The command's `run` export reports its result after the program's output.
        assert_eq!(
            String::from_utf8(run.stdout).unwrap(),
            format!("{EXPECTED}ok\n")
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn recursive_records_compare_deeper_than_the_native_stack() {
    let source = repo().join("tests/llvm_values/value_eq_recursive.avo");
    let dir = scratch("recursive");
    jit_tests_pass(&source);
    let expected = "true\nfalse\ntrue\nfalse\ntrue\n";
    assert_eq!(
        String::from_utf8(debug_stdout(&source, &dir)).unwrap(),
        expected
    );
    assert_eq!(
        String::from_utf8(llvm_release_stdout(&source, &dir, &[])).unwrap(),
        expected
    );
    if let Some(run) = wasm_run(&source, &dir) {
        assert!(run.status.success(), "{}", text(&run));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            format!("{expected}ok\n")
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn failed_structural_requires_traps_on_every_backend() {
    let dir = scratch("contract");
    let source = dir.join("contract.avo");
    fs::write(
        &source,
        r#"
struct Flat { id: i64, label: str }
fn mk(id: i64) -> Flat { return Flat { id: id, label: "x" } }
fn differ(a: [Flat?], b: [Flat?]) -> bool
    requires a != b
{
    return true
}
fn same(a: Flat?, b: Flat?) -> bool
    requires a == b
{
    return true
}
pub fn main() {
    println(differ([Some(mk(1))], [Some(mk(2))]))
    println(same(Some(mk(1)), Some(mk(2))))
}
"#,
    )
    .unwrap();
    for release in [false, true] {
        let binary = exe(&dir, if release { "release" } else { "debug" });
        let mut build = avocet();
        build.arg("build");
        if release {
            build.arg("--release");
        }
        let build = build.arg("-o").arg(&binary).arg(&source).output().unwrap();
        assert!(build.status.success(), "{}", text(&build));
        if release {
            let summary = String::from_utf8_lossy(&build.stdout);
            assert!(!summary.contains("llvm-fns=0/"), "{}", text(&build));
            assert!(
                !String::from_utf8_lossy(&build.stderr).contains("(operation "),
                "{}",
                text(&build)
            );
        }
        let run = Command::new(&binary).output().unwrap();
        assert_eq!(run.status.code(), Some(101), "{}", text(&run));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            "true\n",
            "{}",
            text(&run)
        );
        assert!(
            String::from_utf8_lossy(&run.stderr).contains("contract or assertion failed"),
            "{}",
            text(&run)
        );
    }
    if let Some(run) = wasm_run(&source, &dir) {
        assert!(!run.status.success(), "{}", text(&run));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            "true\n",
            "{}",
            text(&run)
        );
        assert!(
            String::from_utf8_lossy(&run.stderr).contains("contract_unmet"),
            "{}",
            text(&run)
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

const COMPOSITES: &str = "padding 400\n\
    false false false false\n\
    same true false\n\
    head false true\n\
    inner.tag false true\n\
    inner.point.0 false true\n\
    inner.point.1 false true\n\
    inner.name false true\n\
    pair.0 false true\n\
    pair.1.0 false true\n\
    pair.1.1 false true\n\
    tail false true\n\
    nan false true\n\
    zero true false\n\
    true false\n\
    false true\n\
    false true\n\
    true false\n\
    false true\n\
    false true\n\
    false true\n\
    true false\n\
    false true\n\
    false true\n\
    true false\n\
    false true\n\
    false true\n\
    true false\n\
    false true\n\
    false true\n\
    true false\n\
    false true\n\
    true\n\
    true false false\n\
    true false\n\
    false true\n\
    false true\n\
    false true\n\
    false true\n\
    false true\n\
    true false\n\
    ";

/// Every position of nested Records, Tuples and Lists decides, padding never does, and Records
/// with several recursive fields compare with a work stack on every backend.
#[test]
fn composites_compare_by_value_on_every_backend() {
    let source = repo().join("tests/llvm_values/value_eq_composites.avo");
    let dir = scratch("composites");
    jit_tests_pass(&source);
    assert_eq!(
        String::from_utf8(debug_stdout(&source, &dir)).unwrap(),
        COMPOSITES
    );
    assert_eq!(
        String::from_utf8(llvm_release_stdout(&source, &dir, &[])).unwrap(),
        COMPOSITES
    );
    if let Some(run) = wasm_run(&source, &dir) {
        assert!(run.status.success(), "{}", text(&run));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            format!("{COMPOSITES}ok\n")
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn left_none_and_result_equality_match_on_every_backend() {
    let dir = scratch("left_none_result");
    let source = dir.join("left_none_result.avo");
    fs::write(
        &source,
        r#"struct Flat { id: i64, label: str }

enum Color {
    Red
    Blue
}

fn mk(id: i64) -> Flat {
    return Flat { id: id, label: "tag" + "!" }
}

fn expect_none_left(x: Flat?) -> bool
    requires none == x
{
    return true
}

fn bump_and_some(hits: mut i64) -> str? {
    hits += 1
    return Some("hit" + "!")
}

fn check_optionals() -> bool {
    let mut hits = 0
    assert (none == bump_and_some(hits)) == false
    assert hits == 1
    assert (none != bump_and_some(hits)) == true
    assert hits == 2

    let mi_none: i64? = none
    let mi_some: i64? = Some(7)
    let ms_none: str? = none
    let ms_some: str? = Some("he" + "llo")
    let mf_none: Flat? = none
    let mf_some: Flat? = Some(mk(1))
    let mc_none: Color? = none
    let mc_some: Color? = Some(Color.Blue)

    let mut pool = Pool.new<Flat>()
    let id1 = pool.insert(mk(9))
    let mid_none: Id<Flat>? = none
    let mid_some: Id<Flat>? = Some(id1)

    assert (none == mi_none) == (mi_none == none)
    assert (none != mi_none) == (mi_none != none)
    assert (none == mi_some) == (mi_some == none)
    assert (none != mi_some) == (mi_some != none)
    assert (none == ms_none) == (ms_none == none)
    assert (none != ms_some) == (ms_some != none)
    assert (none == Some("temp" + "!")) == false
    assert (none != Some("temp" + "!")) == true
    assert (none == mf_none) == true
    assert (none == mf_some) == false
    assert (none != mf_some) == true
    assert (none == mc_none) == true
    assert (none == mc_some) == false
    assert (none == mid_none) == true
    assert (none != mid_none) == false
    assert (none == mid_some) == false
    assert (none != mid_some) == true
    assert (none == none) == true
    assert (none != none) == false
    assert expect_none_left(mf_none)
    return true
}

fn check_results() -> bool {
    let r_ok: Result<i64, str> = Ok(1)
    let r_err: Result<i64, str> = Err("e")

    assert (Ok(1) == Ok(1)) == true
    assert (Ok(1) != Ok(2)) == true
    assert (Ok(1) == Err("e")) == false
    assert (Ok(1) != Err("e")) == true
    assert (Err("e") == Ok(1)) == false
    assert (Err("e") != Ok(1)) == true
    assert (Err("a") == Err("a")) == true
    assert (Err("a") != Err("b")) == true
    assert (Ok(1) == r_ok) == true
    assert (Ok(1) == r_err) == false
    assert (Err("e") == r_ok) == false
    assert (Err("e") == r_err) == true
    assert (Err("he" + "llo") == Err("hel" + "lo")) == true
    assert (Ok("a" + "b") == Err("c" + "d")) == false
    assert (Err("c" + "d") == Ok("a" + "b")) == false
    return true
}

test "left none and Result equality" {
    assert check_optionals()
    assert check_results()
}

pub fn main() {
    println(check_optionals())
    println(check_results())
    println(none == none)
    println(Ok(1) == Err("e"))
    println(Err("e") == Ok(1))
    println(Err("a") == Err("a"))
}
"#,
    )
    .unwrap();

    let expected = "true\ntrue\ntrue\nfalse\nfalse\ntrue\n";
    jit_tests_pass(&source);
    assert_eq!(
        String::from_utf8(debug_stdout(&source, &dir))
            .unwrap()
            .replace("\r\n", "\n"),
        expected
    );
    assert_eq!(
        String::from_utf8(llvm_release_stdout(&source, &dir, &[]))
            .unwrap()
            .replace("\r\n", "\n"),
        expected
    );
    if let Some(run) = wasm_run(&source, &dir) {
        assert!(run.status.success(), "{}", text(&run));
        assert_eq!(
            String::from_utf8(run.stdout).unwrap().replace("\r\n", "\n"),
            format!("{expected}ok\n")
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
