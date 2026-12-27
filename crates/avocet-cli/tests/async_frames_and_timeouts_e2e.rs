//! Native async frames, cancellation and `task.timeout` in the JIT, Debug and Release.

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
                "19", "got a-1", "nothing", "value 1", "no value", "plain", "value 2"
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
    assert await run_all() == "after_pre|cleaned,after_post"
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
    assert (await run_timeout("@LOG@") ?? "io_err") == "timed out|ok 7|"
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
        "async fn wait(a: i64) -> i64 {\n    defer task.sleep_ms(1)\n    return a\n}\n",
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
