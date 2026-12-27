//! The same opaque function values, ownership paths and traps on all executable backends.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct TestTempDir(PathBuf);

impl TestTempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("avocet_{name}_{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const LIB: &str = r#"
pub fn add(n: i64) -> i64 { return n + 20 }
pub fn ident<T>(n: T) -> T { return n }

fn private(n: i64) -> i64 { return n * 2 }

pub fn make(offset: i64) -> fn(i64) -> i64 {
    let f = private
    return |n: i64| f(n) + offset
}
"#;

const SOURCE: &str = r#"
use lib as imported
use std.arena

struct Handler { call: fn(i64) -> i64 }
enum Event { Set(i64), Reset }

fn inc(n: i64) -> i64 { return n + 1 }
fn apply(f: fn(i64) -> i64, n: i64) -> i64 { return f(n) }
fn ident<T>(value: T) -> T { return value }
fn select(flag: bool, f: fn(i64) -> i64) -> fn(i64) -> i64 {
    if flag { return f }
    return inc
}
fn make(n: i64) -> fn(i64) -> i64 {
    let text = "item{n}"
    let items = [text, "other"]
    let adjust: i8 = -5
    return |x: i64| x + text.len() + items[0].len() + i64(adjust)
}
fn numeric(x: i16, y: u8, z: f32) -> f32 { return f32(x) + f32(y) + z }
fn narrowed(x: i8) -> i8 { return x + 1 }
fn ignore(x: str) { assert x == "good" }
fn extract(event: Event) -> i64 {
    match event { Event.Set(n) => { return n }
        Event.Reset => { return 0 } }
}
fn id_round_trip(handle: Id<i64>) -> Id<i64> { return handle }
fn take(s: str) -> str {
    let mut chars = [s]
    chars.push("next")
    return chars[0]
}

fn exercise() -> i64 {
    let simple: fn(i64) -> i64 = |n: i64| n - 1
    assert apply(simple, 43) == 42
    let generic = ident<i64>
    let foreign_generic = imported.ident<i64>
    assert foreign_generic(generic(42)) == 42
    let unsigned = ident<u64>
    let max: u64 = 18446744073709551615
    assert unsigned(max) == max
    let foreign = imported.add
    assert apply(foreign, 22) == 42
    assert apply(imported.make(2), 20) == 42

    let construct: fn(i64) -> Event = Event.Set
    assert extract(construct(42)) == 42
    let floats = numeric
    assert floats(-32768, 255, 0.5) == numeric(-32768, 255, 0.5)
    let narrow = narrowed
    assert i64(narrow(-128)) == -127
    let unit = ignore
    unit("good")
    let string_value = take
    let s = "{42}"
    assert string_value(s) == s
    let mut pool = std.arena.Pool.new<i64>()
    let id = pool.insert(42)
    let id_fn = id_round_trip
    let optional_id: Id<i64>? = id
    let capture_id = || optional_id
    assert id_fn(id) == id
    assert capture_id() == optional_id

    let optional: (fn(i64) -> i64)? = make(42)
    match optional {
        Some(f) => { assert f(35) == 42 }
        none => { assert false }
    }
    let mut pool_of_fns: Pool<fn(i64) -> i64> = std.arena.Pool.new()
    let fn_id = pool_of_fns.insert(make(42))
    match pool_of_fns.get(fn_id) {
        Some(f) => { assert f(35) == 42 }
        none => { assert false }
    }

    let mut total = 0
    for i in 0..128 {
        let f = select(true, make(42))
        let mut handler = Handler { call: f }
        let saved = handler
        handler.call = inc
        let mut callbacks = [f, handler.call]
        let prior = callbacks
        callbacks[0] = inc
        let original = prior[0]
        let changed = callbacks[0]
        let mut map = {"f": original}
        let archived = map
        map["f"] = changed
        let got = archived["f"]
        let tuple = (got, i)
        let indirect = tuple.0
        total += saved.call(1) + handler.call(1) + indirect(1) + original(1) + changed(1)
    }
    return total
}

fn crash(n: i64) -> i64 {
    let offset = 42
    let divide = |divisor: i64| offset / divisor
    return divide(n)
}

test "values" { assert exercise() == 3584 }
test "trap" { assert crash(0) == 42 }
"#;

const NATIVE_MAIN: &str = r#"
use std.io

pub fn main() {
    let input = io.read_line()
    match input {
        Ok(line) => {
            if (line ?? "").trim() == "trap" {
                println(crash(0))
                return
            }
        }
        Err(_) => {}
    }
    println(exercise())
}

"#;

#[cfg(feature = "mlir")]
const WASM_MAIN: &str = r#"
pub fn main() { println(exercise()) }
pub fn trigger_trap() { println(crash(0)) }
"#;

fn avocet() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
    command.env("AVOCET_STRICT_ALLOC_AUDIT", "1");
    command
}

