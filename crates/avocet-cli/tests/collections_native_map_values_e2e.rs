//! Stored callables, composite values, and source diagnostics across the native and WASM paths.

mod support;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use serde_json::Value;

const VALUES: &str = r#"
use std.arena
use std.time

struct Node { call: (fn(Node) -> i64)?, label: str }
enum Key { Handle(Id<i64>), Empty }

fn read(node: Node) -> i64 { return node.label.len() }

fn check_capture(nested: [{i64: str}], bits: u64) -> i64 {
    assert bits == 18446744073709551615
    return nested[0][1].len()
}

fn make(n: i64) -> fn(u64) -> i64 {
    let text = "heap{n}"
    let nested = [{1: text}]
    return |bits: u64| check_capture(nested, bits)
}

fn relay<T>(input: {str: T}) -> {str: T} { return input }

fn exercise() -> i64 {
    let mut total = 0
    for n in 0..32 {
        let mut m: {str: fn(u64) -> i64} = {:}
        assert not m.contains("first")
        m["first"] = make(n)
        let saved = relay(m)
        m["first"] = |bits: u64| i64(bits >> 63)
        m["second"] = |bits: u64| i64(bits >> 62)
        assert m["first"](18446744073709551615) == 1
        let length = "heap{n}".len()
        match saved.get("first") {
            Some(f) => { assert f(18446744073709551615) == length }
            none => { assert false }
        }
        for (key, f) in m {
            if key == "first" {
                assert f(18446744073709551615) == 1
            } else {
                assert key == "second" and f(18446744073709551615) == 3
            }
            m[key] = make(n)
        }
        match m.remove("first") {
            Some(f) => { assert f(18446744073709551615) == length }
            none => { assert false }
        }
        match m.remove("first") {
            Some(_) => { assert false }
            none => {}
        }
        assert m.len == 1 and saved.len == 1
        total += saved["first"](18446744073709551615)
    }
    let mut pool = std.arena.Pool.new<i64>()
    let id = pool.insert(42)
    let mut ids: {i64: Id<i64>?} = {0: none, 1: Some(id)}
    assert ids.get(0) == Some(none) and ids.get(1) == Some(Some(id))
    assert ids.get(2) == none and ids.remove(0) == Some(none) and ids.remove(0) == none
    let values: {i64: Result<(Key, time.Duration)?, str>} = {1: Ok(Some((Key.Handle(id), time.ms(5))))}
    assert values[1] == Ok(Some((Key.Handle(id), time.ms(5))))
    let mut empty_payload: {bool: ()} = {true: ()}
    assert empty_payload.remove(true) == Some(()) and empty_payload.get(true) == none
    let labels = ["{total}"]
    let no_result = |bits: u64| { assert bits == 18446744073709551615 and labels[0] == "182" }
    let callbacks: {i64: Result<[(fn(u64) -> ())?], str>} = {0: Ok([Some(no_result)])}
    match callbacks[0] {
        Ok(entries) => { match entries[0] {
            Some(f) => { f(18446744073709551615) }
            none => { assert false }
        } }
        Err(_) => { assert false }
    }
    let recursive = {1: read}
    assert recursive[1](Node { call: Some(read), label: "test" }) == 4
    return total
}

test "map storage" { assert exercise() == 182 }
"#;

const PYTHON: &str = r#"
fn tracked(n: i64) -> Result<py.Object, PyError> {
    return py.eval("type('MapProbe', (), dict(__del__=lambda self: __import__('builtins')._avocet_map_drops.append({n})))()")
}

fn store() -> Result<(), PyError> {
    let first = tracked(1)?
    let mut values = {1: first, 2: tracked(2)?}
    let snapshot = values
    values[1] = tracked(3)?
    match values.remove(2) {
        Some(removed) => { let _ = removed.attr("__class__")? }
        none => { assert false }
    }
    let _ = snapshot[1].attr("__class__")?
    return Ok(())
}

fn exercise_python() -> Result<bool, PyError> {
    let _ = py.eval("setattr(__import__('builtins'), '_avocet_map_drops', [])")?
    store()?
    let counted = py.eval("sorted(__import__('builtins')._avocet_map_drops) == [1, 2, 3]")?
    return counted.to_bool()
}

pub fn main() {
    if not py.available() {
        println("CPython unavailable")
        return
    }
    match exercise_python() {
        Ok(released_once) => { assert released_once }
        Err(_) => { assert false }
    }
    println("ok")
}
"#;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("avocet_native_map_{name}_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, source: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, source).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn run(command: &mut Command) -> Output {
    command
        .output()
        .unwrap_or_else(|error| panic!("{command:?}: {error}"))
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn assert_output(output: Output, expected: &str) {
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output), expected, "{output:?}");
}

