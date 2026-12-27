use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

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

fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "avocet_field_index_list_write_{}_{}",
        name,
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn standalone_field_index_repro_checks_builds_and_runs() {
    let dir = scratch("repro");
    let source = dir.join("field-index-repro.avo");
    fs::write(
        &source,
        r#"struct Snapshot {
    text: str
    position: i64
}

struct State {
    current: Snapshot
    history: [Snapshot]
    revision: i64
}

fn record(state: mut State, next: Snapshot) {
    state.history[state.revision] = state.current
    state.history[state.revision] = next
}

pub fn main() {
    let initial = Snapshot { text: "before", position: 0 }
    let next = Snapshot { text: "after", position: 1 }
    let mut state = State { current: initial, history: [initial], revision: 0 }
    record(state, next)
    println(state.history[0].text)
}
"#,
    )
    .unwrap();

    let check = avocet().arg("check").arg(&source).output().unwrap();
    assert!(check.status.success(), "{}", text(&check));

    let exe = dir.join(format!("field-index-repro{}", std::env::consts::EXE_SUFFIX));
    let build = avocet()
        .args(["build", "-o"])
        .arg(&exe)
        .arg(&source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", text(&build));

    let run = Command::new(&exe).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(normalized_stdout(&run), "after\n");

    let release_exe = dir.join(format!(
        "field-index-repro-release{}",
        std::env::consts::EXE_SUFFIX
    ));
    let release_build = avocet()
        .args(["build", "--release", "--verbose", "-o"])
        .arg(&release_exe)
        .arg(&source)
        .output()
        .unwrap();
    assert!(release_build.status.success(), "{}", text(&release_build));
    let release_summary = normalized_stdout(&release_build);
    let release_run = Command::new(&release_exe).output().unwrap();
    assert!(release_run.status.success(), "{}", text(&release_run));
    assert_eq!(normalized_stdout(&release_run), "after\n");
    let llvm_used = release_summary.contains("LLVM -O3:");
    if std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_some() {
        assert!(llvm_used, "{}", text(&release_build));
    }
    if llvm_used {
        assert!(
            release_summary.contains("llvm-fns=2/2"),
            "{release_summary}"
        );
    }

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn field_indexed_list_write_preserves_order_ownership_and_backend_parity() {
    let source = repo().join("tests/ui/pass/field_index_list_write.avo");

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

    let record = dump
        .split("fn record(")
        .nth(1)
        .and_then(|body| body.split("\n}\n").next())
        .unwrap();
    let idx0 = record.find("_t0 = state.revision").unwrap();
    let dup_cur = record.find("dup(state.current)").unwrap();
    let assign0 = record.find("state.history[_t0] = state.current").unwrap();
    let idx1 = record.find("_t1 = state.revision").unwrap();
    let dup_next = record.find("dup(next)").unwrap();
    let assign1 = record.find("state.history[_t1] = next").unwrap();
    assert!(
        idx0 < dup_cur
            && dup_cur < assign0
            && assign0 < idx1
            && idx1 < dup_next
            && dup_next < assign1,
        "{record}"
    );
    assert_eq!(record.matches("state.revision").count(), 2, "{record}");

    let mut_rhs = dump
        .split("fn record_with_mutating_rhs(")
        .nth(1)
        .and_then(|body| body.split("\n}\n").next())
        .unwrap();
    let cursor_idx = mut_rhs.find("_t0 = cursor.index").unwrap();
    let rhs_call = mut_rhs.find("bump_cursor_and_make(").unwrap();
    let assign_mut = mut_rhs.find("state.history[_t0] =").unwrap();
    assert!(cursor_idx < rhs_call && rhs_call < assign_mut, "{mut_rhs}");
    assert_eq!(mut_rhs.matches("cursor.index").count(), 1, "{mut_rhs}");

    let map_mut_rhs = dump
        .split("fn record_map_with_mutating_rhs(")
        .nth(1)
        .and_then(|body| body.split("\n}\n").next())
        .unwrap();
    let map_dup = map_mut_rhs.find("dup(cursor.key)").unwrap();
    let map_key = map_mut_rhs.find("_t0 = cursor.key").unwrap();
    let map_rhs_call = map_mut_rhs.find("bump_cursor_and_make(").unwrap();
    let map_assign = map_mut_rhs.find("state.table[_t0] =").unwrap();
    let map_drop = map_mut_rhs.find("drop(_t0)").unwrap();
    assert!(
        map_dup < map_key
            && map_key < map_rhs_call
            && map_rhs_call < map_assign
            && map_assign < map_drop,
        "{map_mut_rhs}"
    );
    assert!(
        !map_mut_rhs[map_rhs_call..].contains("cursor.key"),
        "{map_mut_rhs}"
    );

    let dir = scratch("parity");
    let debug_exe = dir.join(format!("debug{}", std::env::consts::EXE_SUFFIX));
    let debug_build = avocet()
        .args(["build", "-o"])
        .arg(&debug_exe)
        .arg(&source)
        .output()
        .unwrap();
    assert!(debug_build.status.success(), "{}", text(&debug_build));
    let debug = Command::new(&debug_exe).output().unwrap();
    assert!(debug.status.success(), "{}", text(&debug));
    assert_eq!(
        normalized_stdout(&debug),
        "at-zero:ordered:in-map:7:15:77:appended:99\n"
    );

    let release_exe = dir.join(format!("release{}", std::env::consts::EXE_SUFFIX));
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
            release_summary.contains("llvm-fns=20/20"),
            "{release_summary}"
        );
    }

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn field_indexed_list_write_keeps_runtime_bounds_traps() {
    let dir = scratch("bounds");
    let source = dir.join("bounds.avo");
    fs::write(
        &source,
        r#"
struct Snapshot {
    text: str
    position: i64
}

struct State {
    current: Snapshot
    history: [Snapshot]
    revision: i64
}

fn record(state: mut State, next: Snapshot) {
    state.history[state.revision] = next
}

fn dynamic_revision(value: i64) -> i64 {
    return value
}

test "empty history write" {
    let initial = Snapshot { text: "before", position: 0 }
    let next = Snapshot { text: "after", position: 1 }
    let mut state = State {
        current: initial,
        history: [],
        revision: dynamic_revision(0),
    }
    record(state, next)
}

test "past end write" {
    let initial = Snapshot { text: "before", position: 0 }
    let next = Snapshot { text: "after", position: 1 }
    let mut state = State {
        current: initial,
        history: [initial],
        revision: dynamic_revision(1),
    }
    record(state, next)
}

test "negative revision write" {
    let initial = Snapshot { text: "before", position: 0 }
    let next = Snapshot { text: "after", position: 1 }
    let mut state = State {
        current: initial,
        history: [initial],
        revision: dynamic_revision(-1),
    }
    record(state, next)
}

test "map of lists out of bounds write" {
    let mut buckets: {str: [i64]} = {"k": [1]}
    buckets["k"][dynamic_revision(2)] = 99
}

pub fn main() {
    let initial = Snapshot { text: "before", position: 0 }
    let next = Snapshot { text: "after", position: 1 }
    let mut state = State {
        current: initial,
        history: [initial],
        revision: dynamic_revision(1),
    }
    record(state, next)
}
"#,
    )
    .unwrap();

    for filter in [
        "empty history write",
        "past end write",
        "negative revision write",
        "map of lists out of bounds write",
    ] {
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

    // Verify Debug and Release executables also trap on out-of-bounds field-indexed writes.
    let debug_exe = dir.join(format!("bounds_debug{}", std::env::consts::EXE_SUFFIX));
    let debug_build = avocet()
        .args(["build", "-o"])
        .arg(&debug_exe)
        .arg(&source)
        .output()
        .unwrap();
    assert!(debug_build.status.success(), "{}", text(&debug_build));
    let debug_run = Command::new(&debug_exe).output().unwrap();
    assert!(!debug_run.status.success(), "{}", text(&debug_run));
    assert!(
        String::from_utf8_lossy(&debug_run.stderr).contains("E3023"),
        "{}",
        text(&debug_run)
    );

    let release_exe = dir.join(format!("bounds_release{}", std::env::consts::EXE_SUFFIX));
    let release_build = avocet()
        .args(["build", "--release", "-o"])
        .arg(&release_exe)
        .arg(&source)
        .output()
        .unwrap();
    assert!(release_build.status.success(), "{}", text(&release_build));
    let release_run = Command::new(&release_exe).output().unwrap();
    assert!(!release_run.status.success(), "{}", text(&release_run));
    assert!(
        String::from_utf8_lossy(&release_run.stderr).contains("E3023"),
        "{}",
        text(&release_run)
    );

    fs::remove_dir_all(dir).unwrap();
}
