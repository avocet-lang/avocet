//! `Duration.div(k)` follows signed 64-bit integer division in every backend: any `i64`
//! expression divides, zero raises `E3020`, and the least duration divided by -1 raises `E3021`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EXPECTED: &str = "5 1500 22\n-3 -3 -7\n-4611686018427387904 9223372036854775807\n";

/// Programs that trap after they print `start`, with their diagnostic code.
const TRAPS: [(&str, &str, &str); 6] = [
    (
        "zero",
        "println(time.ms(10).div(parts(0)).as_millis())",
        "E3020",
    ),
    (
        "literal_zero",
        "println(time.ms(10).div(0).as_millis())",
        "E3020",
    ),
    ("unused_result", "time.ms(10).div(parts(0))", "E3020"),
    (
        "least_by_zero",
        "println(least().div(parts(0)).as_nanos())",
        "E3020",
    ),
    (
        "least",
        "println(least().div(parts(-1)).as_nanos())",
        "E3021",
    ),
    (
        "least_by_literal",
        "println(least().div(-1).as_nanos())",
        "E3021",
    ),
];

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/ui/pass/duration_div.avo")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_duration_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn program(body: &str) -> String {
    format!(
        r#"use std.time

fn parts(n: i64) -> i64 {{
    return n
}}

fn least() -> time.Duration {{
    return time.ns(-9223372036854775807 - 1)
}}

pub fn main() {{
    println("start")
    {body}
}}

test "trap" {{
    {body}
}}
"#
    )
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

/// Builds the fixture and each of `traps` with `flags`, runs them, and compares the results.
/// Returns early if `build` reports that the LLVM compiler is missing.
fn check(
    name: &str,
    traps: &[(&str, &str, &str)],
    flags: &[&str],
    extension: &str,
    run: impl Fn(&Path) -> Command,
) {
    let dir = scratch(name);
    let build = |source: &Path, target: &Path| {
        let output = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(target)
            .arg(source)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            stdout(&output),
            String::from_utf8_lossy(&output.stderr)
        );
        if text.contains("LLVM compiler unavailable")
            && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
        {
            return false;
        }
        assert!(output.status.success(), "{name}: {text}");
        true
    };
    let target = dir.join(format!("values{extension}"));
    if build(&fixture(), &target) {
        let output = run(&target).output().unwrap();
        assert!(output.status.success(), "{name}: {output:?}");
        assert_eq!(stdout(&output), EXPECTED, "{name}");
        for &(case, body, code) in traps {
            let source = dir.join(format!("{case}.avo"));
            fs::write(&source, program(body)).unwrap();
            let target = dir.join(format!("{case}{extension}"));
            assert!(build(&source, &target));
            let output = run(&target).output().unwrap();
            assert!(!output.status.success(), "{name}: {case}: {output:?}");
            assert_eq!(stdout(&output), "start\n", "{name}: {case}");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains(code),
                "{name}: {case}: {output:?}"
            );
            let diagnostic = avocet()
                .args(["test", "--error-format=ai-json"])
                .arg(&source)
                .output()
                .unwrap();
            let report: serde_json::Value = serde_json::from_slice(&diagnostic.stdout).unwrap();
            let col = report["diagnostics"][0]["spans"][0]["col_start"]
                .as_u64()
                .unwrap();
            let source_text = program(body);
            let line = source_text
                .lines()
                .position(|line| line.trim() == body)
                .unwrap()
                + 1;
            assert!(
                String::from_utf8_lossy(&output.stderr).contains(&format!(" at {line}:{col}")),
                "{name}: {case}: {output:?}; diagnostic {report}"
            );
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn duration_division_in_the_jit() {
    let values = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(fixture())
        .output()
        .unwrap();
    assert!(stdout(&values).contains("3 passed; 0 failed"), "{values:?}");
    let dir = scratch("jit");
    for (case, body, code) in TRAPS {
        let source = dir.join(format!("{case}.avo"));
        let text = program(body);
        fs::write(&source, &text).unwrap();
        let output = avocet()
            .args(["test", "--error-format=ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{case}: {output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let diagnostic = &report["diagnostics"][0];
        assert_eq!(diagnostic["code"], code, "{case}: {report}");
        // The diagnostic points at the call in the test.
        let line = 1
            + text
                .lines()
                .position(|line| line.starts_with("test "))
                .unwrap()
            + 1;
        assert_eq!(diagnostic["spans"][0]["line"], line, "{case}: {report}");
    }
    fs::remove_dir_all(dir).unwrap();
}

fn check_executables(name: &str, traps: &[(&str, &str, &str)], flags: &[&str]) {
    check(name, traps, flags, std::env::consts::EXE_SUFFIX, |path| {
        Command::new(path)
    });
}

#[test]
fn duration_division_in_debug() {
    check_executables("debug", &TRAPS[..2], &[]);
}

#[test]
fn duration_division_in_debug_discarded_and_least_values() {
    check_executables("debug_least", &TRAPS[2..4], &[]);
}

#[test]
fn duration_division_in_debug_overflow() {
    check_executables("debug_overflow", &TRAPS[4..], &[]);
}

/// Without `--allow-cranelift-fallback`, the build fails unless LLVM compiles every function.
#[test]
fn duration_division_in_llvm_release() {
    check_executables("release", &TRAPS[..2], &["--release"]);
}

#[test]
fn duration_division_in_llvm_release_discarded_and_least_values() {
    check_executables("release_least", &TRAPS[2..4], &["--release"]);
}

#[test]
fn duration_division_in_llvm_release_overflow() {
    check_executables("release_overflow", &TRAPS[4..], &["--release"]);
}

#[cfg(feature = "mlir")]
#[test]
fn duration_division_in_wasm() {
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required"
    );
    if available {
        check(
            "wasm",
            &TRAPS,
            &["--target=wasm32-wasip2"],
            ".wasm",
            |path| {
                let mut command = Command::new("wasmtime");
                command.args(["run", "-C", "cache=n"]).arg(path);
                command
            },
        );
    }
}
