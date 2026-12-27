//! `x = x` and `x = part of x` keep the value and release each reference once.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::{env, fs};

const EXPECTED: &str = "120\n120\n202\n41\n80040\n42\n81\n21\n40061\n";

const ASYNC: &str = r#"
async fn next(n: i64) -> i64 { return n + 1 }

async fn kept(n: i64) -> i64 {
    let mut s = "x{n}".repeat(20)
    s = s
    let more = await next(n)
    s = s
    return s.len + more
}

test "self assignment across await" {
    assert await kept(1) == 42
}
"#;

struct Scratch(PathBuf);

impl Scratch {
    fn new(case: &str) -> Self {
        let path = env::temp_dir().join(format!("avocet_self_{case}_{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn avocet() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
    command.env("AVOCET_STRICT_ALLOC_AUDIT", "1");
    command
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/llvm_values/self_assignment.avo")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn assert_prints_expected(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{command:?}: {output:?}");
    assert_eq!(stdout(&output), EXPECTED, "{command:?}");
    output
}

/// The JIT audit fails on a leak, a double free or a wrong layout.
fn assert_audit(source: &Path) {
    let output = avocet().arg("test").arg(source).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(stdout(&output).contains("1 passed; 0 failed"), "{output:?}");
}

#[test]
fn every_form_passes_the_strict_allocation_audit() {
    let dir = Scratch::new("audit");
    assert_audit(&fixture());
    let source = dir.0.join("across_await.avo");
    fs::write(&source, ASYNC).unwrap();
    assert_audit(&source);
}

#[test]
fn native_executables_keep_the_values() {
    let dir = Scratch::new("native");
    for (name, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let exe = dir.0.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&exe)
            .arg(fixture())
            .output()
            .unwrap();
        if !flags.is_empty()
            && !build.status.success()
            && env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
            && String::from_utf8_lossy(&build.stderr).contains("LLVM compiler unavailable")
        {
            continue;
        }
        assert!(build.status.success(), "{name}: {build:?}");
        assert_prints_expected(&mut Command::new(&exe));
    }
}

#[cfg(feature = "mlir")]
#[test]
fn wasm_frees_every_allocation() {
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        available || env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required"
    );
    if !available {
        return;
    }
    let dir = Scratch::new("wasm");
    let wasm = dir.0.join("run.wasm");
    let build = avocet()
        .env("AVOCET_WASM_HEAP_STATS", "1")
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&wasm)
        .arg(fixture())
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let run = assert_prints_expected(
        Command::new("wasmtime")
            .args(["run", "-C", "cache=n"])
            .arg(&wasm),
    );
    let err = String::from_utf8_lossy(&run.stderr);
    let stats: Vec<i64> = err.lines().map(|line| line.parse().unwrap()).collect();
    let [allocations, frees, _, live, _, _] = stats[..] else {
        panic!("unexpected heap statistics {err}");
    };
    assert!(allocations > 0, "{err}");
    assert_eq!((allocations - frees, live), (0, 0), "{err}");
}