fn build_native(source: &Path, release: bool) -> Option<PathBuf> {
    let name = if release { "release" } else { "debug" };
    let exe = source.with_extension(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let mut build = avocet();
    build.args(["build", "-o"]).arg(&exe).arg(source);
    if release {
        build.arg("--release");
    }
    let output = run(&mut build);
    if release {
        let report = stdout(&output);
        if !output.status.success()
            && String::from_utf8_lossy(&output.stderr).contains("LLVM compiler unavailable")
            && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
        {
            support::missing_dependency("LLVM compiler unavailable");
            return None;
        }
        let (_, counts) = report
            .split_once("llvm-fns=")
            .unwrap_or_else(|| panic!("{output:?}"));
        let counts = counts.split_whitespace().next().unwrap();
        let (compiled, total) = counts.trim_end_matches(',').split_once('/').unwrap();
        assert_eq!(compiled, total, "{output:?}");
        assert_ne!(compiled, "0", "{output:?}");
    }
    assert!(output.status.success(), "{output:?}");
    Some(exe)
}

#[test]
fn map_values_run_and_release_on_native_backends() {
    let dir = Scratch::new("native");
    let source = dir.write(
        "values.avo",
        &format!("{VALUES}\npub fn main() {{ println(exercise()) }}"),
    );
    let audit = run(avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .env("AVOCET_MAP_SLOT_CANARY", "1")
        .arg("test")
        .arg(&source));
    assert!(
        audit.status.success() && stdout(&audit).contains("1 passed; 0 failed"),
        "{audit:?}"
    );
    assert_output(run(avocet().arg("run").arg(&source)), "182\n");
    for release in [false, true] {
        if let Some(exe) = build_native(&source, release) {
            assert_output(run(&mut Command::new(exe)), "182\n");
        }
    }
}

#[test]
fn map_values_release_external_resources_once_on_each_native_backend() {
    let dir = Scratch::new("python");
    let source = dir.write("external.avo", PYTHON);
    let jit = run(avocet().arg("run").arg(&source));
    if jit.status.success() && stdout(&jit) == "CPython unavailable\n" {
        assert!(std::env::var_os("AVOCET_TEST_REQUIRE_PYTHON").is_none());
        support::missing_dependency("CPython runtime unavailable");
        return;
    }
    assert_output(jit, "ok\n");
    for release in [false, true] {
        if let Some(exe) = build_native(&source, release) {
            assert_output(run(&mut Command::new(exe)), "ok\n");
        }
    }
}

#[cfg(feature = "mlir")]
fn wasmtime_available() -> bool {
    if !Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        assert!(std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none());
        support::missing_dependency("Wasmtime CLI unavailable");
        return false;
    }
    true
}

#[cfg(feature = "mlir")]
#[test]
fn map_values_run_and_release_on_wasm() {
    if !wasmtime_available() {
        return;
    }
    let dir = Scratch::new("wasm");
    let source = dir.write(
        "values.avo",
        &format!("{VALUES}\npub fn main() {{ println(exercise()) }}"),
    );
    let module = source.with_extension("wasm");
    let build = run(avocet()
        .env("AVOCET_WASM_HEAP_STATS", "1")
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&module)
        .arg(&source));
    assert!(build.status.success(), "{build:?}");
    let output = run(Command::new("wasmtime")
        .args(["run", "-C", "cache=n"])
        .arg(module));
    let stderr = String::from_utf8(output.stderr.clone()).unwrap();
    assert_output(output, "182\n");
    let stats: Vec<u64> = stderr.lines().map(|line| line.parse().unwrap()).collect();
    let [allocations, frees, reused, live, _, _] = stats[..] else {
        panic!("{stderr}");
    };
    assert!(allocations > 32 && reused > 0, "{stderr}");
    assert_eq!((frees, live), (allocations, 0), "{stderr}");
}

fn diagnostics(args: &[&str], source: &Path) -> Value {
    let output = run(avocet()
        .args(args)
        .arg("--error-format=ai-json")
        .arg(source));
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    serde_json::from_slice::<Value>(&output.stdout).unwrap()["diagnostics"].clone()
}

fn assert_diagnostic(report: &Value, code: &str, reason: &str, line: u64, binding: &str) {
    let diag = report.as_array().unwrap().iter().find(|diag| {
        diag["code"] == code
            && diag["message"]
                .as_str()
                .is_some_and(|message| message.contains(reason))
            && diag["spans"][0]["line"] == line
    });
    let diag =
        diag.unwrap_or_else(|| panic!("{code} at line {line} containing {reason:?}: {report}"));
    assert!(
        diag["spans"][0]["file"]
            .as_str()
            .unwrap()
            .ends_with(binding),
        "{diag}"
    );
    assert!(
        diag["spans"][0]["col_start"].as_u64().unwrap() > 0,
        "{diag}"
    );
}

