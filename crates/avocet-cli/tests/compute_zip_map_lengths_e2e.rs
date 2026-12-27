//! `std.par.zip_map` checks `requires a.len == b.len` at the call and raises `E3012`, as a user
//! function does. It once cut the longer list to the length of the shorter one.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// One function for each way the compiler runs a `zip_map`.
const KERNELS: &str = r#"use std.par

fn general(a: [i64], b: [i64]) -> i64 {
    return par.zip_map(a, b, |x, y| x * 10 + y).sum()
}

fn mixed(a: [i64], b: [f64]) -> i64 {
    return par.zip_map(a, b, |x, y| f64(x) + y).len
}

fn product(a: [f64], b: [f64]) -> i64 {
    return par.zip_map(a, b, |x, y| x * y).len
}

fn scaled(a: [f64], b: [f64], alpha: f64) -> i64 {
    return par.zip_map(a, b, |x, y| alpha * x + y).len
}

fn scaled_f32(a: [f32], b: [f32], alpha: f32) -> i64 {
    return par.zip_map(a, b, |x, y| alpha * x + y).len
}

fn dot(a: [f64], b: [f64]) -> f64 {
    return par.reduce(par.zip_map(a, b, |x, y| x * y), 0.0, |s, v| s + v)
}

fn user(a: [f64], b: [f64]) -> i64
    requires a.len == b.len
{
    return a.len
}

async fn suspended(a: [f64], b: [f64]) -> i64 {
    await task.sleep_ms(1)
    return par.zip_map(a, b, |x, y| x + y).len
}

// Its own contract stands for the check of `zip_map`.
async fn suspended_user(a: [f64], b: [f64]) -> i64
    requires a.len == b.len
{
    await task.sleep_ms(1)
    return par.zip_map(a, b, |x, y| x + y).len
}
"#;

const TWO: &str = "[1.0, 2.0]";
const THREE: &str = "[1.0, 2.0, 3.0]";

