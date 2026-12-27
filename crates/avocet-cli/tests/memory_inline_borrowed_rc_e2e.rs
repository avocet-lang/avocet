//! Inline arguments keep their evaluation order and value semantics with or without RC traffic.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output};

const BOUNDS: &str = r#"
@inline
fn inspect(text: str, n: i64) -> i64 { return text.len + n }

fn later() -> i64 {
    println("later")
    return 1
}

fn probe(at: i64) -> i64 {
    let xs = ["zero"]
    return inspect(xs[at], later())
}

pub fn main() {
    println("start")
    println(probe(-1))
}

test "inline argument bounds" {
    assert probe(-1) == 0
}
"#;

const ASYNC: &str = r#"
@inline
fn count(xs: [i64]) -> i64 { return xs.len }

@inline
fn add(xs: [i64], n: i64) -> i64 { return xs.len + n }

@inline
async fn size(xs: [i64]) -> i64 {
    return count(xs)
}

async fn cases(xs: [i64]) -> i64 {
    return add(xs, await size(xs)) + xs.len
}

pub async fn main() {
    println(await cases([1, 2]))
}

test "async inline argument ownership" {
    assert await cases([1, 2]) == 6
}
"#;

struct Scratch(PathBuf);

impl Scratch {
    fn new(case: &str) -> Self {
        let path = std::env::temp_dir().join(format!("avocet_inl_{case}_{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn source(&self, case: &str, source: &str) -> PathBuf {
        let path = self.0.join(format!("{case}.avo"));
        fs::write(&path, source).unwrap();
        path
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
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/llvm_values/inline_borrowed_rc.avo")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn run(command: &mut Command) -> Output {
    command.output().unwrap()
}

fn assert_audit(source: &Path) {
    let result = run(avocet().arg("test").arg(source));
    assert!(result.status.success(), "{result:?}");
    assert!(stdout(&result).contains("1 passed; 0 failed"), "{result:?}");
}

fn mir(source: &Path) -> String {
    let result = run(avocet().args(["check", "--dump-mir"]).arg(source));
    assert!(result.status.success(), "{result:?}");
    stdout(&result)
}

fn function<'a>(dump: &'a str, name: &str) -> &'a str {
    dump.split_once(&format!("fn {name}("))
        .unwrap_or_else(|| panic!("missing {name} in {dump}"))
        .1
        .split("\n}\n")
        .next()
        .unwrap()
}

fn inline_binding<'a>(body: &'a str, parameter: &str, source: &str) -> (&'a str, &'a str) {
    let assignment = format!(" = {source}");
    let prefix = format!("__inl_{parameter}_");
    body.lines()
        .zip(std::iter::once("").chain(body.lines()))
        .find_map(|(line, previous)| {
            let local = line.trim().strip_suffix(&assignment)?;
            local
                .starts_with(&prefix)
                .then_some((previous.trim(), local))
        })
        .unwrap_or_else(|| panic!("missing inlined {parameter} = {source} in {body}"))
}

fn assert_borrow(body: &str, parameter: &str, source: &str) {
    let (previous, binding) = inline_binding(body, parameter, source);
    assert_ne!(previous, format!("dup({source})"), "{body}");
    assert!(!body.contains(&format!("drop({binding})")), "{body}");
}

fn assert_snapshot(body: &str, parameter: &str, source: &str) {
    let (previous, binding) = inline_binding(body, parameter, source);
    assert_eq!(previous, format!("dup({source})"), "{body}");
    assert!(body.contains(&format!("drop({binding})")), "{body}");
}

#[test]
fn mir_distinguishes_borrows_snapshots_and_transfers() {
    let dump = mir(&fixture());
    let reads = function(&dump, "reads");
    for (parameter, source) in [
        ("items", "xs"),
        ("text", "s"),
        ("entries", "table"),
        ("packet", "packet"),
        ("items", "packet.items"),
        ("items", "matrix[i]"),
        ("left", "xs"),
        ("right", "xs"),
    ] {
        assert_borrow(reads, parameter, source);
    }
    assert_borrow(function(&dump, "nested"), "items", "items");
    assert_borrow(function(&dump, "propagation"), "before", "xs");
    let deferred = function(&dump, "deferred");
    assert_borrow(deferred, "text", "label");
    assert_eq!(deferred.matches(" = label\n").count(), 2, "{deferred}");
    let stack = function(&dump, "stack_reads");
    assert!(stack.contains("stack [1, 2, 3]"), "{stack}");
    assert_borrow(stack, "auto", "small");
    let reuse = function(&dump, "reuse_while_borrowed");
    assert_borrow(reuse, "counter", "first");
    assert!(!reuse.contains("drop_reuse(first)"), "{reuse}");

    let snapshots = function(&dump, "snapshots");
    for source in ["xs", "ys", "matrix[0]", "zs", "holder.items", "growing"] {
        assert_snapshot(snapshots, "before", source);
    }
    assert_borrow(snapshots, "before", "positions[at]");
    let (previous, owned) = inline_binding(snapshots, "owned", "ys");
    assert_eq!(previous, "dup(ys)", "{snapshots}");
    assert!(
        snapshots
            .lines()
            .any(|line| line.ends_with(&format!(" = {owned}"))),
        "{snapshots}"
    );
    assert!(snapshots.contains("read_then_update("), "{snapshots}");
}