fn fixture(dir: &TestTempDir, entry: &str) -> PathBuf {
    dir.write("lib.avo", LIB);
    dir.write("main.avo", &(String::from(entry) + SOURCE))
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&[&output.stdout[..], &output.stderr[..]].concat()).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn run(command: &mut Command) -> Output {
    command
        .output()
        .unwrap_or_else(|err| panic!("{command:?}: {err}"))
}

fn assert_runs(dir: &TestTempDir, mut command: impl FnMut() -> Command) -> Output {
    let input = dir.write("input.txt", "\n");
    let success = run(command().stdin(fs::File::open(input).unwrap()));
    assert!(success.status.success(), "{}", text(&success));
    assert_eq!(stdout(&success), "3584\n");

    let input = dir.write("trap.txt", "trap\n");
    let trap = run(command().stdin(fs::File::open(input).unwrap()));
    assert!(!trap.status.success(), "{}", text(&trap));
    assert!(trap.stdout.is_empty(), "{}", text(&trap));
    assert!(text(&trap).contains("E3020"), "{}", text(&trap));
    success
}

#[test]
fn function_values_in_jit() {
    let dir = TestTempDir::new("fn_values_jit");
    let source = fixture(&dir, NATIVE_MAIN);
    let values = run(avocet().args(["test", "--filter=values"]).arg(&source));
    assert!(values.status.success(), "{}", text(&values));
    assert!(
        text(&values).contains("1 passed; 0 failed"),
        "{}",
        text(&values)
    );
    let trap = run(avocet().args(["test", "--filter=trap"]).arg(&source));
    assert!(!trap.status.success(), "{}", text(&trap));
    assert!(text(&trap).contains("E3020"), "{}", text(&trap));
}

fn native_build(name: &str, flags: &[&str]) {
    let dir = TestTempDir::new(name);
    let source = fixture(&dir, NATIVE_MAIN);
    let exe = source.with_file_name(format!("program{}", std::env::consts::EXE_SUFFIX));
    let build = run(avocet()
        .arg("build")
        .args(flags)
        .arg("-o")
        .arg(&exe)
        .arg(&source));
    let report = text(&build);
    if flags.contains(&"--release") {
        if report.contains("LLVM compiler unavailable")
            && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
        {
            return;
        }
        let counts = report
            .split("llvm-fns=")
            .nth(1)
            .and_then(|s| s.split([']', ',', '\n']).next());
        let (compiled, total) = counts
            .and_then(|s| s.split_once('/'))
            .unwrap_or_else(|| panic!("{report}"));
        assert_eq!(compiled, total, "{report}");
    }
    assert!(build.status.success(), "{report}");
    assert_runs(&dir, || Command::new(&exe));
}

#[test]
fn function_values_in_debug() {
    native_build("fn_values_debug", &[]);
}

#[test]
fn function_values_in_strict_llvm_release() {
    native_build("fn_values_release", &["--release"]);
}