#[test]
fn missing_callable_map_key_traps_on_all_backends() {
    let dir = Scratch::new("missing");
    let source = dir.write(
        "missing.avo",
        r#"
pub fn main() {
    let empty: {i64: fn(u64) -> ()} = {:}
    let f = empty[0]
    f(0)
}
"#,
    );
    let assert_trap = |output: Output| {
        assert!(
            !output.status.success() && output.stdout.is_empty(),
            "{output:?}"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("E3099"),
            "{output:?}"
        );
    };
    assert_trap(run(avocet().arg("run").arg(&source)));
    for release in [false, true] {
        if let Some(exe) = build_native(&source, release) {
            assert_trap(run(&mut Command::new(exe)));
        }
    }
    #[cfg(feature = "mlir")]
    if wasmtime_available() {
        let module = source.with_extension("wasm");
        let build = run(avocet()
            .args(["build", "--target=wasm32-wasip2", "-o"])
            .arg(&module)
            .arg(&source));
        assert!(build.status.success(), "{build:?}");
        assert_trap(run(Command::new("wasmtime")
            .args(["run", "-C", "cache=n"])
            .arg(module)));
    }
}

#[test]
fn map_storage_rejections_name_the_source_on_native_and_wasm() {
    let cases = [
        (
            "callable",
            "{i64: fn({u8: i64}) -> ()}",
            "E4017",
            "callable ABI",
        ),
        (
            "record",
            "{i64: fn(Carrier<i64>) -> ()}",
            "E4017",
            "unsupported Map key type",
        ),
        (
            "enum",
            "{i64: Result<(fn() -> Wrapped)?, str>}",
            "E4017",
            "unsupported Map key type",
        ),
        ("task", "{i64: TaskHandle<i64>}", "E2044", "map value"),
        ("scope", "{i64: TaskScope}", "E2044", "map value"),
        (
            "view",
            "{i64: Result<(ffi.View<i64>?, str), str>}",
            "E6010",
            "tuple element 0",
        ),
        (
            "pin",
            "{i64: {i64: ffi.PinGuard<i64>}}",
            "E6010",
            "map value",
        ),
    ];
    let dir = Scratch::new("diagnostics");
    for (name, ty, code, reason) in cases {
        let file = format!("{name}.avo");
        let source = dir.write(&file, &format!(
            "struct Carrier<T> {{ item: {{u8: T}} }}\nenum Wrapped {{ Bad(Carrier<i64>), Empty }}\npub fn main() {{\n    let values: {ty} = {{:}}\n    println(values.len)\n}}\n"
        ));
        let check = diagnostics(&["check"], &source);
        assert_diagnostic(&check, code, reason, 4, &file);
        for args in [&["run"][..], &["build"], &["build", "--release"]] {
            assert_eq!(check, diagnostics(args, &source), "{name} {args:?}");
        }
        #[cfg(feature = "mlir")]
        assert_wasm_rejection(&source, code, reason, 4, &file);
    }
}

#[cfg(feature = "mlir")]
fn assert_wasm_rejection(source: &Path, code: &str, reason: &str, line: u64, file: &str) {
    let check = diagnostics(&["check", "--target=wasm32-wasip2"], source);
    assert_diagnostic(&check, code, reason, line, file);
    assert_eq!(
        check,
        diagnostics(&["build", "--target=wasm32-wasip2"], source)
    );
}

#[cfg(feature = "mlir")]
#[test]
fn map_storage_rejections_cover_wasm_signatures_and_external_resources() {
    let dir = Scratch::new("wasm_diagnostics");
    let source = dir.write(
        "signature.avo",
        r#"
fn size(values: {i64: fn({u8: i64}) -> ()}) -> i64 { return values.len }
fn make() -> {i64: fn({u8: i64}) -> ()} { return {:} }
pub fn main() { println(size(make())) }
"#,
    );
    assert_wasm_rejection(&source, "E4017", "callable ABI", 2, "signature.avo");
    assert_wasm_rejection(&source, "E4017", "callable ABI", 3, "signature.avo");

    let source = dir.write(
        "external.avo",
        r#"
struct Wrapped<T> { map: {i64: Result<[T?], str>} }
pub fn main() {
    let empty: Wrapped<py.Object>? = none
    match empty { Some(_) => { assert false } none => {} }
}
"#,
    );
    let native = run(avocet().arg("check").arg(&source));
    assert!(native.status.success(), "{native:?}");
    assert_wasm_rejection(
        &source,
        "E4017",
        "py.Object: its runtime release",
        4,
        "external.avo",
    );
}
