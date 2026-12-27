//! Native entry snapshots, checked evaluation, and WASM's current target diagnostic.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SOURCE: &str = r#"
use std.io

struct State {
    text: str
    items: [i64]
}

fn bump(n: mut i64, early: bool) -> i64
    requires n >= 0
    ensures n == old(n) + 1
    ensures result == old(n + 1) and old(n) < result
{
    n += 1
    if early { return n }
    return n
}

fn modify(state: mut State, expected: State, seed: str) -> str
    ensures old(state) == expected
    ensures old(state).text == old(state.text)
    ensures old(state.items.len) == 2
    ensures old((seed + "!").len) == 2
    ensures state != old(state)
    ensures result == old(seed + "!") and result == state.text
{
    state.items[0] = 9
    state.text = seed + "!"
    return state.text
}

fn edit(items: mut [i64]) -> i64
    ensures items != old(items)
{
    items[0] = 7
    return items[0]
}

async fn pause(text: mut str) -> str
    ensures text == old(text) + "!"
    ensures result == text
{
    text = text + "!"
    task.sleep_ms(1)
    return text
}

async fn async_post(text: mut str) -> str
    ensures result == old(text)
{
    text = text + "!"
    task.sleep_ms(1)
    return text
}

fn fail() -> Result<i64, str> {
    return Err("stop")
}

fn propagate(text: mut str, good: bool) -> Result<i64, str>
    ensures text == old(text) or good
{
    if not good { text = text + "!" }
    let value = fail()?
    return Ok(value)
}

fn boundaries(n: u64, d: i64, f: f64) -> bool
    ensures old(n > 9223372036854775807 and n >= 18446744073709551615)
    ensures old(d == 0 or 10 / d > 0)
    ensures not old(d != 0 and 10 % d == 0)
    ensures old(d == 0 or u64(f) > 0)
    ensures old(~d) == -1
    ensures old(u8(d)) == 0
    ensures old(-f) == 1.0
    ensures result
{
    return true
}

fn post(n: i64) -> i64
    ensures result != old(n)
{
    return n
}

fn divide(n: i64) -> i64
    requires n >= 0
    ensures old(n == 1 or 10 / n > 0)
{
    println("entered divide body")
    return n
}

fn overflow(n: i64) -> i64
    ensures old(n + 1) > 0
{
    return n
}

fn cast(n: f64) -> i64
    ensures old(u64(n)) > 0
{
    return 1
}

async fn values() -> i64 {
    let mut n = 1
    assert bump(n, true) == 2
    assert bump(n, false) == 3
    assert boundaries(18446744073709551615, 0, -1.0)
    let mut items = [1, 2]
    assert edit(items) == 7
    assert items[0] == 7
    let mut i = 0
    while i < 20 {
        let seed = "x" + ""
        let mut state = State { text: "a" + seed, items: [1, 2] }
        let expected = State { text: "a" + seed, items: [1, 2] }
        assert modify(state, expected, seed) == "x!"
        assert state.items[0] == 9
        assert state.text == "x!"
        i += 1
    }
    let mut text = "a" + "b"
    assert await pause(text) == "ab!"
    assert text == "ab!"
    assert (propagate(text, true) ?? 5) == 5
    // Registers the allocation counter dump in an instrumented AOT build.
    let audit = {0: n}
    return audit[0] + 39
}

fn chosen() -> str {
    match io.read_line() {
        Ok(line) => { return line ?? "" }
        Err(_) => { return "" }
    }
}

pub async fn main() {
    let mode = chosen().trim()
    if mode == "post" { println(post(1)) }
    else if mode == "early" {
        let mut text = "a" + "b"
        println(propagate(text, false) ?? 0)
    }
    else if mode == "async" {
        let mut text = "a" + "b"
        println(await async_post(text))
    }
    else if mode == "requires" { println(divide(-1)) }
    else if mode == "divide" { println(divide(0)) }
    else if mode == "overflow" { println(overflow(9223372036854775807)) }
    else if mode == "cast" { println(cast(-1.0)) }
    else { println(await values()) }
}