#[cfg(feature = "mlir")]
#[test]
fn function_values_in_wasm() {
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required"
    );
    if !available {
        return;
    }
    let dir = TestTempDir::new("fn_values_wasm");
    let source = fixture(&dir, WASM_MAIN);
    let check = run(avocet()
        .args(["check", "--target=wasm32-wasip2"])
        .arg(&source));
    assert!(check.status.success(), "{}", text(&check));
    let wasm = source.with_file_name("program.wasm");
    let build = run(avocet()
        .env("AVOCET_WASM_HEAP_STATS", "1")
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&wasm)
        .arg(&source));
    assert!(build.status.success(), "{}", text(&build));
    let component = run(Command::new("wasmtime")
        .args(["run", "-C", "cache=n"])
        .arg(wasm.with_extension("component.wasm")));
    assert!(component.status.success(), "{}", text(&component));
    assert_eq!(stdout(&component), "3584\n");
    let trap = run(Command::new("wasmtime")
        .args(["run", "-C", "cache=n", "--invoke", "trigger_trap"])
        .arg(&wasm));
    assert!(!trap.status.success(), "{}", text(&trap));
    assert!(text(&trap).contains("E3020"), "{}", text(&trap));
    let output = run(Command::new("wasmtime")
        .args(["run", "-C", "cache=n"])
        .arg(&wasm));
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(stdout(&output), "3584\n");
    let stderr = String::from_utf8(output.stderr).unwrap();
    let stats: Vec<i64> = stderr.lines().map(|line| line.parse().unwrap()).collect();
    let [allocs, frees, reused, live, _, _] = stats[..] else {
        panic!("{stderr}")
    };
    assert!(allocs > 128 && reused > 0, "{stderr}");
    assert_eq!((allocs, live), (frees, 0), "{stderr}");
}

#[cfg(feature = "mlir")]
#[test]
fn wasm_function_value_diagnostics_agree_between_check_and_build() {
    fn diagnostics(args: &[&str], source: &std::path::Path) -> serde_json::Value {
        let output = run(avocet()
            .args(args)
            .arg("--error-format=ai-json")
            .arg(source));
        assert_eq!(output.status.code(), Some(1), "{}", text(&output));
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["diagnostics"].clone()
    }

    let dir = TestTempDir::new("fn_values_wasm_diagnostics");
    let cases = [
        (
            "wit.avo",
            "pub fn exported(f: fn(i64) -> i64) -> i64 { return f(1) }\npub fn main() {}\n",
            "component ABI",
            1,
        ),
        (
            "unsupported.avo",
            "fn work(m: {u8: i64}) {}\npub fn main() { let f = work }\n",
            "callable ABI",
            2,
        ),
    ];
    for (file, source, reason, line) in cases {
        let source = dir.write(file, source);
        let check = diagnostics(&["check", "--target=wasm32-wasip2"], &source);
        assert_eq!(
            check,
            diagnostics(&["build", "--target=wasm32-wasip2"], &source)
        );
        // The Map key type of `unsupported.avo` also has a storage diagnostic of its own.
        let found = check.as_array().unwrap().iter().find(|diagnostic| {
            [&diagnostic["message"], &diagnostic["spans"][0]["label"]]
                .iter()
                .any(|text| text.as_str().is_some_and(|text| text.contains(reason)))
        });
        let found = found.unwrap_or_else(|| panic!("{check}"));
        assert_eq!(found["code"], "E4017", "{check}");
        let span = &found["spans"][0];
        assert_eq!(span["line"], line, "{check}");
    }

    let source = dir.write(
        "mutable.avo",
        r#"
fn invalid() -> fn() -> i64 {
    let mut x = 41
    let f: fn() -> i64 = || x + 1
    x = 42
    return f
}
pub fn main() { println(invalid()()) }
test "invalid" { invalid() }
"#,
    );
    let check = diagnostics(&["check", "--target=wasm32-wasip2"], &source);
    assert_eq!(check[0]["code"], "E4017", "{check}");
    assert_eq!(check[0]["spans"][0]["line"], 4, "{check}");
    for args in [
        &["build", "--target=wasm32-wasip2"][..],
        &["test"],
        &["build"],
        &["build", "--release"],
    ] {
        assert_eq!(check, diagnostics(args, &source), "{args:?}");
    }
}
