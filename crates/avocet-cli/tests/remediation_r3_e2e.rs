//! Native language regressions from the remediation milestones, exercised through `avocet check`,
//! JIT tests, and Debug and Release executables.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/ui/pass")
        .join(name)
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_r3_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Builds `source` in Debug and in Release and runs both executables.
fn run_native(source: &Path, dir: &Path) -> Vec<(&'static str, Output)> {
    let executable = dir.join(if cfg!(windows) { "main.exe" } else { "main" });
    let mut runs = Vec::new();
    for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&executable)
            .arg(source)
            .output()
            .unwrap();
        assert!(build.status.success(), "{profile} build: {}", text(&build));
        runs.push((profile, Command::new(&executable).output().unwrap()));
    }
    runs
}

#[test]
fn native_async_frames_resume_in_jit_debug_and_release() {
    let source = fixture("remediation_r4_async_poll.avo");
    let check = avocet().arg("check").arg(&source).output().unwrap();
    assert!(check.status.success(), "{}", text(&check));
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    let dir = scratch("async_poll");
    for (profile, run) in run_native(&source, &dir) {
        assert!(run.status.success(), "{profile}: {}", text(&run));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            "94",
            "{profile}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn async_functions_without_await_compile_and_finish() {
    let dir = scratch("async_without_await");
    for (profile, run) in run_native(&fixture("async_without_await.avo"), &dir) {
        assert!(run.status.success(), "{profile}: {}", text(&run));
        let stdout = String::from_utf8_lossy(&run.stdout);
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(
            lines,
            [
                "19",
                "got a-1",
                "nothing",
                "value 1",
                "no value",
                "plain",
                "value 2"
            ],
            "{profile}"
        );
    }
    let _ = fs::remove_dir_all(dir);
}

/// Deterministic cancellation state-transition E2E regression:
/// - Pre-poll cancellation: cancelling the scope before spawn guarantees the body never enters,
///   `ready` is never created, and `defer` never runs.
/// - Post-`defer` cancellation: the worker registers `defer`, creates `ready`, and parks in a
///   non-completing `while not task.is_cancelled()` loop; the parent waits on `ready` with a
///   bounded watchdog before cancelling, and verifies `defer` ran once before scope exit while
///   code after the suspension point never resumed.
#[test]
fn cancelled_task_pre_poll_and_post_defer_state_transitions() {
    let dir = scratch("async_cancel_defer");
    let template = r#"
use std.fs

fn must_ok(res: Result<(), str>) {
    match res {
        Ok(_) => {}
        Err(_) => { assert false }
    }
}

// Parks indefinitely until cancelled so it cannot complete normally before cancellation.
async fn park_until_cancelled(ready: str, log: str) -> i64 {
    defer {
        must_ok(fs.append_text(log, "cleaned,"))
    }
    must_ok(fs.write_text(ready, "1"))
    while not task.is_cancelled() {
        await task.sleep_ms(60000)
    }
    must_ok(fs.append_text(log, "resumed,"))
    return 1
}

async fn check_pre_poll_cancel(ready: str, log: str) -> Result<str, str> {
    if fs.exists(ready) {
        fs.remove_file(ready)?
    }
    await fs.write_text_async(log, "")?
    await task.scope(|s| async {
        // Cancel the scope before spawning so the child is already cancelled before first poll.
        s.cancel()
        let _ = s.spawn(|| park_until_cancelled(ready, log))
    })
    assert not fs.exists(ready)
    fs.append_text(log, "after_pre")?
    return await fs.read_text_async(log)
}

async fn check_post_defer_cancel(ready: str, log: str) -> Result<str, str> {
    if fs.exists(ready) {
        fs.remove_file(ready)?
    }
    await fs.write_text_async(log, "")?
    await task.scope(|s| async {
        let _ = s.spawn(|| park_until_cancelled(ready, log))
        // Explicit synchronization with a bounded watchdog so a regression fails fast.
        let mut waits = 0
        while not fs.exists(ready) and waits < 5000 {
            await task.sleep_ms(1)
            waits += 1
        }
        assert fs.exists(ready)
        s.cancel()
    })
    fs.append_text(log, "after_post")?
    return await fs.read_text_async(log)
}

async fn run_all() -> str {
    let pre = await check_pre_poll_cancel("@PRE_READY@", "@PRE_LOG@") ?? "pre_err"
    let post = await check_post_defer_cancel("@POST_READY@", "@POST_LOG@") ?? "post_err"
    return "{pre}|{post}"
}

test "pre-poll and post-defer cancellation" {
    assert run_all() == "after_pre|cleaned,after_post"
}

async fn main() {
    println(await run_all())
}
"#;

    let write_for = |profile: &str| -> PathBuf {
        let sub = dir.join(profile);
        fs::create_dir_all(&sub).unwrap();
        let pre_ready = sub.join("pre_ready").to_string_lossy().replace('\\', "/");
        let pre_log = sub.join("pre_log").to_string_lossy().replace('\\', "/");
        let post_ready = sub.join("post_ready").to_string_lossy().replace('\\', "/");
        let post_log = sub.join("post_log").to_string_lossy().replace('\\', "/");
        let source = sub.join("cancel_defer.avo");
        fs::write(
            &source,
            template
                .replace("@PRE_READY@", &pre_ready)
                .replace("@PRE_LOG@", &pre_log)
                .replace("@POST_READY@", &post_ready)
                .replace("@POST_LOG@", &post_log),
        )
        .unwrap();
        source
    };

    // Isolated JIT execution with strict allocation audit.
    let jit_source = write_for("jit");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&jit_source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "jit: {}", text(&jit));
    assert!(!dir.join("jit/pre_ready").exists());

    // Isolated Debug and Release AOT executions.
    for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let source = write_for(profile);
        let exe = dir
            .join(profile)
            .join(if cfg!(windows) { "main.exe" } else { "main" });
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&exe)
            .arg(&source)
            .output()
            .unwrap();
        assert!(build.status.success(), "{profile} build: {}", text(&build));
        let run = Command::new(&exe).output().unwrap();
        assert!(run.status.success(), "{profile}: {}", text(&run));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            "after_pre|cleaned,after_post",
            "{profile}"
        );
        assert!(!dir.join(profile).join("pre_ready").exists(), "{profile}");
    }
    let _ = fs::remove_dir_all(dir);
}

