//! Map snapshots, ownership, and missing-key traps on each execution backend.

mod support;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const VALUES: &str = r#"
use std.arena

fn zero_sized() {
    let mut flags: {bool: ()} = {:}
    let empty = flags
    flags[true] = ()
    let mut one = flags
    flags[false] = ()
    assert empty.len == 0 and one.len == 1 and flags.len == 2
    assert one.remove(true) == Some(())
    assert one.get(true) == none and flags.contains(true)
    let mut labels: {str: ()} = {"": (), "가": ()}
    let saved = labels
    assert labels.remove("가") == Some(())
    assert saved.contains("가") and labels.contains("") and labels.len == 1
}

fn sparse_integer_keys() {
    let mut numbers: {i64: i64} = {:}
    for i in 0..2048 { numbers[i * 17] = i }
    for i in 0..2048 {
        if i % 16 != 0 { let _ = numbers.remove(i * 17) }
    }
    let mut snapshot = numbers
    assert numbers.remove(17) == none
    numbers[0] = -1
    numbers[-1] = 5
    snapshot[272] = -2
    assert snapshot[0] == 0 and not snapshot.contains(-1)
    assert numbers[272] == 16 and numbers[0] == -1 and numbers[-1] == 5
    let mut total = 0
    for (key, value) in snapshot {
        if key == 272 { assert value == -2 }
        else { assert key == value * 17 }
        numbers[key] = value
        total += key
    }
    assert total == 2210816 and snapshot.len == 128 and numbers.len == 129
}

fn heap_keys() {
    let mut words: {str: i32} = {:}
    for i in 0..257 { words["키-{i}"] = i32(i) }
    for i in 2..256 { let _ = words.remove("키-{i}") }
    let mut snapshot = words
    words["키-{0}"] = -4
    snapshot["키-{1}"] = -8
    assert words["키-1"] == 1 and snapshot["키-0"] == 0
    words = {:}
    assert snapshot["키-1"] == -8 and snapshot["키-256"] == 256
    assert snapshot.len == 3 and snapshot.get("키-255") == none
}

fn two_words() {
    let mut pool = std.arena.Pool.new<i64>()
    let first = pool.insert(7)
    let second = pool.insert(9)
    let mut numbers = {0: first, 1: second}
    let mut names = {"key-{0}": first, "key-{1}": second}
    let originals = numbers
    let saved = names
    numbers[0] = second
    names["key-0"] = second
    assert numbers[0] == second and originals[0] == first
    assert names.remove("key-1") == Some(second) and saved["key-1"] == second
    assert names["key-0"] == second and saved["key-0"] == first
}

fn managed_values() {
    let mut words = {"owned-key-{17}": "owned-value-{17}", "keep-{31}": "keep-value-{31}"}
    let mut snapshot = words
    words["owned-key-17"] = "new-{11}"
    snapshot["keep-31"] = "new-{23}"
    assert snapshot["owned-key-17"] == "owned-value-17"
    assert words["keep-31"] == "keep-value-31"
    let taken = words.remove("owned-key-17")
    words = {:}
    assert taken == Some("new-11") and snapshot["keep-31"] == "new-23"
}

fn exercise() -> i64 {
    zero_sized()
    sparse_integer_keys()
    heap_keys()
    two_words()
    managed_values()
    return 42
}

pub fn main() { println(exercise()) }
test "map cow ownership" { assert exercise() == 42 }
"#;

const MISSING: &str = r#"
fn missing() -> i64 {
    let mut data = {"a": 1, "b": 2}
    let snapshot = data
    let _ = data.remove("b")
    assert snapshot["b"] == 2
    return data["b"]
}

pub fn main() { println(missing()) }
test "map cow missing" { assert missing() == 0 }
"#;

struct Scratch(PathBuf);

impl Scratch {
    fn new(backend: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "avocet_map_cow_trivial_{backend}_{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, contents: &str) -> PathBuf {
        let source = self.0.join(name);
        fs::write(&source, contents).unwrap();
        source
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

fn assert_values(output: &Output) {
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(output), "42\n", "{output:?}");
}

fn assert_trap(output: &Output) {
    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("E3099"),
        "{output:?}"
    );
}

