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

#[test]
fn subprocess_stdio_exit_and_cleanup_in_jit_and_native_builds() {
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
        return;
    };
    let dir = std::env::temp_dir().join(format!("avocet-week74-process-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = fixtures().join("run.avo");
    let child = fixtures().join("child.py");
    let configure = |command: &mut Command| {
        command
            .env("AVOCET_TEST_PROCESS_PYTHON", &python)
            .env("AVOCET_TEST_PROCESS_SCRIPT", &child)
            .env("AVOCET_TEST_PROCESS_SCRATCH", &dir)
            .env(
                "AVOCET_TEST_PROCESS_UNIX",
                if cfg!(unix) { "1" } else { "0" },
            )
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1");
    };

    let mut test = avocet();
    configure(test.arg("test").arg(&source));
    let output = test.output().unwrap();
    assert!(
        assert_success(&output).contains("4 passed; 0 failed"),
        "{output:?}"
    );
    for case in ["overflow", "timeout", "cancel"] {
        let output = Command::new(&python)
            .arg(&child)
            .arg("gone")
            .arg(dir.join(format!("{case}.pid")))
            .output()
            .unwrap();
        assert_success(&output);
    }

    for flags in [&[][..], &["--release"][..]] {
        let mut command = avocet();
        configure(command.arg("run").args(flags).arg(&source));
        let mut process = command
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
    }
    fs::remove_dir_all(dir).unwrap();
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
