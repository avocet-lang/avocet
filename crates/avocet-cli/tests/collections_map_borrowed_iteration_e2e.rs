//! Snapshot, exit and allocation parity for Map traversal.

mod support;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const VALUES: &str = include_str!("../../../tests/llvm_values/map_borrowed_iteration.avo");
const SUSPENSION: &str =
    include_str!("../../../tests/llvm_values/map_borrowed_iteration_async.avo");
const TRAP: &str = r#"
fn fail(data: {str: [str]}) -> i64 {
    for (_, xs) in data { return 1 / xs.len }
    return 0
}
fn main() { println(fail({"x": []})) }
test "map body trap" { assert fail({"x": []}) == 0 }
"#;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("avocet_map_iter_{name}_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(format!("{name}.avo"));
        fs::write(&path, text).unwrap();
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
        .unwrap_or_else(|e| panic!("{command:?}: {e}"))
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_stdout(output: &Output, expected: &str) {
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(output), expected, "{output:?}");
}

#[cfg(feature = "map-counters")]
fn counters(output: &Output) -> serde_json::Value {
    let err = stderr(output);
    let json = err
        .lines()
        .find_map(|line| line.strip_prefix("AVOCET_MAP_COUNTERS "))
        .unwrap_or_else(|| panic!("missing native Map counters: {err}"));
    let counts: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(counts["live_objects"], 0, "{counts}");
    assert_eq!(counts["live_bytes"], 0, "{counts}");
    assert_eq!(counts["alloc_count"], counts["free_count"], "{counts}");
    counts
}

fn test_jit(temp: &Scratch, name: &str, source: &str) -> Output {
    run(avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .env("AVOCET_DUMP_MAP_COUNTERS", "1")
        .arg("test")
        .arg(temp.write(name, source)))
}

#[test]
fn map_iteration_jit() {
    let temp = Scratch::new("jit");
    for (name, source) in [("values", VALUES), ("suspension", SUSPENSION)] {
        let out = test_jit(&temp, name, source);
        assert!(
            out.status.success() && stdout(&out).contains("1 passed; 0 failed"),
            "{out:?}"
        );
        if name == "suspension" {
            let text = stdout(&out);
            assert!(
                text.contains("cancel t-1 ab") && !text.contains("resumed"),
                "{out:?}"
            );
        }
        #[cfg(feature = "map-counters")]
        counters(&out);
    }
    let trap = run(avocet()
        .args(["test", "--error-format=ai-json"])
        .arg(temp.write("trap", TRAP)));
    assert!(!trap.status.success(), "{trap:?}");
    let report: serde_json::Value = serde_json::from_slice(&trap.stdout).unwrap();
    assert_eq!(report["diagnostics"][0]["code"], "E3020", "{report}");
}

fn native(path: &Path, release: bool) -> Option<(PathBuf, PathBuf)> {
    let exe = path.with_extension(if cfg!(windows) { "exe" } else { "bin" });
    let ir = path.with_extension("ll");
    let mut command = avocet();
    command.arg("build");
    if release {
        command.arg("--release").arg("--emit-llvm-ir").arg(&ir);
    }
    let result = run(command.arg("-o").arg(&exe).arg(path));
    if release
        && !result.status.success()
        && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
        && stderr(&result).contains("LLVM compiler unavailable")
    {
        support::missing_dependency("LLVM compiler unavailable");
        return None;
    }
    assert!(result.status.success(), "{result:?}");
    if release {
        let summary = stdout(&result);
        let (built, total) = summary
            .split_once("llvm-fns=")
            .and_then(|(_, tail)| tail.split_whitespace().next())
            .and_then(|ratio| ratio.trim_end_matches(',').split_once('/'))
            .unwrap_or_else(|| panic!("{result:?}"));
        assert_eq!(built, total, "{result:?}");
        assert_ne!(built, "0", "{result:?}");
    }
    Some((exe, ir))
}

fn run_native(exe: &Path) -> Output {
    run(Command::new(exe).env("AVOCET_DUMP_MAP_COUNTERS", "1"))
}

fn check_native(release: bool) {
    let temp = Scratch::new(if release { "llvm" } else { "debug" });
    for (name, source, expected) in [
        ("values", VALUES, "42\n"),
        ("suspension", SUSPENSION, "cancel t-1 ab\n7\n"),
        ("trap", TRAP, ""),
    ] {
        let Some((exe, ir)) = native(&temp.write(name, source), release) else {
            return;
        };
        if release {
            let ir = fs::read_to_string(ir).unwrap();
            for op in ["begin", "next", "end"] {
                assert!(
                    ir.contains(&format!("@avocet_map_iter_{op}_v1")),
                    "missing {op}: {ir}"
                );
            }
            assert!(!ir.contains("@avocet_map_keys_v1"), "{ir}");
            if name == "suspension" {
                assert!(ir.contains("map_cursor_") && ir.contains("__poll"), "{ir}");
            }
        }
        let out = run_native(&exe);
        if name == "trap" {
            assert!(
                !out.status.success() && stderr(&out).contains("E3020"),
                "{out:?}"
            );
        } else {
            assert_stdout(&out, expected);
            #[cfg(feature = "map-counters")]
            {
                let counts = counters(&out);
                if release {
                    assert!(counts["iter_begins"].as_u64().unwrap() > 0, "{counts}");
                    assert_eq!(counts["iter_begins"], counts["iter_ends"], "{counts}");
                    if name == "suspension" {
                        assert_eq!(counts["iter_begins"], 2, "{counts}");
                    }
                }
            }
        }
    }
}