test "native old ownership" { assert await values() == 42 }
"#;

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn scratch(name: &str) -> PathBuf {
    let base = std::env::current_exe().unwrap();
    let dir = base
        .parent()
        .unwrap()
        .join(format!("old_contracts_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn run_case(command: &mut Command, dir: &Path, case: &str) -> Output {
    let input = dir.join("case.txt");
    fs::write(&input, format!("{case}\n")).unwrap();
    command.stdin(File::open(input).unwrap()).output().unwrap()
}

const CONTRACT_TRAPS: [(&str, &str); 4] = [
    ("post", "E3013"),
    ("early", "E3013"),
    ("async", "E3013"),
    ("requires", "E3012"),
];
const ARITHMETIC_TRAPS: [(&str, &str); 3] = [
    ("divide", "E3020"),
    ("overflow", "E3021"),
    ("cast", "E3021"),
];

fn check_values(dir: &Path, mut command: Command) -> Output {
    let values = run_case(&mut command, dir, "values");
    assert!(values.status.success(), "{values:?}");
    assert_eq!(stdout(&values), "42\n");
    values
}

fn check_traps(dir: &Path, traps: &[(&str, &str)], mut run: impl FnMut() -> Command) {
    for (case, code) in traps {
        let output = run_case(&mut run(), dir, case);
        assert_eq!(output.status.code(), Some(101), "{case}: {output:?}");
        assert!(stdout(&output).is_empty(), "{case}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(code),
            "{case}: {output:?}"
        );
    }
}

#[cfg(feature = "map-counters")]
fn assert_no_live_allocations(output: &Output) {
    let err = String::from_utf8_lossy(&output.stderr);
    let json = err
        .lines()
        .find_map(|line| line.strip_prefix("AVOCET_MAP_COUNTERS "))
        .unwrap_or_else(|| panic!("missing allocation counts: {err}"));
    let counts: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(counts["live_objects"], 0, "{counts}");
    assert_eq!(counts["live_bytes"], 0, "{counts}");
    assert_eq!(counts["alloc_count"], counts["free_count"], "{counts}");
}

#[test]
fn old_contracts_jit() {
    let dir = scratch("jit");
    let source = dir.join("cases.avo");
    fs::write(&source, SOURCE).unwrap();
    let audit = avocet()
        .args(["test", "--filter", "native old ownership"])
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .env("AVOCET_DUMP_MAP_COUNTERS", "1")
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        audit.status.success() && stdout(&audit).contains("1 passed; 0 failed"),
        "{audit:?}"
    );
    #[cfg(feature = "map-counters")]
    assert_no_live_allocations(&audit);
    let mut run = avocet();
    run.arg("run").arg(&source);
    check_values(&dir, run);
    fs::remove_dir_all(dir).unwrap();
}

fn check_jit_traps(name: &str, traps: &[(&str, &str)]) {
    let dir = scratch(name);
    let source = dir.join("cases.avo");
    fs::write(&source, SOURCE).unwrap();
    check_traps(&dir, traps, || {
        let mut command = avocet();
        command.arg("run").arg(&source);
        command
    });
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn old_contracts_jit_contract_traps() {
    check_jit_traps("jit_contract_traps", &CONTRACT_TRAPS);
}

#[test]
fn old_contracts_jit_arithmetic_traps() {
    check_jit_traps("jit_arithmetic_traps", &ARITHMETIC_TRAPS);
}

#[test]
fn old_contracts_aot() {
    let dir = scratch("aot");
    let source = dir.join("cases.avo");
    fs::write(&source, SOURCE).unwrap();
    for (name, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg(&source)
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        if name == "release" {
            if !build.status.success()
                && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
                && String::from_utf8_lossy(&build.stderr).contains("LLVM compiler unavailable")
            {
                break;
            }
            assert!(stdout(&build).contains("LLVM -O3:"), "{build:?}");
        }
        assert!(build.status.success(), "{name}: {build:?}");
        let run = || {
            let mut command = Command::new(&exe);
            command.env("AVOCET_DUMP_MAP_COUNTERS", "1");
            command
        };
        let _output = check_values(&dir, run());
        check_traps(&dir, &CONTRACT_TRAPS, run);
        check_traps(&dir, &ARITHMETIC_TRAPS, run);
        #[cfg(feature = "map-counters")]
        assert_no_live_allocations(&_output);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(feature = "mlir")]
#[test]
fn old_contracts_wasm() {
    let dir = scratch("wasm");
    let source = dir.join("wasm.avo");
    let wasm = dir.join("wasm.wasm");
    fs::write(&source, "fn f(n: i64) -> i64\n    ensures result == old(n)\n{ return n }\npub fn main() { println(f(42)) }\n").unwrap();
    let check = avocet()
        .args(["check", "--target=wasm32-wasip2"])
        .arg(&source)
        .output()
        .unwrap();
    assert_eq!(check.status.code(), Some(1), "{check:?}");
    assert!(stdout(&check).contains("E4017"), "{check:?}");
    let build = || {
        avocet()
            .args(["build", "--target=wasm32-wasip2"])
            .arg(&source)
            .arg("-o")
            .arg(&wasm)
            .output()
            .unwrap()
    };
    let rejected = build();
    assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains("avocet.old"),
        "{rejected:?}"
    );
    assert!(!wasm.exists());

    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required"
    );
    if available {
        let control = fs::read_to_string(&source).unwrap().replace("old(n)", "n");
        fs::write(&source, control).unwrap();
        let output = build();
        assert!(output.status.success(), "{output:?}");
        let output = Command::new("wasmtime")
            .args(["run", "-C", "cache=n"])
            .arg(wasm.with_extension("component.wasm"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(stdout(&output), "42\n");
    }
    fs::remove_dir_all(dir).unwrap();
}
