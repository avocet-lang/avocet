//! `await` in a closure written inline in a list method (RFC-0017): the calls run one after
//! another, in list order, and a cancelled call visits no further element.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn avocet(args: &[&str], file: &Path) -> (bool, String) {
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
    let dir = std::env::temp_dir().join(format!(
        "avocet_closure_await_{name}_{}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("closures.avo");
    fs::write(&file, source).unwrap();
    (dir, file)
}

fn llvm_missing(text: &str) -> bool {
    text.contains("LLVM compiler unavailable")
        && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
}

/// The first element waits longest, so overlapping calls would end in another order. The log is
/// a `mut` variable of the enclosing function, and its strings are heap values.
#[test]
fn awaited_calls_run_one_after_another() {
    let mut source = String::from(
        "async fn wait(s: str) -> i64 {
    await task.sleep_ms(if s == \"a\" { 20 } else { 1 })
    return s.len
}
",
    );
    let mut main = String::new();
    let mut tests = String::new();
    let mut expected = Vec::new();
    for (name, call, output) in [
        (
            "map",
            "xs.map(|x| { STEP\n x + \"{n}\" }).join(\"\")",
            "<a>a<bb>bb<c>c a1bb2c1",
        ),
        (
            "filter",
            "xs.filter(|x| { STEP\n n == 1 }).join(\"\")",
            "<a>a<bb>bb<c>c ac",
        ),
        (
            "count",
            "xs.count(|x| { STEP\n n == 1 })",
            "<a>a<bb>bb<c>c 2",
        ),
        (
            "fold",
            "xs.fold(\"-\", |s, x| { STEP\n s + x })",
            "<a>a<bb>bb<c>c -abbc",
        ),
        (
            "find",
            "xs.find(|x| { STEP\n n == 2 }) ?? \"none\"",
            "<a>a<bb>bb bb",
        ),
        ("any", "xs.any(|x| { STEP\n n == 2 })", "<a>a<bb>bb true"),
        ("all", "xs.all(|x| { STEP\n n == 1 })", "<a>a<bb>bb false"),
    ] {
        // `<x>` is logged before the wait and `x`, by `defer`, when the call ends.
        let call = call.replace(
            "STEP",
            "defer { log.push(x) }\n log.push(\"<{x}>\")\n let n = await wait(x)",
        );
        source += &format!(
            "async fn run_{name}() -> str {{
    let xs = [\"a\", \"bb\", \"c\"]
    let mut log: [str] = []
    let r = {call}
    return log.join(\"\") + \" {{r}}\"
}}
"
        );
        main += &format!("    println(\"{name} \" + await run_{name}())\n");
        tests += &format!("test \"{name}\" {{ assert await run_{name}() == \"{output}\" }}\n");
        expected.push(format!("{name} {output}"));
    }
    let (dir, file) = case(
        "sequential",
        &format!("{source}async fn main() {{\n{main}}}\n{tests}"),
    );
    for args in [&["run"][..], &["run", "--release"]] {
        let (ok, text) = avocet(args, &file);
        if llvm_missing(&text) {
            continue;
        }
        assert!(ok, "{args:?}: {text}");
        for line in &expected {
            assert!(
                text.lines().any(|found| found == line),
                "{args:?}: {line}: {text}"
            );
        }
    }
    let (ok, text) = avocet(&["test"], &file);
    assert!(ok && text.contains("7 passed; 0 failed"), "{text}");
    fs::remove_dir_all(dir).unwrap();
}

/// The second call never ends. Cancelling the task runs its `defer`, then the one of the
/// function, and the third element is not visited. The audit checks the partial result.
#[test]
fn a_cancelled_call_visits_no_further_element() {
    let (dir, file) = case(
        "cancelled",
        r#"async fn wait(n: i64) -> i64 {
    if n == 2 { await task.sleep_ms(600000) }
    return n
}

async fn work() -> i64 {
    defer print("end ")
    let names = ["a", "b"].map(|s| s + "!")
    let ys = [1, 2, 3].map(|x| {
        let tag = names[0] + "{x}"
        defer print("d{x} ")
        print("s{x} ")
        let n = await wait(x)
        print("r{n} ")
        tag
    })
    print("done ")
    return ys.len
}

async fn main() {
    let r = await task.timeout(300, || work())
    println(match r { Ok(v) => "ok {v}", Err(_) => "timeout" })
}
"#,
    );
    for args in [&["run"][..], &["run", "--release"]] {
        let (ok, text) = avocet(args, &file);
        if llvm_missing(&text) {
            continue;
        }
        assert!(ok, "{args:?}: {text}");
        assert!(
            text.lines()
                .any(|line| line == "s1 r1 d1 s2 d2 end timeout"),
            "{args:?}: {text}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_inline_closure_awaits_in_wasm() {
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
        r#"async fn twice(s: str) -> str { return s + s }

async fn main() {
    let mut log = ""
    let r = ["a", "b", "c"].map(|s| {
        log = log + "<{s}"
        let t = await twice(s)
        log = log + ">"
        t
    })
    let hit = r.find(|s| await twice(s) == "bbbb") ?? "none"
    println("{r.join(",")} {log} {hit}")
}
"#,
    );
    let wasm = dir.join("closures.wasm");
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
            "aa,bb,cc <a><b><c> bb",
            "{output:?}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

/// Outside async code `await` is `E4018`, and a closure value cannot suspend (`E4017`).
#[test]
fn other_closures_cannot_await() {
    for (name, main, code) in [
        (
            "sync",
            "fn main() { println([1].any(|x| await f(x) == 1)) }",
            "E4018",
        ),
        (
            "value",
            "async fn main() {\n    let g = |x: i64| await f(x) == 1\n    println([1].any(g))\n}",
            "E4017",
        ),
    ] {
        let (dir, file) = case(
            name,
            &format!("async fn f(n: i64) -> i64 {{ return n }}\n{main}\n"),
        );
        let (ok, text) = avocet(&["check"], &file);
        assert!(
            !ok && text.contains(&format!("error[{code}]")),
            "{name}: {text}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
