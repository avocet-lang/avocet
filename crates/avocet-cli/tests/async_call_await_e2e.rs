//! An async function is always awaited (`E4029`), so a cancelled task never reads a result that
//! the function did not make.
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn avocet(args: &[&str], file: &PathBuf) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(args)
        .arg(file)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap();
    (
        output.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .replace("\r\n", "\n"),
    )
}

fn case(name: &str, source: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("avocet_await_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("calls.avo");
    fs::write(&file, source).unwrap();
    (dir, file)
}

fn llvm_missing(text: &str) -> bool {
    text.contains("LLVM compiler unavailable")
        && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
}

/// A task that is cancelled before it calls `res`.
fn cancelled_caller(call: &str) -> String {
    format!(
        r#"async fn res(v: i64) -> Result<i64, str> {{
    return Ok(v)
}}

async fn body(n: i64) -> i64 {{
    return await task.scope(|s| async {{
        let h = s.spawn(|| async {{
            while not task.is_cancelled() {{
                let spin = n
            }}
            let r = match {call} {{
                Ok(v) => v
                Err(e) => -1
            }}
            println("r {{r}}")
            return n
        }})
        task.sleep_ms(20)
        s.cancel()
        return 1
    }})
}}

async fn main() {{
    println("{{await body(1)}}")
}}
"#
    )
}

#[test]
fn every_command_and_target_requires_await() {
    let (dir, file) = case("missing", &cancelled_caller("res(4)"));
    let out = dir.join("out.bin");
    let out = out.to_str().unwrap();
    for args in [
        &["check"][..],
        &["check", "--target", "wasm32-wasip2"],
        &["build", "-o", out],
        &["build", "--release", "-o", out],
        &["build", "--target", "wasm32-wasip2", "-o", out],
        &["run"],
        &["run", "--release"],
        &["test"],
    ] {
        let (ok, text) = avocet(args, &file);
        assert!(!ok, "{args:?}: {text}");
        assert_eq!(text.matches("error[").count(), 1, "{args:?}: {text}");
        assert!(text.contains("error[E4029]"), "{args:?}: {text}");
        assert!(text.contains("calls.avo:11:27"), "{args:?}: {text}");
        assert!(!dir.join("out.bin").exists(), "{args:?}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_cancelled_task_stops_at_the_awaited_call() {
    let (dir, file) = case("awaited", &cancelled_caller("await res(4)"));
    for args in [&["run"][..], &["run", "--release"]] {
        let (ok, text) = avocet(args, &file);
        if llvm_missing(&text) {
            continue;
        }
        assert!(ok, "{args:?}: {text}");
        assert!(text.lines().any(|line| line == "1"), "{args:?}: {text}");
        assert!(!text.contains("r "), "{args:?}: {text}");
    }
    fs::remove_dir_all(dir).unwrap();
}

/// The call is the whole body of the task. Cancelling it while `slow` sleeps leaves no result,
/// so awaiting the handle traps instead of reading a null `Result`.
/// Cancels a task `ms` milliseconds after it starts: awaiting it traps.
fn assert_cancelled_call_traps(name: &str, ms: i64) {
    let (dir, file) = case(
        name,
        &format!(
            r#"async fn slow(n: i64) -> Result<i64, str> {{
    task.sleep_ms(3000)
    return Ok(n)
}}

async fn main() {{
    let v: i64 = await task.scope(|s| async {{
        let h = s.spawn(|| slow(4))
        task.sleep_ms({ms})
        s.cancel()
        let r = match await h {{
            Ok(x) => x
            Err(e) => -1
        }}
        return r
    }})
    println(v)
}}
"#
        ),
    );
    for args in [&["run"][..], &["run", "--release"]] {
        let (ok, text) = avocet(args, &file);
        if llvm_missing(&text) {
            continue;
        }
        assert!(!ok, "{name} {args:?}: {text}");
        assert!(
            text.contains("avocet runtime error"),
            "{name} {args:?}: {text}"
        );
        assert!(
            !text.contains("terminated abnormally"),
            "{name} {args:?}: {text}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_task_awaits_the_call_that_is_its_body() {
    assert_cancelled_call_traps("suspended", 30);
}

#[test]
fn a_task_awaits_the_call_that_is_its_body_when_cancelled_before_it_starts() {
    assert_cancelled_call_traps("not_started", 0);
}

#[test]
fn a_test_block_awaits_calls_tasks_and_timeouts() {
    let (dir, file) = case(
        "test",
        r#"async fn f(n: i64) -> Result<[i64], str> {
    task.sleep_ms(1)
    if n < 0 { return Err("negative") }
    return Ok([n])
}

test "await" {
    assert await f(3) == Ok([3])
    assert await f(-1) == Err("negative")
    let xs = [1, 2].map(|n| (await f(n)) ?? [])
    assert xs == [[1], [2]]
    assert await task.timeout(5000, || f(5)) == Ok([5])
    let v: i64 = await task.scope(|s| async {
        let h = s.spawn(|| f(6))
        return ((await h) ?? []).len
    })
    assert v == 1
}
"#,
    );
    let (ok, text) = avocet(&["test"], &file);
    assert!(ok && text.contains("1 passed; 0 failed"), "{text}");
    fs::remove_dir_all(dir).unwrap();
}

/// A component has no tasks: `await` waits for the call and never finds a cancellation.
#[cfg(feature = "mlir")]
#[test]
fn await_runs_in_wasm() {
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required"
    );
    let (dir, file) = case(
        "wasm",
        r#"async fn f(n: i64) -> Result<[i64], str> {
    if n < 0 { return Err("negative") }
    return Ok([n, n])
}

async fn sum(n: i64) -> Result<i64, str> {
    let xs = await f(n)?
    return Ok(xs[0] + xs[1])
}

async fn main() {
    println("{(await sum(4)) ?? -1} {(await sum(-4)) ?? -1}")
}
"#,
    );
    let wasm = dir.join("calls.wasm");
    let (ok, text) = avocet(
        &[
            "build",
            "--target=wasm32-wasip2",
            "-o",
            wasm.to_str().unwrap(),
        ],
        &file,
    );
    assert!(ok, "{text}");
    if available {
        let output = Command::new("wasmtime")
            .args(["run", "-C", "cache=n"])
            .arg(&wasm)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "8 -1",
            "{output:?}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
