//! RFC-0022 dynamic shift and clamp traps across JIT, Cranelift Debug AOT, and LLVM Release.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn scratch() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "avocet_numeric_w5_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&path).unwrap();
    path
}

fn text(out: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn build(source: &Path, binary: &Path, release: bool) -> Output {
    let mut command = avocet();
    command.args(["build"]);
    if release {
        command.arg("--release");
    }
    let output = command.arg("-o").arg(binary).arg(source).output().unwrap();
    assert!(output.status.success(), "{}", text(&output));
    if release {
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("LLVM -O3:"),
            "release must execute the real LLVM backend: {}",
            text(&output)
        );
        let summary = String::from_utf8_lossy(&output.stdout);
        let counts = summary
            .split("llvm-fns=")
            .nth(1)
            .and_then(|rest| rest.split([']', '\n']).next())
            .expect("LLVM function selection summary");
        let (compiled, total) = counts.split_once('/').unwrap();
        assert_eq!(compiled, total, "{}", text(&output));
    }
    output
}

fn write(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
}

#[test]
fn numeric_w5_normal_paths_match_across_backends() {
    let dir = scratch();
    let valid = dir.join("valid.avo");
    write(
        &valid,
        "pub fn main() {\n    println(u8(1) << 7)\n    println(u8(200) << 1)\n    println(i8(100) << 1)\n    println(i8(-128) >> 7)\n    let mut wrapped: u8 = 200\n    wrapped <<= 1\n    println(wrapped)\n    println(5.0.clamp(1.0, 3.0))\n    let nan32: f32 = f32(0.0) / f32(0.0)\n    let nan64: f64 = 0.0 / 0.0\n    assert nan32.min(f32(1.0)) != nan32.min(f32(1.0))\n    assert nan32.max(f32(1.0)) != nan32.max(f32(1.0))\n    assert f32(1.0).min(nan32) != f32(1.0).min(nan32)\n    assert f32(1.0).max(nan32) != f32(1.0).max(nan32)\n    assert nan64.min(1.0) != nan64.min(1.0)\n    assert nan64.max(1.0) != nan64.max(1.0)\n    assert 1.0.min(nan64) != 1.0.min(nan64)\n    assert 1.0.max(nan64) != 1.0.max(nan64)\n    assert (f32(1.0) / f32(-0.0).abs()) > f32(0.0)\n    assert (1.0 / (-0.0).abs()) > 0.0\n    assert (f32(1.0) / f32(-0.0).min(f32(0.0))) < f32(0.0)\n    assert (f32(1.0) / f32(0.0).min(f32(-0.0))) < f32(0.0)\n    assert (1.0 / (-0.0).min(0.0)) < 0.0\n    assert (1.0 / 0.0.min(-0.0)) < 0.0\n    assert (f32(1.0) / f32(-0.0).max(f32(0.0))) > f32(0.0)\n    assert (f32(1.0) / f32(0.0).max(f32(-0.0))) > f32(0.0)\n    assert (1.0 / (-0.0).max(0.0)) > 0.0\n    assert (1.0 / 0.0.max(-0.0)) > 0.0\n    assert f32(1.5).min(f32(2.0)) == f32(1.5)\n    assert 1.5.max(2.0) == 2.0\n    let inf32: f32 = f32(1.0) / f32(0.0)\n    let inf64: f64 = 1.0 / 0.0\n    assert inf32.min(f32(1.0)) == f32(1.0)\n    assert inf32.max(f32(1.0)) == inf32\n    assert inf64.min(1.0) == 1.0\n    assert inf64.max(1.0) == inf64\n    let mut sub32: f32 = f32(1.0)\n    let mut i32: i64 = 0\n    while i32 < 149 {\n        sub32 /= f32(2.0)\n        i32 += 1\n    }\n    let mut sub64: f64 = 1.0\n    let mut i64: i64 = 0\n    while i64 < 1074 {\n        sub64 /= 2.0\n        i64 += 1\n    }\n    assert sub32 > f32(0.0)\n    assert sub32.abs() == sub32\n    assert sub32.max(f32(0.0)) == sub32\n    assert sub64 > 0.0\n    assert sub64.abs() == sub64\n    assert sub64.max(0.0) == sub64\n}\n",
    );

    let jit = avocet()
        .args(["test"])
        .arg(repo_numeric_fixture())
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));

    let debug = dir.join("debug");
    build(&valid, &debug, false);
    let debug_run = Command::new(&debug).output().unwrap();
    assert!(debug_run.status.success(), "{}", text(&debug_run));
    assert_eq!(
        String::from_utf8_lossy(&debug_run.stdout),
        "128\n144\n-56\n-1\n144\n3\n"
    );

    let release = dir.join("release");
    if avocet_codegen_mlir::find_llvm_o3_compiler().is_some() {
        build(&valid, &release, true);
        let release_run = Command::new(&release).output().unwrap();
        assert!(release_run.status.success(), "{}", text(&release_run));
        assert_eq!(
            String::from_utf8_lossy(&release_run.stdout),
            "128\n144\n-56\n-1\n144\n3\n"
        );
    } else {
        assert!(std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none());
    }
    let _ = fs::remove_dir_all(dir);
}