#[test]
fn map_iteration_debug() {
    check_native(false);
}

#[test]
fn map_iteration_llvm() {
    check_native(true);
}

#[test]
#[cfg(feature = "map-counters")]
fn llvm_map_iteration_allocations_do_not_grow() {
    let temp = Scratch::new("alloc");
    let mut allocations = Vec::new();
    for n in [1, 128] {
        let text = format!(
            r#"
fn checksum(n: i64) -> i64 {{
    let mut ints: {{i64: i64}} = {{:}}
    for i in 0..n {{ ints[i] = i + 1 }}
    let words = {{"x-{{1}}": ["a" + "b"], "": ["c" + "d"]}}
    let mut total = 0
    for pair in ints {{ total += pair.0 + pair.1 }}
    for i in 0..n {{
        for (k, v) in words {{ total += k.len + v[0].len }}
    }}
    return total
}}
fn main() {{ println(checksum({n})) }}
"#
        );
        let path = temp.write(&format!("alloc_{n}"), &text);
        let Some((exe, ir)) = native(&path, true) else {
            return;
        };
        let ir = fs::read_to_string(ir).unwrap();
        assert!(
            !ir.contains("@avocet_map_keys_v1") && !ir.contains("@avocet_map_get_owned_v1"),
            "{ir}"
        );
        let out = run_native(&exe);
        assert_stdout(&out, &format!("{}\n", n * n + 7 * n));
        let counts = counters(&out);
        assert_eq!(counts["iter_begins"], n + 1, "{counts}");
        assert_eq!(counts["iter_begins"], counts["iter_ends"], "{counts}");
        assert_eq!(counts["clone_callbacks"], 0, "{counts}");
        assert_eq!(counts["get_hits"], 0, "{counts}");
        allocations.push(counts["alloc_count"].as_u64().unwrap());
    }
    assert_eq!(allocations[0], allocations[1], "{allocations:?}");
}

#[test]
fn map_iteration_language_exits() {
    let temp = Scratch::new("exits");
    let path = temp.write(
        "exits",
        "fn main() {
    let m = {1: 2}
    for (_, _) in m { break }
    for (_, _) in m { continue }
}",
    );
    for (command, options) in [
        ("test", &[][..]),
        ("build", &[][..]),
        ("build", &["--release"][..]),
        ("build", &["--target=wasm32-wasip2"][..]),
    ] {
        let out = run(avocet()
            .arg(command)
            .args(options)
            .arg("--error-format=ai-json")
            .arg(&path));
        assert!(!out.status.success(), "{out:?}");
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let errors = report["diagnostics"].as_array().unwrap();
        assert_eq!(errors.len(), 2, "{report}");
        for (diag, word) in errors.iter().zip(["break", "continue"]) {
            assert_eq!(diag["code"], "E4002", "{diag}");
            assert!(diag["message"].as_str().unwrap().contains(word), "{diag}");
        }
    }
}

#[cfg(feature = "mlir")]
#[test]
fn map_iteration_wasm() {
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
    let temp = Scratch::new("wasm");
    for (name, source) in [
        ("values", VALUES),
        ("trap", TRAP),
        ("suspension", SUSPENSION),
    ] {
        let path = temp.write(name, source);
        let wasm = path.with_extension("wasm");
        let build = run(avocet()
            .env("AVOCET_WASM_HEAP_STATS", "1")
            .args(["build", "--target=wasm32-wasip2", "-o"])
            .arg(&wasm)
            .arg(path));
        if name == "suspension" {
            let err = String::from_utf8_lossy(&build.stdout);
            assert!(
                !build.status.success()
                    && err.contains("task.sleep_ms")
                    && err.contains("task.__timeout"),
                "{build:?}"
            );
            continue;
        }
        assert!(build.status.success(), "{build:?}");
        let out = run(Command::new("wasmtime")
            .args(["run", "-C", "cache=n"])
            .arg(wasm));
        if name == "trap" {
            assert!(
                !out.status.success() && stderr(&out).contains("E3020"),
                "{out:?}"
            );
        } else {
            assert_stdout(&out, "42\n");
            let err = stderr(&out);
            let stats: Vec<u64> = err.lines().map(|line| line.parse().unwrap()).collect();
            let [alloc, free, _, live, _, _] = stats[..] else {
                panic!("{err}")
            };
            assert!(alloc > 0, "{err}");
            assert_eq!((free, live), (alloc, 0), "{err}");
        }
    }
}