#[cfg(feature = "map-counters")]
fn assert_native_ownership(output: &Output) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let json = stderr
        .lines()
        .find_map(|line| line.strip_prefix("AVOCET_MAP_COUNTERS "))
        .unwrap_or_else(|| panic!("missing allocation counts: {stderr}"));
    let counts: serde_json::Value = serde_json::from_str(json).unwrap();
    // Cranelift can copy directly when sharing is known. LLVM can use the owned COW ABI.
    assert!(counts["map_copies"].as_u64().unwrap() >= 6, "{counts}");
    assert!(counts["clone_callbacks"].as_u64().unwrap() > 0, "{counts}");
    assert_eq!(counts["live_objects"], 0, "{counts}");
    assert_eq!(counts["live_bytes"], 0, "{counts}");
    assert_eq!(counts["alloc_count"], counts["free_count"], "{counts}");
}

#[test]
fn map_cow_trivial_jit() {
    let dir = Scratch::new("jit");
    let source = dir.write("values.avo", VALUES);
    let audit = run(avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .env("AVOCET_DUMP_MAP_COUNTERS", "1")
        .arg("test")
        .arg(&source));
    assert!(
        audit.status.success() && stdout(&audit).contains("1 passed; 0 failed"),
        "{audit:?}"
    );
    #[cfg(feature = "map-counters")]
    assert_native_ownership(&audit);
    assert_values(&run(avocet().arg("run").arg(source)));

    let source = dir.write("missing.avo", MISSING);
    let trap = run(avocet()
        .args(["test", "--error-format=ai-json"])
        .arg(source));
    assert!(!trap.status.success(), "{trap:?}");
    let report: serde_json::Value = serde_json::from_slice(&trap.stdout).unwrap();
    assert_eq!(report["diagnostics"][0]["code"], "E3099", "{report}");
}

fn native(dir: &Scratch, source: &Path, name: &str, flags: &[&str]) -> Option<PathBuf> {
    let target = dir
        .0
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let output = run(avocet()
        .arg("build")
        .args(flags)
        .arg("-o")
        .arg(&target)
        .arg(source));
    if flags.contains(&"--release") {
        if !output.status.success()
            && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
            && String::from_utf8_lossy(&output.stderr).contains("LLVM compiler unavailable")
        {
            support::missing_dependency("LLVM compiler unavailable");
            return None;
        }
        let summary = stdout(&output);
        let (_, counts) = summary
            .split_once("llvm-fns=")
            .unwrap_or_else(|| panic!("{output:?}"));
        let (compiled, total) = counts
            .split_whitespace()
            .next()
            .unwrap()
            .trim_end_matches(',')
            .split_once('/')
            .unwrap();
        assert_eq!(compiled, total, "{output:?}");
        assert_ne!(compiled, "0", "{output:?}");
    }
    assert!(output.status.success(), "{output:?}");
    Some(target)
}

fn check_native(backend: &str, flags: &[&str]) {
    let dir = Scratch::new(backend);
    let source = dir.write("values.avo", VALUES);
    let Some(exe) = native(&dir, &source, "values", flags) else {
        return;
    };
    let output = run(Command::new(exe).env("AVOCET_DUMP_MAP_COUNTERS", "1"));
    assert_values(&output);
    #[cfg(feature = "map-counters")]
    assert_native_ownership(&output);
    let source = dir.write("missing.avo", MISSING);
    let exe = native(&dir, &source, "missing", flags).unwrap();
    assert_trap(&run(&mut Command::new(exe)));
}

#[test]
fn map_cow_trivial_debug() {
    check_native("debug", &[]);
}

#[test]
fn map_cow_trivial_llvm_release() {
    check_native("release", &["--release"]);
}

#[cfg(feature = "mlir")]
#[test]
fn map_cow_trivial_wasm() {
    if !Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        assert!(
            std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
            "Wasmtime CLI is required"
        );
        support::missing_dependency("Wasmtime CLI unavailable");
        return;
    }
    let dir = Scratch::new("wasm");
    for (name, text) in [("values", VALUES), ("missing", MISSING)] {
        let source = dir.write(&format!("{name}.avo"), text);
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
        if name == "missing" {
            assert_trap(&output);
        } else {
            assert_values(&output);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stats: Vec<u64> = stderr.lines().map(|line| line.parse().unwrap()).collect();
            let [allocations, frees, reused, live, _, _] = stats[..] else {
                panic!("{stderr}");
            };
            assert!(allocations > 0 && reused > 0, "{stderr}");
            assert_eq!((frees, live), (allocations, 0), "{stderr}");
        }
    }
}
