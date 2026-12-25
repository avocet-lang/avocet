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
    let jit = avocet().args(["run"]).arg(&source).output().unwrap();
    assert!(!jit.status.success(), "{}", text(&jit));
    assert_eq!(
        String::from_utf8_lossy(&jit.stdout).replace("\r\n", "\n"),
        "true\n",
        "{}",
        text(&jit)
    );
    assert!(
        String::from_utf8_lossy(&jit.stderr).contains("E3012")
            || String::from_utf8_lossy(&jit.stderr).contains("contract or assertion failed"),
        "{}",
        text(&jit)
    );
    for release in [false, true] {
        let binary = exe(&dir, if release { "release" } else { "debug" });
        let mut build = avocet();
        build.arg("build");
        if release {
            build.args(["--release", "--verbose"]);
        }
        let build = build.arg("-o").arg(&binary).arg(&source).output().unwrap();
        assert!(build.status.success(), "{}", text(&build));
        if release {
            let summary = String::from_utf8_lossy(&build.stdout);
            let (llvm, total) = summary
                .split("llvm-fns=")
                .nth(1)
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|counts| counts.split_once('/'))
                .unwrap_or_else(|| panic!("no LLVM function count\n{}", text(&build)));
            assert_eq!(llvm, total, "{}", text(&build));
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

/// Runs `source` on the native backends, with LLVM compiling every function but `fallbacks`.
fn native_backends_print(source: &Path, dir: &Path, expected: &str, fallbacks: &[(&str, &str)]) {
    jit_tests_pass(source);
    assert_eq!(
        String::from_utf8(debug_stdout(source, dir)).unwrap(),
        expected
    );
    assert_eq!(
        String::from_utf8(llvm_release_stdout(source, dir, fallbacks)).unwrap(),
        expected
    );
}

const IDENTITIES: &str = "same 13\n\
    slot 0\n\
    pool 0 true true\n\
    none true false false true false\n\
    variant false false\n\
    requires true\n\
    removed 13 -1 false\n\
    reused 13 0 true false\n\
    access -1 2 false false true 2\n\
    cleared 13 false\n\
    after clear 0 -1 3\n\
    moved 13 7 0 999\n\
    lists true\n\
    lists false\n\
    shared 1 1\n\
    collide 13 2 3 3\n\
    diverged 0 1 -1 -1 4\n\
    ";

/// `Id<T>` equality compares the pool identity, the slot and the generation in every form that
/// holds a handle, whether or not the handle still reaches a value (RFC-0023, ADR-0004).
#[test]
fn handles_compare_by_identity_on_every_backend() {
    let source = repo().join("tests/llvm_values/value_eq_identities.avo");
    let dir = scratch("identities");
    native_backends_print(&source, &dir, IDENTITIES, &[]);
    if let Some(run) = wasm_run(&source, &dir) {
        assert!(run.status.success(), "{}", text(&run));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            format!("{IDENTITIES}ok\n")
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

const MAPS: &str = "empty true false\n\
    empty one false true\n\
    one empty false true\n\
    order true false\n\
    subset false true\n\
    superset false true\n\
    value false true\n\
    key false true\n\
    removed true false\n\
    edges true false\n\
    string keys true false\n\
    string key false true\n\
    empty key false true\n\
    string value false true\n\
    bool keys true false\n\
    bool values false true\n\
    bool key false true\n\
    none true false\n\
    none key false true\n\
    none some false true\n\
    some none false true\n\
    nested same true false\n\
    nested none false true\n\
    nested key false true\n\
    unit true false\n\
    unit key false true\n\
    zero true false\n\
    nan false true\n\
    same nan false true\n\
    same true false\n\
    record true false\n\
    record value false true\n\
    record after false true\n\
    map of map true false\n\
    inner list false true\n\
    inner key false true\n\
    list true false\n\
    list order false true\n\
    enum true false\n\
    enum value false true\n\
    variant false true\n\
    optional true false\n\
    optional empty false true\n\
    result true false\n\
    result error false true\n\
    id true false\n\
    id slot false true\n\
    id pool false true\n\
    id stale true false\n\
    id generation false true\n\
    optional id true false\n\
    optional id none false true\n\
    optional id key false true\n\
    shared true true\n\
    written false 1 9\n\
    restored true 2 2\n\
    ";

/// Maps compare by keys and values on every native backend.
#[test]
fn maps_compare_by_keys_and_values_on_native_backends() {
    let source = repo().join("tests/llvm_values/value_eq_maps.avo");
    let dir = scratch("maps");
    native_backends_print(&source, &dir, MAPS, &[]);
    fs::remove_dir_all(dir).unwrap();
}

/// `wasm32-wasip2` has no Map: every comparison that reaches one is reported where it is written,
/// in bodies, contracts and generic instances.
#[test]
fn wasm_reports_map_equality_at_the_comparison() {
    let dir = scratch("wasm_maps");
    let source = dir.join("maps.avo");
    fs::write(
        &source,
        r#"struct Holder { table: {i64: i64} }
enum Cell { Table({str: i8}) }
fn direct(a: {i64: i64}, b: {i64: i64}) -> bool { return a == b }
fn field(a: Holder, b: Holder) -> bool {
    if a != b { return false }
    return true
}
fn contract(a: [Cell], b: [Cell]) -> bool
    requires a == b
{
    return true
}
fn generic<T>(a: T, b: T) -> bool { return a == b }
fn instance(a: Holder, b: Holder) -> bool { return generic(a, b) }
fn same_length(a: i64, b: i64) -> bool { return a == b }
pub fn main() { println(same_length(1, 1)) }
"#,
    )
    .unwrap();
    let build = avocet()
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(dir.join("maps.wasm"))
        .arg(&source)
        .output()
        .unwrap();
    assert!(!build.status.success(), "{}", text(&build));
    let report = text(&build);
    for (map, position) in [
        ("{i64: i64}", "maps.avo:3:58"),
        ("{i64: i64}", "maps.avo:5:8"),
        ("{str: i8}", "maps.avo:9:14"),
        ("{i64: i64}", "maps.avo:13:44"),
    ] {
        assert!(
            report.contains(&format!(
                "error[E4017]: Target 'wasm32-wasip2' does not support equality of the Map '{map}' yet."
            )),
            "{report}"
        );
        assert!(report.contains(position), "{position}\n{report}");
    }
    assert_eq!(report.matches("error[E4017]").count(), 4, "{report}");
    assert!(!report.contains("__eq$"), "{report}");
    fs::remove_dir_all(dir).unwrap();
}

/// A contract compares every type that needs no generated function as a body does. LLVM and
/// WASM had no lowering for `Id<T>` here, nor WASM for narrow integers.
#[test]
fn contracts_compare_primitives_on_every_backend() {
    let dir = scratch("primitive_contracts");
    let source = dir.join("contracts.avo");
    let values = [
        ("i8", "i8(-1)", "i8(1)"),
        ("i16", "i16(-1)", "i16(1)"),
        ("i32", "i32(-1)", "i32(1)"),
        ("i64", "-1", "1"),
        ("u8", "u8(255)", "u8(1)"),
        ("u16", "u16(65535)", "u16(1)"),
        ("u32", "u32(4294967295)", "u32(1)"),
        ("u64", "~u64(0)", "u64(1)"),
        ("bool", "true", "false"),
        ("f32", "f32(1.5)", "f32(0.0 / 0.0)"),
        ("f64", "1.5", "0.0 / 0.0"),
        ("str", "\"a\" + \"b\"", "\"ba\""),
        ("time.Duration", "time.ms(1000)", "time.ms(1)"),
        ("Id<i64>", "one", "two"),
        ("Id<i64>?", "Some(one)", "none"),
    ];
    let mut code = String::from("use std.arena\nuse std.time\n");
    let mut main = String::from(
        "pub fn main() {\n    let mut pool = Pool.new<i64>()\n    let one = pool.insert(1)\n    let two = pool.insert(1)\n",
    );
    for (index, (ty, value, other)) in values.iter().enumerate() {
        code.push_str(&format!(
            "fn check{index}(a: {ty}, same: {ty}, other: {ty}) -> bool\n    requires a == same and not (a != same)\n    requires a != other and not (a == other)\n{{\n    return true\n}}\n"
        ));
        main.push_str(&format!(
            "    println(check{index}({value}, {value}, {other}))\n"
        ));
    }
    // Narrow integers are ordered with their own sign.
    code.push_str(
        "fn ordered(a: i8, b: i8, c: u16, d: u16) -> bool\n    requires a < b and c > d\n{\n    return true\n}\n",
    );
    main.push_str("    println(ordered(i8(-1), i8(1), u16(65535), u16(1)))\n}\n");
    fs::write(&source, code + &main).unwrap();
    let expected = "true\n".repeat(values.len() + 1);
    assert_eq!(
        String::from_utf8(debug_stdout(&source, &dir)).unwrap(),
        expected
    );
    let binary = exe(&dir, "release");
    let build = avocet()
        .args(["build", "--release", "--verbose", "-o"])
        .arg(&binary)
        .arg(&source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", text(&build));
    assert!(!text(&build).contains("'check"), "{}", text(&build));
    assert!(!text(&build).contains("'ordered"), "{}", text(&build));
    let run = Command::new(&binary).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        expected,
        "{}",
        text(&run)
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

const EVALUATION: &str = "true false\n\
    true true\n\
    true\n\
    true false\n\
    abcdabcdababcd\n\
    true false\n\
    true false true true\n\
    true true false\n\
    false true false true\n\
    abcdabcdefabcdabcdefgh\n\
    false\n\
    false\n\
    false true\n\
    abcdefghijk\n\
    false true abef\n\
    list false 3\n\
    list true 4\n\
    list true 5\n\
    int false true 3\n\
    record false new\n\
    record true\n\
    record false 99\n\
    field false\n\
    enum false true\n\
    optional false true\n\
    text false a!\n\
    text true a!!\n\
    compare true 203\n\
    call 102 203\n\
    literals 1 2 2 3 3 4\n\
    interpolation 4 5 5\n\
    minimum 5 7\n\
    length 304 50\n\
    methods false 2 75\n\
    receiver 3 2\n\
    block false\n\
    method 102 false true\n\
    element old new\n\
    element true new\n\
    store 1 2 1\n\
    range 7\n\
    match 4 true\n\
    push 2 3\n\
    assign 3 4 2\n\
    write 4 7\n\
    fill 5 5 7 4\n\
    ";

/// Operands run once, left to right, and keep the value they had when they were evaluated. The
/// fixture also changes the list of a `mut` parameter in every way a callee can.
#[test]
fn operands_keep_the_value_they_had_when_evaluated_on_every_backend() {
    let dir = scratch("evaluation");
    let source = repo().join("tests/llvm_values/value_eq_evaluation.avo");
    native_backends_print(&source, &dir, EVALUATION, &[]);
    // `fill` only writes elements, so it receives the list; `reset` stores another list in its
    // parameter, so it receives the address of the caller's variable.
    let ir = fs::read_to_string(dir.join("release.ll")).unwrap();
    let body = |name: &str| {
        let start = ir
            .find(&format!("@avocet_native_{name}(ptr %arg0"))
            .unwrap_or_else(|| panic!("no '{name}'\n{ir}"));
        ir[start..].split("\n}").next().unwrap()
    };
    assert!(!body("fill").contains("= load ptr, ptr %arg0,"), "{ir}");
    assert!(body("reset").contains("ptr %arg0,"), "{ir}");
    // Overwriting a `mut` heap parameter drops the displaced previous value in LLVM IR too.
    assert!(body("i").contains("@avocet_str_drop("), "{ir}");
    assert!(body("retext").contains("@avocet_str_drop("), "{ir}");
    assert!(body("reset").contains("@avocet_list_drop("), "{ir}");
    assert!(body("swap").contains("@avocet_drop"), "{ir}");
    assert!(body("clear").contains("@avocet_drop"), "{ir}");
    if let Some(run) = wasm_run(&source, &dir) {
        assert!(run.status.success(), "{}", text(&run));
        assert_eq!(
            String::from_utf8(run.stdout).unwrap().replace("\r\n", "\n"),
            format!("{EVALUATION}ok\n")
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

/// The same rule for operands only native targets have: a Map, built-in text methods and the
/// List methods that remove elements.
#[test]
fn native_operands_keep_the_value_they_had_when_evaluated() {
    let dir = scratch("native_evaluation");
    let source = dir.join("program.avo");
    fs::write(
        &source,
        r#"fn put(m: mut {str: i64}) -> {str: i64} {
    m["a"] = 77
    return m
}
fn key(m: mut {str: i64}) -> str {
    m["a"] = 5
    return "a"
}
fn change(s: mut str) -> str {
    s = "xyz"
    return "a"
}
fn show() {
    let mut m = {"a": 1}
    println("map {m == put(m)} {m == m} {m["a"]}")
    println("key {m[key(m)]} {m["a"]}")
    let mut s = "abc"
    println("text {s.replace(change(s), "-")} {s}")
    let mut xs = [1, 2, 3]
    println("pop {xs == [xs.pop() ?? 0]} {xs.len == (xs.pop() ?? 0)} {xs.len}")
}
pub fn main() { show() }
test "show" { show() }
"#,
    )
    .unwrap();
    native_backends_print(
        &source,
        &dir,
        "map false true 77\nkey 77 5\ntext -bc xyz\npop false true 1\n",
        &[],
    );
    fs::remove_dir_all(dir).unwrap();
}

/// A trap in an operand stops the comparison: no later operand runs and no result exists.
#[test]
fn a_trapping_operand_ends_the_comparison_on_every_backend() {
    // (comparison, what runs before the trap)
    let cases = [
        (r#"xs[i].name == "a{say("right", 1)}""#, "start\n"),
        (
            "xs[i] == Rec { id: say(\"right\", 1), name: \"a\" }",
            "start\n",
        ),
        ("10 / z == say(\"right\", 1)", "start\n"),
        ("(xs[i].name, say(\"right\", 1)) == (\"a\", 1)", "start\n"),
        (
            "Rec { id: say(\"left\", 1), name: \"a\" } == xs[i]",
            "start\nleft\n",
        ),
        ("say(\"left\", 1) == 10 / z", "start\nleft\n"),
        ("[say(\"left\", 1)] != ys[i]", "start\nleft\n"),
    ];
    let dir = scratch("traps");
    for (comparison, before) in cases {
        let source = dir.join("program.avo");
        fs::write(
            &source,
            format!(
                "struct Rec {{ id: i64, name: str }}\n\
                 fn say(tag: str, v: i64) -> i64 {{\n    println(tag)\n    return v\n}}\n\
                 pub fn main() {{\n    let xs = [Rec {{ id: 1, name: \"a\" }}]\n    \
                 let ys = [[1]]\n    let i = xs.len + ys.len\n    let z = i - 2\n    \
                 println(\"start\")\n    let same = {comparison}\n    \
                 println(\"compared {{same}}\")\n}}\n"
            ),
        )
        .unwrap();
        let jit = avocet().args(["run"]).arg(&source).output().unwrap();
        assert!(!jit.status.success(), "{comparison} (JIT)\n{}", text(&jit));
        assert_eq!(
            String::from_utf8_lossy(&jit.stdout).replace("\r\n", "\n"),
            before,
            "{comparison} (JIT)"
        );
        for release in [false, true] {
            let binary = exe(&dir, "trap");
            let mut build = avocet();
            build.arg("build");
            if release {
                build.args(["--release", "--verbose"]);
            }
            let build = build.arg("-o").arg(&binary).arg(&source).output().unwrap();
            assert!(build.status.success(), "{comparison}\n{}", text(&build));
            if release {
                let summary = String::from_utf8_lossy(&build.stdout);
                let (llvm, total) = summary
                    .split("llvm-fns=")
                    .nth(1)
                    .and_then(|rest| rest.split_whitespace().next())
                    .and_then(|counts| counts.split_once('/'))
                    .unwrap_or_else(|| panic!("no LLVM function count\n{}", text(&build)));
                assert_eq!(llvm, total, "{comparison}\n{}", text(&build));
            }
            let run = Command::new(&binary).output().unwrap();
            assert!(!run.status.success(), "{comparison}\n{}", text(&run));
            assert_eq!(
                String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
                before,
                "{comparison} (release {release})"
            );
        }
        if let Some(run) = wasm_run(&source, &dir) {
            assert!(!run.status.success(), "{comparison}\n{}", text(&run));
            assert_eq!(
                String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
                before,
                "{comparison} (WASM)"
            );
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

/// RFC-0019 compile-time `E4001` diagnostics for incomparable types (function values, unreachable
/// enum variant payloads, generic specialization, and mutual recursion) must agree across `check`,
/// `run`, `build`, `build --release`, and `build --target=wasm32-wasip2`.
#[test]
fn unsupported_equality_diagnostics_match_across_every_command_and_target() {
    let dir = scratch("diag_parity");
    let cases = [
        (
            "fn_and_enum",
            r#"enum Action {
    Idle
    Run(fn(i64) -> i64)
}
fn inc(x: i64) -> i64 { return x + 1 }
pub fn main() {
    println(inc == inc)
    println(Action.Idle == Action.Idle)
}
"#,
            vec![(7u64, 13u64), (8, 13)],
        ),
        (
            "generic_fn",
            r#"struct Boxed<T> { inner: T }
fn inc(x: i64) -> i64 { return x + 1 }
fn same<T>(a: T, b: T) -> bool { return a == b }
pub fn main() {
    println(same(inc, inc))
    println(same(Boxed { inner: inc }, Boxed { inner: inc }))
}
"#,
            vec![(3u64, 41u64)],
        ),
        (
            "mutual_recursion",
            r#"struct Left { right: Right? }
struct Right { left: Left? }
pub fn main() {
    let a = Left { right: none }
    let b = Left { right: none }
    println(a == b)
}
"#,
            vec![(6u64, 13u64)],
        ),
    ];

    for (name, code, expected_spans) in cases {
        let source = dir.join(format!("{name}.avo"));
        fs::write(&source, code).unwrap();

        let commands: Vec<(&str, Vec<String>)> = vec![
            (
                "check",
                vec![
                    "check".into(),
                    "--error-format".into(),
                    "ai-json".into(),
                    source.to_string_lossy().into_owned(),
                ],
            ),
            (
                "test",
                vec![
                    "test".into(),
                    "--error-format".into(),
                    "ai-json".into(),
                    source.to_string_lossy().into_owned(),
                ],
            ),
            (
                "run",
                vec![
                    "run".into(),
                    "--error-format".into(),
                    "ai-json".into(),
                    source.to_string_lossy().into_owned(),
                ],
            ),
            (
                "build-debug",
                vec![
                    "build".into(),
                    "--error-format".into(),
                    "ai-json".into(),
                    "-o".into(),
                    exe(&dir, &format!("{name}_dbg"))
                        .to_string_lossy()
                        .into_owned(),
                    source.to_string_lossy().into_owned(),
                ],
            ),
            (
                "build-release",
                vec![
                    "build".into(),
                    "--release".into(),
                    "--error-format".into(),
                    "ai-json".into(),
                    "-o".into(),
                    exe(&dir, &format!("{name}_rel"))
                        .to_string_lossy()
                        .into_owned(),
                    source.to_string_lossy().into_owned(),
                ],
            ),
            (
                "build-wasm",
                vec![
                    "build".into(),
                    "--target=wasm32-wasip2".into(),
                    "--error-format".into(),
                    "ai-json".into(),
                    "-o".into(),
                    dir.join(format!("{name}.wasm"))
                        .to_string_lossy()
                        .into_owned(),
                    source.to_string_lossy().into_owned(),
                ],
            ),
        ];

        let mut baseline_diags: Option<Vec<(String, u64, u64)>> = None;
        for (label, args) in commands {
            let out = avocet().args(&args).output().unwrap();
            assert!(!out.status.success(), "{name}/{label}\n{}", text(&out));
            let stdout_str = String::from_utf8_lossy(&out.stdout);
            let stderr_str = String::from_utf8_lossy(&out.stderr);
            let raw = if stdout_str.trim_start().starts_with('{') {
                stdout_str.trim()
            } else {
                stderr_str.trim()
            };
            let value: serde_json::Value = serde_json::from_str(raw)
                .unwrap_or_else(|e| panic!("{name}/{label} invalid JSON ({e}):\n{}", text(&out)));
            let diags = value["diagnostics"]
                .as_array()
                .unwrap_or_else(|| panic!("{name}/{label} missing diagnostics:\n{raw}"));
            let mut found: Vec<(String, u64, u64)> = diags
                .iter()
                .map(|d| {
                    let code = d["code"].as_str().unwrap_or("").to_string();
                    let span = &d["spans"][0];
                    (
                        code,
                        span["line"].as_u64().unwrap_or(0),
                        span["col_start"].as_u64().unwrap_or(0),
                    )
                })
                .collect();
            found.sort();
            found.dedup();
            assert!(
                found.iter().all(|(code, _, _)| code == "E4001"),
                "{name}/{label}: expected only E4001, got {found:?}\n{raw}"
            );
            for (line, col) in &expected_spans {
                assert!(
                    found
                        .iter()
                        .any(|(code, l, c)| code == "E4001" && l == line && c == col),
                    "{name}/{label}: missing E4001 at {line}:{col}, got {found:?}\n{raw}"
                );
            }
            if let Some(ref base) = baseline_diags {
                assert_eq!(
                    &found, base,
                    "{name}/{label} diagnostics differed from check"
                );
            } else {
                baseline_diags = Some(found);
            }
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

/// `wasm32-wasip2` reports unsupported Map equality in AI-JSON with code `E4017`, the target name,
/// and the original comparison spans rather than generated `__eq$` symbol names.
#[test]
fn wasm_map_equality_ai_json_reports_target_and_span() {
    let dir = scratch("wasm_maps_json");
    let source = dir.join("maps.avo");
    fs::write(
        &source,
        r#"struct Holder { table: {i64: i64} }
fn direct(a: {i64: i64}, b: {i64: i64}) -> bool { return a == b }
fn generic<T>(a: T, b: T) -> bool { return a != b }
pub fn main() {
    let h = Holder { table: {1: 2} }
    println(direct({1: 2}, {1: 2}))
    println(generic(h, h))
}
"#,
    )
    .unwrap();
    let build = avocet()
        .args([
            "build",
            "--target=wasm32-wasip2",
            "--error-format",
            "ai-json",
            "-o",
        ])
        .arg(dir.join("maps.wasm"))
        .arg(&source)
        .output()
        .unwrap();
    assert!(!build.status.success(), "{}", text(&build));
    let stdout_str = String::from_utf8_lossy(&build.stdout);
    let stderr_str = String::from_utf8_lossy(&build.stderr);
    let raw = if stdout_str.trim_start().starts_with('{') {
        stdout_str.trim()
    } else {
        stderr_str.trim()
    };
    let value: serde_json::Value = serde_json::from_str(raw)
        .unwrap_or_else(|e| panic!("invalid JSON ({e}):\n{}", text(&build)));
    let diags = value["diagnostics"].as_array().unwrap();
    assert_eq!(diags.len(), 2, "{raw}");
    let mut lines: Vec<u64> = Vec::new();
    for diag in diags {
        assert_eq!(diag["code"], "E4017", "{raw}");
        let msg = diag["message"].as_str().unwrap();
        assert!(msg.contains("wasm32-wasip2"), "{msg}");
        assert!(!msg.contains("__eq$"), "{msg}");
        lines.push(diag["spans"][0]["line"].as_u64().unwrap());
    }
    lines.sort();
    assert_eq!(lines, vec![2, 3], "{raw}");
    fs::remove_dir_all(dir).unwrap();
}

/// Multi-module workspace equality: types and generic equality defined in a library package compare
/// identically under Cranelift JIT (strict allocation audit), Debug AOT, and actual LLVM Release
/// with zero Cranelift fallback.
#[test]
fn cross_module_structural_equality_matches_across_debug_and_llvm_release() {
    let dir = scratch("ws_eq");
    fs::create_dir_all(dir.join("model/src")).unwrap();
    fs::create_dir_all(dir.join("app/src")).unwrap();
    fs::write(
        dir.join("Avocet.toml"),
        r#"[workspace]
members = ["model", "app"]
default-member = "app"
"#,
    )
    .unwrap();
    fs::write(
        dir.join("model/Avocet.toml"),
        r#"[package]
name = "model"
version = "0.1.0"
"#,
    )
    .unwrap();
    fs::write(
        dir.join("model/src/lib.avo"),
        r#"pub struct Point {
    pub x: i64
    pub y: f64
    pub label: str
}

pub enum Event {
    Empty
    Moved(Point)
    Tagged { code: i8, items: [Point?] }
}

pub struct Node {
    pub val: i64
    pub next: Node?
}

pub fn mk_point(x: i64, y: f64, label: str) -> Point {
    return Point { x: x, y: y, label: label }
}

pub fn mk_chain(n: i64, tail: i64) -> Node {
    let mut cur = Node { val: tail, next: none }
    let mut i = 0
    while i < n {
        cur = Node { val: i, next: Some(cur) }
        i = i + 1
    }
    return cur
}

pub fn same<T>(a: T, b: T) -> bool {
    return a == b
}

pub fn require_same(a: Event, b: Event) -> bool
    requires a == b
{
    return true
}
"#,
    )
    .unwrap();
    fs::write(
        dir.join("app/Avocet.toml"),
        r#"[package]
name = "app"
version = "0.1.0"

[dependencies]
model = { path = "../model" }
"#,
    )
    .unwrap();
    fs::write(
        dir.join("app/src/main.avo"),
        r#"use model
use std.arena

fn run_checks() {
    let p1 = model.mk_point(1, -0.0, "a" + "b")
    let p2 = model.mk_point(1, 0.0, "ab")
    let pnan = model.mk_point(1, 0.0 / 0.0, "ab")
    println(p1 == p2)
    println(pnan == pnan)
    println(model.same(p1, p2))
    println(model.same(pnan, pnan))

    let e1 = model.Event.Tagged { code: i8(-2), items: [none, Some(p1)] }
    let e2 = model.Event.Tagged { code: i8(-2), items: [none, Some(p2)] }
    let e3 = model.Event.Moved(p1)
    println(e1 == e2)
    println(e1 != e3)
    println(model.require_same(e1, e2))

    println(model.mk_chain(50, 7) == model.mk_chain(50, 7))
    println(model.mk_chain(50, 7) == model.mk_chain(50, 8))

    let m1: {str: model.Point} = {"a": p1, "b": p2}
    let m2: {str: model.Point} = {"b": p1, "a": p2}
    println(m1 == m2)

    let mut pool = Pool.new<model.Point>()
    let id1 = pool.insert(p1)
    let id2 = pool.insert(p2)
    println(id1 == id1)
    println(id1 != id2)
}

pub fn main() {
    run_checks()
}

test "workspace equality" {
    run_checks()
}
"#,
    )
    .unwrap();

    let manifest = dir.join("Avocet.toml");
    let expected = "true\nfalse\ntrue\nfalse\ntrue\ntrue\ntrue\ntrue\nfalse\ntrue\ntrue\ntrue\n";

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .args(["test", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    assert!(
        String::from_utf8_lossy(&jit.stdout).contains(" 0 failed"),
        "{}",
        text(&jit)
    );

    let dbg_exe = exe(&dir, "ws_dbg");
    let dbg_build = avocet()
        .args(["build", "--manifest-path"])
        .arg(&manifest)
        .args(["-o"])
        .arg(&dbg_exe)
        .output()
        .unwrap();
    assert!(dbg_build.status.success(), "{}", text(&dbg_build));
    let dbg_run = Command::new(&dbg_exe).output().unwrap();
    assert!(dbg_run.status.success(), "{}", text(&dbg_run));
    assert_eq!(
        String::from_utf8_lossy(&dbg_run.stdout).replace("\r\n", "\n"),
        expected
    );

    let rel_exe = exe(&dir, "ws_rel");
    let ir_path = dir.join("ws_rel.ll");
    let rel_build = avocet()
        .args(["build", "--release", "--verbose", "--emit-llvm-ir"])
        .arg(&ir_path)
        .args(["--manifest-path"])
        .arg(&manifest)
        .args(["-o"])
        .arg(&rel_exe)
        .output()
        .unwrap();
    assert!(rel_build.status.success(), "{}", text(&rel_build));
    let summary = String::from_utf8_lossy(&rel_build.stdout);
    let (llvm, total) = summary
        .split("llvm-fns=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|counts| counts.split_once('/'))
        .unwrap_or_else(|| panic!("no LLVM function count\n{}", text(&rel_build)));
    assert_eq!(llvm, total, "{}", text(&rel_build));
    assert!(
        !String::from_utf8_lossy(&rel_build.stderr).contains("leaves"),
        "{}",
        text(&rel_build)
    );
    let ir = fs::read_to_string(&ir_path).unwrap();
    assert!(ir.contains("@avocet_native___eq$"), "{ir}");
    assert!(!ir.contains("@memcmp") && !ir.contains("@bcmp"), "{ir}");

    let rel_run = Command::new(&rel_exe).output().unwrap();
    assert!(rel_run.status.success(), "{}", text(&rel_run));
    assert_eq!(
        String::from_utf8_lossy(&rel_run.stdout).replace("\r\n", "\n"),
        expected
    );
    fs::remove_dir_all(dir).unwrap();
}