/// Real wall-clock `task.timeout()` API E2E verification (separate from deterministic
/// cancellation state-transition tests): checks timeout expiry (`Err`) without resuming past
/// the wait, and normal completion (`Ok`) for a fast task.
#[test]
fn task_timeout_api_real_time_expiry_and_fast_completion() {
    let dir = scratch("task_timeout_api");
    let template = r#"
use std.fs

fn must_ok(res: Result<(), str>) {
    match res {
        Ok(_) => {}
        Err(_) => { assert false }
    }
}

async fn wait_until_cancelled(log: str) -> i64 {
    while not task.is_cancelled() {
        await task.sleep_ms(60000)
    }
    must_ok(fs.append_text(log, "resumed"))
    return 1
}

async fn fast_ok() -> i64 {
    return 7
}

async fn run_timeout(log: str) -> Result<str, str> {
    fs.write_text(log, "")?
    let late: Result<i64, str> = await task.timeout(20, || wait_until_cancelled(log))
    let late_label = match late {
        Ok(v) => "finished {v}"
        Err(msg) => if msg.len > 0 { "timed out" } else { "empty err" }
    }
    let quick: Result<i64, str> = await task.timeout(5000, || fast_ok())
    let quick_label = match quick {
        Ok(v) => "ok {v}"
        Err(msg) => "err {msg}"
    }
    let body_log = await fs.read_text_async(log)?
    return Ok("{late_label}|{quick_label}|{body_log}")
}

test "task.timeout API expiry and fast completion" {
    assert (run_timeout("@LOG@") ?? "io_err") == "timed out|ok 7|"
}

async fn main() {
    println(await run_timeout("@LOG@") ?? "io_err")
}
"#;

    let write_for = |profile: &str| -> PathBuf {
        let sub = dir.join(profile);
        fs::create_dir_all(&sub).unwrap();
        let log = sub.join("timeout_log").to_string_lossy().replace('\\', "/");
        let source = sub.join("timeout_api.avo");
        fs::write(&source, template.replace("@LOG@", &log)).unwrap();
        source
    };

    let jit_source = write_for("jit");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&jit_source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "jit: {}", text(&jit));

    for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let source = write_for(profile);
        let exe = dir
            .join(profile)
            .join(if cfg!(windows) { "main.exe" } else { "main" });
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&exe)
            .arg(&source)
            .output()
            .unwrap();
        assert!(build.status.success(), "{profile} build: {}", text(&build));
        let run = Command::new(&exe).output().unwrap();
        assert!(run.status.success(), "{profile}: {}", text(&run));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            "timed out|ok 7|",
            "{profile}"
        );
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn check_reports_operations_unavailable_in_an_async_frame() {
    let dir = scratch("async_unsupported");
    let source = dir.join("unsupported.avo");
    fs::write(
        &source,
        "async fn divide(a: i64, b: i64) -> i64 {\n    return a / b\n}\n",
    )
    .unwrap();
    let check = avocet()
        .args(["check", "--error-format", "ai-json"])
        .arg(&source)
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(check.status.code(), Some(1), "{report}");
    assert_eq!(report["diagnostics"][0]["code"], "E4017", "{report}");
    assert_eq!(report["diagnostics"][0]["spans"][0]["line"], 2, "{report}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn week51_programs_print_the_same_lines_in_debug_and_release() {
    let cases: [(&str, &[&str]); 2] = [
        (
            "remediation_r3_lang.avo",
            &[
                "maybe 5 5",
                "either 41 3",
                "u8 255",
                "range -2 9",
                "nested 1 deep 5",
                "keys 13 0",
                "tuple 2 two 1 one",
            ],
        ),
        (
            "remediation_r3_generic_struct.avo",
            &["boxed 4 1 x", "small", "value 42", "checked 4"],
        ),
    ];
    let dir = scratch("native");
    for (name, expected) in cases {
        for (profile, run) in run_native(&fixture(name), &dir) {
            assert!(run.status.success(), "{name} ({profile}): {}", text(&run));
            let stdout = String::from_utf8_lossy(&run.stdout);
            let lines: Vec<&str> = stdout.lines().collect();
            assert_eq!(lines, expected, "{name} ({profile})");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn week51_inline_tests_pass_on_the_jit() {
    for name in [
        "remediation_r3_lang.avo",
        "remediation_r3_generic_struct.avo",
    ] {
        let output = avocet()
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .arg("test")
            .arg(fixture(name))
            .output()
            .unwrap();
        assert!(output.status.success(), "{name}: {}", text(&output));
        assert!(!text(&output).contains("memory audit failed"), "{name}");
    }
}

#[test]
fn generic_record_invariants_trap_on_construction_and_assignment() {
    let dir = scratch("generic_invariants");
    let source = dir.join("main.avo");
    let header = "struct Checked<T> {\n    value: T\n    count: i64\n    invariant count >= 0\n}\n";
    for body in [
        "let x = Checked<str> { value: \"x\", count: -1 }",
        "let mut x = Checked<str> { value: \"x\", count: 1 }\n    x.count = -1",
    ] {
        fs::write(
            &source,
            format!("{header}fn main() {{\n    {body}\n}}\ntest \"invalid\" {{\n    {body}\n}}\n"),
        )
        .unwrap();
        let jit = avocet()
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .arg("test")
            .arg(&source)
            .output()
            .unwrap();
        assert_eq!(jit.status.code(), Some(1), "{}", text(&jit));
        assert!(text(&jit).contains("E3014"), "{}", text(&jit));
        for (profile, run) in run_native(&source, &dir) {
            assert_eq!(run.status.code(), Some(101), "{profile}: {}", text(&run));
            assert!(text(&run).contains("E3014"), "{profile}: {}", text(&run));
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

const OVERFLOW_HELPERS: &str = "fn add(a: u8, b: u8) -> u8 {\n    a + b\n}\n\nfn narrow(n: i64) -> i8 {\n    i8(n)\n}\n\nstruct Px {\n    x: u8\n}\n\n";

#[test]
fn sized_integer_addition_overflow_traps_in_executables() {
    assert_sized_integer_traps(
        "addition",
        &["let x: u8 = 250\n    print(\"{add(x, 10)}\")"],
    );
}

#[test]
fn sized_integer_compound_assignment_overflow_traps_in_executables() {
    assert_sized_integer_traps(
        "compound_assignment",
        &["let mut c: u16 = 65000\n    c += 536\n    print(\"{c}\")"],
    );
}

#[test]
fn sized_integer_subtraction_overflow_traps_in_executables() {
    assert_sized_integer_traps(
        "subtraction",
        &["let a: u8 = 3\n    let b: u8 = 4\n    print(\"{a - b}\")"],
    );
}

#[test]
fn sized_integer_negation_overflow_traps_in_executables() {
    assert_sized_integer_traps("negation", &["let k: i8 = -128\n    print(\"{-k}\")"]);
}

#[test]
fn sized_integer_conversion_and_field_overflow_trap_in_executables() {
    assert_sized_integer_traps(
        "conversion_and_fields",
        &[
            "print(\"{narrow(200)}\")",
            "let mut p = Px { x: 250 }\n    p.x += 10\n    let v = p.x\n    print(\"{v}\")",
            "let mut t: (u8, i64) = (250, 1)\n    t.0 += 10\n    let v = t.0\n    print(\"{v}\")",
        ],
    );
}

fn assert_sized_integer_traps(group: &str, bodies: &[&str]) {
    let dir = scratch(group);
    let source = dir.join("main.avo");
    for body in bodies {
        fs::write(
            &source,
            format!("{OVERFLOW_HELPERS}fn main() {{\n    {body}\n}}\n"),
        )
        .unwrap();
        for (profile, run) in run_native(&source, &dir) {
            let stderr = String::from_utf8_lossy(&run.stderr);
            assert_eq!(run.status.code(), Some(101), "{body} ({profile}): {stderr}");
            assert!(stderr.contains("E3021"), "{body} ({profile}): {stderr}");
        }
    }

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sized_integer_overflow_reports_the_jit_diagnostic() {
    let dir = scratch("overflow_jit");
    let source = dir.join("main.avo");
    // The JIT reports the operation that overflowed.
    fs::write(
        &source,
        format!(
            "{OVERFLOW_HELPERS}test \"overflow\" {{\n    let x: u8 = 250\n    assert add(x, 10) == 4\n}}\n"
        ),
    )
    .unwrap();
    let output = avocet()
        .args(["test", "--error-format", "ai-json"])
        .arg(&source)
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(1), "{report}");
    assert_eq!(report["diagnostics"][0]["code"], "E3021", "{report}");
    fs::remove_dir_all(dir).unwrap();
}
