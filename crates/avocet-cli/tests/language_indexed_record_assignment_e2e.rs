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

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn text(output: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn normalized_stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

/// A new directory for each call; `cargo test` runs the tests as threads of one process.
fn scratch() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "avocet_restore_revision_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn indexed_record_assignment_preserves_values_and_backend_parity() {
    let source = repo().join("tests/ui/pass/restore_revision_indexed_field.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    assert!(normalized_stdout(&jit).contains("3 passed; 0 failed"));

    let dump = avocet()
        .args(["check", "--dump-mir"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(dump.status.success(), "{}", text(&dump));
    let dump = String::from_utf8_lossy(&dump.stdout);
    let restore = dump
        .split("fn restore(")
        .nth(1)
        .and_then(|body| body.split("\n}\n").next())
        .unwrap();
    let receiver = restore.find("_t0 = document.history").unwrap();
    let index = restore.find("_t1 = document.selected").unwrap();
    let element_dup = restore.find("dup(_t0[_t1])").unwrap();
    let rhs_load = restore.find("_t2 = _t0[_t1]").unwrap();
    let make_unique = restore.find("make_unique(document)").unwrap();
    let assignment = restore.find("document.current = _t2").unwrap();
    assert!(receiver < index && index < element_dup, "{restore}");
    assert!(
        element_dup < rhs_load && rhs_load < make_unique && make_unique < assignment,
        "{restore}"
    );
    assert_eq!(restore.matches("make_unique(").count(), 1, "{restore}");
    assert_eq!(restore.matches("document.selected").count(), 1, "{restore}");

    let output_dir = scratch();
    let debug_exe = output_dir.join(format!("debug{}", std::env::consts::EXE_SUFFIX));
    let debug_build = avocet()
        .arg("build")
        .arg("-o")
        .arg(&debug_exe)
        .arg(&source)
        .output()
        .unwrap();
    assert!(debug_build.status.success(), "{}", text(&debug_build));
    let debug = Command::new(&debug_exe).output().unwrap();
    assert!(debug.status.success(), "{}", text(&debug));
    assert_eq!(normalized_stdout(&debug), "9:native:safe\n");

    let release_exe = output_dir.join(format!("release{}", std::env::consts::EXE_SUFFIX));
    let release_build = avocet()
        .args(["build", "--release", "--verbose", "-o"])
        .arg(&release_exe)
        .arg(&source)
        .output()
        .unwrap();
    assert!(release_build.status.success(), "{}", text(&release_build));
    let release_summary = normalized_stdout(&release_build);
    let release = Command::new(&release_exe).output().unwrap();
    assert!(release.status.success(), "{}", text(&release));
    assert_eq!(normalized_stdout(&release), normalized_stdout(&debug));
    let llvm_used = release_summary.contains("LLVM -O3:");
    if std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_some() {
        assert!(llvm_used, "{}", text(&release_build));
    }
    if llvm_used {
        assert!(
            release_summary.contains("llvm-fns=5/5"),
            "{release_summary}"
        );
    }
    fs::remove_dir_all(output_dir).unwrap();
}

#[test]
fn indexed_record_assignment_keeps_runtime_bounds_traps() {
    let dir = scratch();
    let source = dir.join("bounds.avo");
    fs::write(
        &source,
        r#"
struct Revision { number: i64 }
struct Document { current: Revision, history: [Revision] }

fn restore(document: mut Document, selected: i64) {
    document.current = document.history[selected]
}

fn dynamic_index(selected: i64) -> i64 {
    return selected
}

test "empty history" {
    let mut document = Document {
        current: Revision { number: 9 },
        history: [],
    }
    restore(document, dynamic_index(0))
}

test "index past history" {
    let mut document = Document {
        current: Revision { number: 9 },
        history: [Revision { number: 1 }],
    }
    restore(document, dynamic_index(1))
}

test "negative index" {
    let mut document = Document {
        current: Revision { number: 9 },
        history: [Revision { number: 1 }],
    }
    restore(document, dynamic_index(-1))
}
"#,
    )
    .unwrap();

    for filter in ["empty history", "index past history", "negative index"] {
        let output = avocet()
            .args(["test", "--filter", filter, "--error-format", "ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{}", text(&output));
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|diagnostic| diagnostic["code"] == "E3023"),
            "{}",
            text(&output)
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
