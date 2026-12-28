//! The value an `assert` reads stays alive, and is not reused, until the check.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::{env, fs, thread};

mod support;

const DEFINITIONS: &str = r#"
struct N { key: str, g: bool }
struct W { xs: [N] }
struct Q { n: N }
struct O { q: Q }
fn mk(g: bool) -> [N] { return [N { key: "k", g: g }] }
fn record(g: bool) -> N { return N { key: "k", g: g } }
fn bound(g: bool) { let v = mk(g)
    assert v[0].g }
fn temporary(g: bool) { assert mk(g)[0].g }
fn message(g: bool) { let v = mk(g)
    assert v[0].g, "message" }
fn nested(g: bool) { let w = W { xs: mk(g) }
    assert w.xs[0].g }
fn rec(g: bool) { let r = record(g)
    assert r.g }
fn deep(g: bool) { let o = O { q: Q { n: record(g) } }
    assert o.q.n.g }
fn map(g: bool) { let m: {str: N} = {"a": record(g)}
    assert m["a"].g }
fn reuse(g: bool) { let prev = record(g)
    let next = N { key: "n", g: not g }
    assert prev.g
    assert next.g != g }
fn branch(g: bool) { let mut v = mk(not g)
    if v.len == 1 { v = mk(g) }
    assert v[0].g }
fn loop_case(g: bool) { for i in 0..1 { let v = mk(g)
    assert v[0].g } }
async fn tick() -> i64 { return 1 }
async fn async_case(g: bool) { let v = mk(g)
    let n = await tick()
    assert v[0].g }
"#;

const CASES: [&str; 11] = [
    "bound",
    "temporary",
    "message",
    "nested",
    "rec",
    "deep",
    "map",
    "reuse",
    "branch",
    "loop_case",
    "async_case",
];

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

/// Runs `check` for every case with a true and a false condition, each in its own directory.
fn for_each_case(name: &str, check: impl Fn(&Path, &str, bool) + Sync) {
    let root = env::temp_dir().join(format!("avocet_assert_{name}_{}", std::process::id()));
    for cases in CASES.chunks(4) {
        thread::scope(|scope| {
            for case in cases {
                let (root, check) = (&root, &check);
                scope.spawn(move || {
                    for truth in [true, false] {
                        let dir = root.join(format!("{case}_{truth}"));
                        fs::create_dir_all(&dir).unwrap();
                        let wait = if *case == "async_case" { "await " } else { "" };
                        let call = format!("{wait}{case}({truth})");
                        let file = dir.join("case.avo");
                        let source = format!(
                            "{DEFINITIONS}\npub async fn main() {{ {call} }}\ntest \"case\" {{ {call} }}\n"
                        );
                        fs::write(&file, source).unwrap();
                        check(&file, case, truth);
                    }
                });
            }
        });
    }
    fs::remove_dir_all(root).unwrap();
}

/// A true condition passes; a false one fails with `failure` and not with a bounds error.
fn assert_outcome(output: &Output, case: &str, truth: bool, failure: &str) {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.success(), truth, "{case} {truth}: {text}");
    assert!(!text.contains("E3023"), "{case} {truth}: {text}");
    if !truth {
        assert!(text.to_lowercase().contains(failure), "{case}: {text}");
    }
}

fn native(name: &str, flags: &[&str]) {
    for_each_case(name, |file, case, truth| {
        let exe = file.with_extension(if cfg!(windows) { "exe" } else { "bin" });
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&exe)
            .arg(file)
            .output()
            .unwrap();
        if !build.status.success()
            && env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
            && String::from_utf8_lossy(&build.stderr).contains("LLVM compiler unavailable")
        {
            support::missing_dependency("LLVM compiler unavailable");
            return;
        }
        assert!(build.status.success(), "{case}: {build:?}");
        assert_outcome(&Command::new(&exe).output().unwrap(), case, truth, "assert");
    });
}

#[test]
fn assert_operands_in_jit() {
    for_each_case("jit", |file, case, truth| {
        let mut test = avocet();
        // Counts only when the runtime is built with `map-counters`. A trap skips releases.
        if truth {
            test.env("AVOCET_STRICT_ALLOC_AUDIT", "1");
        }
        assert_outcome(
            &test.arg("test").arg(file).output().unwrap(),
            case,
            truth,
            "assert",
        );
    });
}

#[test]
fn assert_operands_in_debug() {
    native("debug", &[]);
}

#[test]
fn assert_operands_in_llvm_release() {
    native("release", &["--release"]);
}

#[cfg(feature = "mlir")]
#[test]
fn assert_operands_in_wasm() {
    let python = env::var("AVOCET_PYTHON").unwrap_or_else(|_| "python3".into());
    if !Command::new(&python)
        .args(["-c", "import wasmtime"])
        .output()
        .is_ok_and(|out| out.status.success())
    {
        assert!(
            env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
            "set AVOCET_PYTHON to a Python with wasmtime"
        );
        support::missing_dependency("Python wasmtime unavailable");
        return;
    }
    let host = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/wasm/host_component.py");
    for_each_case("wasm", |file, case, truth| {
        let build = avocet()
            .args(["build", "--target=wasm32-wasip2", "-o"])
            .arg(file.with_extension("wasm"))
            .arg(file)
            .output()
            .unwrap();
        assert!(build.status.success(), "{case}: {build:?}");
        let run = Command::new(&python)
            .arg(&host)
            .arg("command")
            .arg(file.with_extension("component.wasm"))
            .output()
            .unwrap();
        // A component trap has no name.
        assert_outcome(&run, case, truth, "unreachable");
    });
}
