use std::fs;
use std::process::Command;

#[test]
fn scoped_cancellation_runs_defer_lifo_across_jit_and_aot() {
    let cli = env!("CARGO_BIN_EXE_avocet");
    let dir = std::env::temp_dir().join(format!("avocet_r4_cancel_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let ready = dir.join("ready").to_string_lossy().replace('\\', "/");
    let log = dir.join("log").to_string_lossy().replace('\\', "/");
    let program = r#"
use std.fs

async fn cancel_worker(ready: str, log: str) -> Result<str, str> {
    let _removed = fs.remove_file(ready)
    await fs.write_text_async(log, "")?
    await task.scope(|scope| async {
        let child = scope.spawn(|| async {
            defer fs.append_text(log, "outer")
            defer fs.append_text(log, "inner,")
            let _ready = fs.write_text(ready, "ready")
            let values = ["owned"]
            for (index, item) in values.enumerate() {
                defer fs.append_text(log, "item,")
                assert index == 0 and item == "owned"
                task.sleep_ms(10000)
                let _wrong = fs.append_text(log, "ran")
            }
        })
        let mut ticks = 0
        while not fs.exists(ready) and ticks < 2000 {
            task.sleep_ms(1)
            ticks += 1
        }
        assert fs.exists(ready)
        scope.cancel()
    })
    return await fs.read_text_async(log)
}

pub async fn main() {
    println(await cancel_worker("@READY@", "@LOG@") ?? "error")
}

test "cancellation only resumes the registered LIFO cleanups" {
    assert (await cancel_worker("@READY@", "@LOG@") ?? "error") == "item,inner,outer"
}
"#;
    let source = dir.join("main.avo");
    fs::write(
        &source,
        program.replace("@READY@", &ready).replace("@LOG@", &log),
    )
    .unwrap();
    let jit = Command::new(cli)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{jit:?}");
    let output = dir.join(format!("main{}", std::env::consts::EXE_SUFFIX));
    for profile in [&[][..], &["--release"][..]] {
        let built = Command::new(cli)
            .arg("build")
            .args(profile)
            .arg(&source)
            .arg("-o")
            .arg(&output)
            .output()
            .unwrap();
        assert!(built.status.success(), "{built:?}");
        let run = Command::new(&output).output().unwrap();
        assert!(run.status.success(), "{run:?}");
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            "item,inner,outer"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn worker_results_and_traps_cross_the_join_boundary() {
    let dir = std::env::temp_dir().join(format!("avocet_r4_result_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.avo");
    fs::write(
        &source,
        r#"
async fn result_from_worker(pass: bool) -> Result<str, str> {
    return await task.scope(|s| async {
        let task = s.spawn(|| async {
            if pass {
                return Ok("payload {pass}")
            }
            return Err("worker {pass}")
        })
        return await task
    })
}

async fn trap_from_worker() -> i64 {
    return await task.scope(|s| async {
        let task = s.spawn(|| async {
            assert false
            return 0
        })
        return await task
    })
}

test "result" {
    assert await result_from_worker(true) == Ok("payload true")
    assert await result_from_worker(false) == Err("worker false")
}

test "worker trap" {
    let value = await trap_from_worker()
    assert value == 0
}
"#,
    )
    .unwrap();
    let run = |filter| {
        Command::new(env!("CARGO_BIN_EXE_avocet"))
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .args(["test", "--filter", filter, "--error-format", "ai-json"])
            .arg(&source)
            .output()
            .unwrap()
    };
    let result = run("result");
    assert!(result.status.success(), "{result:?}");
    let trap = run("worker trap");
    assert_eq!(trap.status.code(), Some(1), "{trap:?}");
    let report: serde_json::Value = serde_json::from_slice(&trap.stdout).unwrap();
    assert_eq!(report["diagnostics"][0]["code"], "E3099", "{report}");
    assert_eq!(report["diagnostics"][0]["spans"][0]["line"], 17, "{report}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn nested_timeouts_and_tuple_results_execute_with_strict_audit() {
    let dir = std::env::temp_dir().join(format!("avocet_r4_timeout_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.avo");
    let fixture = include_str!("../../../tests/ui/pass/async_task_scope_fetch_pair.avo");
    fs::write(
        &source,
        format!(
            "{fixture}{}",
            r#"
async fn nested_timeout() -> Result<i64, str> {
    return await task.scope(|s| async {
        let handle = s.spawn(|| async {
            return await task.timeout(20, || async {
                task.sleep_ms(1000)
                return Ok(42)
            })
        })
        return await handle
    })
}

test "scoped tuple ownership and timeout" {
    let pair = await fetch_pair(Pool {}, "first", "second") ?? ("error", "error")
    let (left, right) = pair
    assert left == "ok:first"
    assert right == "ok:second"
    let fetched = match await fetch_with_timeout("fast") {
        Ok(value) => value == "ok:fast"
        Err(_) => false
    }
    assert fetched
    assert await nested_timeout() == Err("task timed out")
}
"#
        ),
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .args(["test", "--error-format", "ai-json"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    fs::remove_dir_all(dir).unwrap();
}

/// Values whose references the runtime counts for one thread only stay out of tasks, and the
/// error names the part that tasks cannot share.
#[test]
fn a_task_cannot_capture_maps_functions_and_pools() {
    let dir = std::env::temp_dir().join(format!("avocet_captures_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for (name, ty, value) in [
        ("map", "{str: i64}", "{\"k\": 1}"),
        ("function", "fn() -> i64", "|| 1"),
        (
            "handles",
            "std.arena.Pool<i64>",
            "std.arena.Pool.new<i64>()",
        ),
    ] {
        for (ty, part) in [(ty.to_string(), ty), (format!("({ty})?"), ty)] {
            let source = dir.join(format!("{name}.avo"));
            let program = format!(
                "use std.arena\n\nasync fn work() -> i64 {{\n    let v: {ty} = {value}\n    return await task.scope(|s| async {{\n        let t = s.spawn(|| async {{\n            let copy = v\n            return 1\n        }})\n        return await t\n    }})\n}}\n\npub async fn main() {{ println(await work()) }}\n"
            );
            fs::write(&source, program).unwrap();
            let check = Command::new(env!("CARGO_BIN_EXE_avocet"))
                .arg("check")
                .arg(&source)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&check.stdout).into_owned()
                + &String::from_utf8_lossy(&check.stderr);
            assert!(!check.status.success(), "{ty}: {text}");
            assert!(
                text.contains("E4017")
                    && text.contains("a task that captures 'v'")
                    && text.contains(&format!("tasks cannot share a value of type '{part}'")),
                "{ty}: {text}"
            );
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