#[derive(Clone, Copy)]
enum Expected<'a> {
    Success(&'a str),
    BoundsTrap,
}

fn check_run(command: &mut Command, expected: Expected<'_>, heap_stats: bool) -> ExitStatus {
    let result = run(command);
    let out = stdout(&result);
    let err = String::from_utf8_lossy(&result.stderr);
    match expected {
        Expected::Success(text) => {
            assert!(result.status.success(), "{command:?}: {result:?}");
            assert_eq!(out, text, "{command:?}");
            if heap_stats {
                let stats: Vec<i64> = err.lines().map(|line| line.parse().unwrap()).collect();
                let [allocations, frees, _, live, _, _] = stats[..] else {
                    panic!("{command:?}: unexpected heap statistics {err}");
                };
                assert!(allocations > 0, "{command:?}: {err}");
                assert_eq!((allocations - frees, live), (0, 0), "{command:?}: {err}");
            }
        }
        Expected::BoundsTrap => {
            assert!(!result.status.success(), "{command:?}: {result:?}");
            assert_eq!(out, "start\n", "{command:?}");
            assert!(err.contains("E3023"), "{command:?}: {err}");
        }
    }
    result.status
}

fn check_native(dir: &Scratch, source: &Path, expected: Expected<'_>) {
    let jit_status = check_run(avocet().arg("run").arg(source), expected, false);
    for (backend, flags) in [("debug", &[][..]), ("llvm", &["--release"][..])] {
        let exe = dir
            .0
            .join(format!("{backend}{}", std::env::consts::EXE_SUFFIX));
        let build = run(avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&exe)
            .arg(source));
        if backend == "llvm"
            && !build.status.success()
            && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
            && String::from_utf8_lossy(&build.stderr).contains("LLVM compiler unavailable")
        {
            continue;
        }
        assert!(build.status.success(), "{backend}: {build:?}");
        if backend == "llvm" {
            assert!(stdout(&build).contains("LLVM -O3"), "{build:?}");
        }
        assert_eq!(
            check_run(&mut Command::new(&exe), expected, false),
            jit_status
        );
    }
}

fn check_targets(dir: &Scratch, source: &Path, expected: Expected<'_>) {
    check_native(dir, source, expected);
    #[cfg(feature = "mlir")]
    {
        let available = Command::new("wasmtime")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success());
        assert!(
            available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
            "Wasmtime CLI is required"
        );
        if available {
            let wasm = dir.0.join("run.wasm");
            let stats = matches!(expected, Expected::Success(_));
            let build = run(avocet()
                .env("AVOCET_WASM_HEAP_STATS", if stats { "1" } else { "0" })
                .args(["build", "--target=wasm32-wasip2", "-o"])
                .arg(&wasm)
                .arg(source));
            assert!(build.status.success(), "{build:?}");
            check_run(
                Command::new("wasmtime")
                    .args(["run", "-C", "cache=n"])
                    .arg(&wasm),
                expected,
                stats,
            );
        }
    }
}

#[test]
fn read_only_and_snapshot_paths_agree_across_backends() {
    let dir = Scratch::new("values");
    let source = fixture();
    assert_audit(&source);
    check_targets(&dir, &source, Expected::Success("7\n8\n631\n"));
}

#[test]
fn projected_argument_traps_before_the_later_argument() {
    let dir = Scratch::new("bounds");
    let source = dir.source("inline_bounds", BOUNDS);
    let audit = run(avocet()
        .args(["test", "--error-format=ai-json"])
        .arg(&source));
    assert!(!audit.status.success(), "{audit:?}");
    let report: serde_json::Value = serde_json::from_slice(&audit.stdout).unwrap();
    assert_eq!(report["diagnostics"][0]["code"], "E3023", "{report}");
    check_targets(&dir, &source, Expected::BoundsTrap);
}

#[test]
fn async_borrows_and_suspension_keep_the_argument_alive() {
    let dir = Scratch::new("await");
    let source = dir.source("inline_await", ASYNC);
    let dump = mir(&source);
    assert_borrow(function(&dump, "size"), "xs", "xs");
    let cases = function(&dump, "cases");
    assert_borrow(cases, "xs", "xs");
    assert!(cases.contains("size(xs)"), "{cases}");
    assert_audit(&source);
    check_targets(&dir, &source, Expected::Success("6\n"));
}

#[test]
fn async_borrows_and_suspension_keep_the_argument_alive_when_the_argument_suspends() {
    let dir = Scratch::new("suspend");
    let suspended = ASYNC.replace(
        "await size(xs)",
        "{\n        await task.sleep_ms(1)\n        2\n    }",
    );
    let source = dir.source("inline_suspend", &suspended);
    assert_snapshot(function(&mir(&source), "cases"), "xs", "xs");
    assert_audit(&source);
    check_native(&dir, &source, Expected::Success("6\n"));
    #[cfg(feature = "mlir")]
    {
        let result = run(avocet()
            .args(["check", "--target=wasm32-wasip2", "--error-format=ai-json"])
            .arg(&source));
        assert!(!result.status.success(), "{result:?}");
        let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["diagnostics"][0]["code"], "E4017", "{report}");
        assert!(
            report["diagnostics"][0]["message"]
                .as_str()
                .is_some_and(|message| message.contains("task.sleep_ms")),
            "{report}"
        );
    }
}