fn assert_numeric_w5_trap(
    name: &str,
    test_source: &str,
    main_source: &str,
    code: &str,
    jit_details: &str,
    runtime_details: &str,
) {
    let dir = scratch();
    let test_path = dir.join(format!("{name}_test.avo"));
    write(&test_path, test_source);
    let jit = avocet()
        .args(["test", "--error-format=ai-json"])
        .arg(&test_path)
        .output()
        .unwrap();
    assert!(!jit.status.success(), "{}", text(&jit));
    let report: serde_json::Value = serde_json::from_slice(&jit.stdout).unwrap();
    assert_eq!(report["diagnostics"][0]["code"], code, "{}", text(&jit));
    assert!(
        report["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains(jit_details)
    );
    let primary = &report["diagnostics"][0]["spans"][0];
    let snippet = primary["snippet"].as_str().unwrap_or_default();
    if code == "E3024" {
        let width = primary["col_end"].as_u64().unwrap() - primary["col_start"].as_u64().unwrap();
        assert_eq!(
            width,
            if name == "shift_assign" { 3 } else { 2 },
            "{}",
            text(&jit)
        );
        assert!(snippet.contains(if name == "shift_assign" { "<<=" } else { "<<" }));
    } else {
        assert!(snippet.contains(".clamp"), "{}", text(&jit));
    }

    let main_path = dir.join(format!("{name}_main.avo"));
    write(&main_path, main_source);
    let debug = dir.join(format!("{name}_debug"));
    build(&main_path, &debug, false);
    let debug_run = Command::new(&debug).output().unwrap();
    assert_eq!(debug_run.status.code(), Some(101), "{}", text(&debug_run));
    assert!(
        String::from_utf8_lossy(&debug_run.stderr).contains(code),
        "{}",
        text(&debug_run)
    );
    assert!(
        String::from_utf8_lossy(&debug_run.stderr).contains(runtime_details),
        "{}",
        text(&debug_run)
    );

    if avocet_codegen_mlir::find_llvm_o3_compiler().is_some() {
        let release = dir.join(format!("{name}_release"));
        build(&main_path, &release, true);
        let release_run = Command::new(&release).output().unwrap();
        assert_eq!(
            release_run.status.code(),
            Some(101),
            "{}",
            text(&release_run)
        );
        assert!(
            String::from_utf8_lossy(&release_run.stderr).contains(code),
            "{}",
            text(&release_run)
        );
        assert!(
            String::from_utf8_lossy(&release_run.stderr).contains(runtime_details),
            "{}",
            text(&release_run)
        );
    } else {
        assert!(std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none());
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn numeric_w5_shift_trap_matches_across_backends() {
    assert_numeric_w5_trap(
        "shift",
        "test \"bad shift\" {\n    let count: i64 = 64\n    assert (i8(1) << count) == 0\n}\n",
        "pub fn main() {\n    let count: i64 = 64\n    println(i8(1) << count)\n}\n",
        "E3024",
        "64 (i64) for i8",
        "64 (i64) for i8 (8-bit operand)",
    );
}

#[test]
fn numeric_w5_shift_unsigned_max_trap_matches_across_backends() {
    assert_numeric_w5_trap(
        "shift_unsigned_max",
        "test \"bad unsigned shift\" {\n    let count: u64 = 18446744073709551615\n    assert (u8(1) << count) == 0\n}\n",
        "pub fn main() {\n    let count: u64 = 18446744073709551615\n    println(u8(1) << count)\n}\n",
        "E3024",
        "18446744073709551615 (u64) for u8",
        "18446744073709551615 (u64) for u8 (8-bit operand)",
    );
}

#[test]
fn numeric_w5_shift_assign_trap_matches_across_backends() {
    assert_numeric_w5_trap(
        "shift_assign",
        "test \"bad shift assignment\" {\n    let mut value: u8 = 1\n    let count: i64 = 8\n    value <<= count\n}\n",
        "pub fn main() {\n    let mut value: u8 = 1\n    let count: i64 = 8\n    value <<= count\n}\n",
        "E3024",
        "8 (i64) for u8",
        "8 (i64) for u8 (8-bit operand)",
    );
}

#[test]
fn numeric_w5_clamp_reversed_trap_matches_across_backends() {
    assert_numeric_w5_trap(
        "clamp_reversed",
        "test \"bad clamp\" {\n    assert 1.0.clamp(3.0, 2.0) == 2.0\n}\n",
        "pub fn main() {\n    println(1.0.clamp(3.0, 2.0))\n}\n",
        "E3025",
        "lo=3 (f64), hi=2 (f64)",
        "lo=3, hi=2 (f64)",
    );
}

#[test]
fn numeric_w5_clamp_nan_trap_matches_across_backends() {
    assert_numeric_w5_trap(
        "clamp_nan",
        "test \"NaN clamp\" {\n    let nan: f64 = 0.0 / 0.0\n    assert 1.0.clamp(nan, 2.0) == 1.0\n}\n",
        "pub fn main() {\n    let nan: f64 = 0.0 / 0.0\n    println(1.0.clamp(nan, 2.0))\n}\n",
        "E3025",
        "lo=NaN (f64), hi=2 (f64)",
        "lo=NaN, hi=2 (f64)",
    );
}

fn repo_numeric_fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/ui/pass/numeric_w5.avo")
}
