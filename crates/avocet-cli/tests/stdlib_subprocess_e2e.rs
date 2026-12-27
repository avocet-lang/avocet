use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

mod support;

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/process")
}

fn assert_success(output: &Output) -> &str {
    assert!(output.status.success(), "{output:?}");
    std::str::from_utf8(&output.stdout).unwrap()
}

/// What the subprocess fixture needs: a Python interpreter and a scratch directory.
struct Fixture {
    python: std::ffi::OsString,
    dir: PathBuf,
}

impl Fixture {
    fn new(case: &str) -> Option<Self> {
        let Some(python) = std::env::var_os("AVOCET_PYTHON")
            .into_iter()
            .chain(["python3".into(), "python".into()])
            .find(|exe| {
                Command::new(exe)
                    .args(["-c", "import sys"])
                    .output()
                    .is_ok_and(|x| x.status.success())
            })
        else {
            support::missing_dependency("Python is required to drive the subprocess fixture");
            return None;
        };
        let dir = std::env::temp_dir().join(format!("avocet-week74-{case}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Some(Self { python, dir })
    }

    /// `avocet` with `args` on the fixture.
    fn avocet(&self, args: &[&str]) -> Command {
        let mut command = avocet();
        command
            .args(args)
            .arg(fixtures().join("run.avo"))
            .env("AVOCET_TEST_PROCESS_PYTHON", &self.python)
            .env("AVOCET_TEST_PROCESS_SCRIPT", fixtures().join("child.py"))
            .env("AVOCET_TEST_PROCESS_SCRATCH", &self.dir)
            .env(
                "AVOCET_TEST_PROCESS_UNIX",
                if cfg!(unix) { "1" } else { "0" },
            )
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1");
        command
    }
}

#[test]
fn subprocess_stdio_exit_and_cleanup_in_jit_and_native_builds() {
    let Some(fixture) = Fixture::new("jit") else {
        return;
    };
    let output = fixture.avocet(&["test"]).output().unwrap();
    assert!(
        assert_success(&output).contains("4 passed; 0 failed"),
        "{output:?}"
    );
    for case in ["overflow", "timeout", "cancel"] {
        let output = Command::new(&fixture.python)
            .arg(fixtures().join("child.py"))
            .arg("gone")
            .arg(fixture.dir.join(format!("{case}.pid")))
            .output()
            .unwrap();
        assert_success(&output);
    }
    fs::remove_dir_all(fixture.dir).unwrap();
}

#[test]
fn subprocess_stdio_exit_and_cleanup_in_jit_and_native_builds_run_in_debug() {
    assert_pipeline_passes("debug", &["run"]);
}

#[test]
fn subprocess_stdio_exit_and_cleanup_in_jit_and_native_builds_run_in_release() {
    assert_pipeline_passes("release", &["run", "--release"]);
}

fn assert_pipeline_passes(case: &str, args: &[&str]) {
    let Some(fixture) = Fixture::new(case) else {
        return;
    };
    let mut process = fixture
        .avocet(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    process
        .stdin
        .take()
        .unwrap()
        .write_all(b"piped line\n")
        .unwrap();
    let output = process.wait_with_output().unwrap();
    assert_eq!(assert_success(&output).trim(), "pipeline passed");
    fs::remove_dir_all(fixture.dir).unwrap();
}

#[cfg(feature = "mlir")]
#[test]
fn wasip2_reports_subprocess_execution_as_unavailable() {
    let dir = std::env::temp_dir().join(format!("avocet-week74-wasi-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("subprocess.avo");
    fs::write(
        &source,
        "pub async fn invoke() {\n    let _ = await std.process.run(\"program\", [], none, 1000, 1024)\n}\n",
    ).unwrap();
    let output = avocet()
        .args(["build", "--target", "wasm32-wasip2"])
        .arg(source)
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("std.process.run") && stderr.contains("not available on wasm32-wasip2"),
        "{stderr}"
    );
}