/// Calls whose lists differ in length, each with the callee that reports it.
fn mismatches() -> Vec<(String, &'static str)> {
    let zip = "std.par.zip_map";
    let mut calls = vec![
        ("general([1, 2], [1, 2, 3])".into(), zip),
        ("general([1, 2, 3], [1, 2])".into(), zip),
        ("mixed([1], [])".into(), zip),
        ("scaled_f32([1.0], [1.0, 2.0], 2.0)".into(), zip),
        (format!("user({TWO}, {THREE})"), "user"),
        (format!("await suspended({THREE}, {TWO})"), zip),
        (
            format!("await suspended_user({THREE}, {TWO})"),
            "suspended_user",
        ),
    ];
    for (a, b) in [(TWO, THREE), (THREE, TWO), ("[]", TWO), (TWO, "[]")] {
        calls.push((format!("product({a}, {b})"), zip));
        calls.push((format!("scaled({a}, {b}, 2.0)"), zip));
        calls.push((format!("dot({a}, {b})"), zip));
    }
    calls
}

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_zip_len_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Builds a program that runs the mismatch whose index is in `CASE`, and checks every one.
fn check_native(name: &str, flags: &[&str], envs: &[(&str, &str)]) {
    let dir = scratch(name);
    let source = dir.join("lengths.avo");
    let calls = mismatches();
    let mut main = String::from(
        "\npub async fn main() {\n    let case = std.env.var(\"CASE\") ?? \"\"\n    println(\"start\")\n",
    );
    for (index, (call, _)) in calls.iter().enumerate() {
        main.push_str(&format!(
            "    if case == \"{index}\" {{\n        println(\"{{{call}}}\")\n    }}\n"
        ));
    }
    main.push_str("}\n");
    fs::write(&source, format!("use std.env\n{KERNELS}{main}")).unwrap();
    let executable = dir.join(format!("lengths{}", std::env::consts::EXE_SUFFIX));
    let build = avocet()
        .arg("build")
        .args(flags)
        .arg("-o")
        .arg(&executable)
        .arg(&source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{name}: {build:?}");
    for (index, (call, _)) in calls.iter().enumerate() {
        let run = Command::new(&executable)
            .env("CASE", index.to_string())
            .envs(envs.iter().copied())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(), Some(101), "{name}: {call}: {run:?}");
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim_end(),
            "start",
            "{name}: {call}"
        );
        assert!(
            stderr.contains("E3012: contract precondition failed"),
            "{name}: {call}: {stderr}"
        );
        // The check comes before the attempt to use a GPU.
        assert!(!stderr.contains("avocet_hal"), "{name}: {call}: {stderr}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn different_lengths_raise_e3012_in_the_jit() {
    let dir = scratch("jit");
    for (index, (call, callee)) in mismatches().iter().enumerate() {
        let source = dir.join(format!("case{index}.avo"));
        fs::write(
            &source,
            format!("{KERNELS}\ntest \"lengths\" {{\n    println(\"{{{call}}}\")\n}}\n"),
        )
        .unwrap();
        let run = avocet()
            .args(["test", "--error-format=ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        assert!(!run.status.success(), "{call}: {run:?}");
        let stdout = String::from_utf8_lossy(&run.stdout);
        let report: serde_json::Value = serde_json::from_str(&stdout[stdout.find('{').unwrap()..])
            .unwrap_or_else(|error| panic!("{call}: {error}: {stdout}"));
        let diagnostic = &report["diagnostics"][0];
        assert_eq!(diagnostic["code"], "E3012", "{call}: {report}");
        assert_eq!(
            diagnostic["message"],
            format!("Precondition 'a.len == b.len' failed for call to '{callee}'.")
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn different_lengths_raise_e3012_in_debug() {
    check_native("debug", &[], &[]);
}

#[test]
fn different_lengths_raise_e3012_in_release() {
    check_native("release", &["--release", "--allow-cranelift-fallback"], &[]);
}

#[cfg(feature = "mlir")]
#[test]
fn different_lengths_raise_e3012_before_a_gpu_dispatch() {
    check_native("fat", &["--fat"], &[("AVOCET_HAL_TRACE", "1")]);
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/ui/pass/zip_map_lengths.avo")
}

fn stdout(output: &Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

#[test]
fn equal_lengths_run_in_every_native_profile() {
    let tested = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(fixture())
        .output()
        .unwrap();
    assert!(stdout(&tested).contains("2 passed; 0 failed"), "{tested:?}");
    for flags in [&[][..], &["--release", "--allow-cranelift-fallback"][..]] {
        let run = avocet()
            .arg("run")
            .args(flags)
            .arg(fixture())
            .output()
            .unwrap();
        assert_eq!(stdout(&run), "0 0 11 5 13 10 5\n", "{flags:?}");
    }
}

/// Only a call whose lists have the same length on every path leaves the check out.
#[test]
fn the_check_is_left_out_only_when_the_lengths_are_proven_equal() {
    let dump = avocet()
        .args(["check", "--dump-mir"])
        .arg(fixture())
        .output()
        .unwrap();
    let mir = stdout(&dump);
    let checks = |name: &str| {
        let body = mir
            .split("\nfn ")
            .find(|body| {
                body.starts_with(&format!("{name}(")) || body.starts_with(&format!("fn {name}("))
            })
            .unwrap_or_else(|| panic!("no function '{name}' in:\n{mir}"));
        body.matches("check_requires[std.par.zip_map](a.len == b.len)")
            .count()
    };
    for (name, expected) in [
        ("checked", 1),
        ("same_list", 0),
        ("required", 0),
        ("required_among_others", 0),
        ("mapped", 0),
        ("mapped_then_changed", 1),
        ("required_of_one_choice", 1),
        ("changed_after_requires", 1),
    ] {
        assert_eq!(checks(name), expected, "{name}:\n{mir}");
    }
}
