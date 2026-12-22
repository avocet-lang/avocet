//! RFC-0020 `@inline` keeps the program's meaning on every execution path: evaluation order,
//! value semantics (MVS, COW) and Perceus balance, integer and index traps, `requires` and
//! `ensures` failures and diagnostics are the same with and without the hint.
//!
//! Each program is compared with a copy whose `@inline` lines are blank, so both have the same
//! spans. Paths: `avocet run` (Cranelift AOT, Debug), `avocet test` (Cranelift JIT), a Debug
//! `build`, an LLVM Release `build` and a `wasm32-wasip2` component run by Wasmtime.
//! `AVOCET_TEST_REQUIRE_LLVM` makes any Cranelift fallback in a Release build a failure and
//! `AVOCET_REQUIRE_WASMTIME` a missing Wasmtime.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn cli() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
    command.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    command
}

fn temp_dir(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "avocet-inline-{label}-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// What one path observed: exit code, stdout and the stderr lines that identify a failure.
#[derive(Debug, PartialEq)]
struct Observed {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn observe(output: &Output, dir: &Path, wasm: bool) -> Observed {
    let clean = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .replace("\r\n", "\n")
            .replace(&dir.display().to_string(), "<dir>")
    };
    // `trap_id` numbers the code generator's trap sites, which inlining renumbers; it is not a
    // source location, and tools rely on the trap code instead (RFC-0009). Source locations
    // (`at line:col`) are compared as written.
    let mut stderr = clean(&output.stderr)
        .split("trap_id=")
        .enumerate()
        .map(|(i, part)| {
            if i == 0 {
                part.to_string()
            } else {
                let digits = part.chars().take_while(char::is_ascii_digit).count();
                format!("trap_id=<n>{}", &part[digits..])
            }
        })
        .collect::<String>();
    if wasm {
        // Wasmtime's backtrace has code offsets, which inlining changes; the trap is named by
        // its Avocet code.
        stderr = stderr
            .lines()
            .filter_map(|line| line.split_once("!E3").map(|(_, code)| format!("E3{code}")))
            .collect::<Vec<_>>()
            .join("\n");
    }
    Observed {
        code: output.status.code(),
        stdout: clean(&output.stdout),
        stderr,
    }
}

/// Requires that a Release build compiled every function with LLVM when
/// `AVOCET_TEST_REQUIRE_LLVM` is set: a full or partial Cranelift fallback is not LLVM.
fn check_release_backend(build: &Output, context: &str) {
    let stdout = String::from_utf8_lossy(&build.stdout);
    let stderr = String::from_utf8_lossy(&build.stderr);
    let fns = stdout
        .split("llvm-fns=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|count| count.trim_end_matches(',').split_once('/'))
        .map(|(done, all)| (done.to_string(), all.to_string()));
    let all_llvm = matches!(&fns, Some((done, all)) if done == all)
        && !stderr.contains("falling back to Cranelift")
        && !stderr.contains("to Cranelift:");
    assert!(
        all_llvm || std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
        "{context}: LLVM Release must compile every function\n{stdout}\n{stderr}"
    );
}

fn wasmtime_available() -> bool {
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required"
    );
    available
}

/// Runs `source` (in its own directory `dir`) on every path and returns what each observed.
fn run_everywhere(dir: &Path, source: &Path, with_tests: bool) -> Vec<(&'static str, Observed)> {
    let mut seen = Vec::new();
    let run = cli().arg("run").arg(source).output().unwrap();
    seen.push(("run", observe(&run, dir, false)));
    if with_tests {
        let test = cli()
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .arg("test")
            .arg(source)
            .output()
            .unwrap();
        let mut observed = observe(&test, dir, false);
        // Only the timings differ between runs.
        observed.stdout = observed
            .stdout
            .lines()
            .map(|line| line.split(" (").next().unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n");
        seen.push(("test", observed));
    }
    for (label, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let exe = dir.join(format!("{label}{}", std::env::consts::EXE_SUFFIX));
        let build = cli()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&exe)
            .arg(source)
            .output()
            .unwrap();
        assert!(build.status.success(), "{label} build: {build:?}");
        if label == "release" {
            check_release_backend(&build, &source.display().to_string());
        }
        let output = Command::new(&exe).output().unwrap();
        seen.push((label, observe(&output, dir, false)));
    }
    let wasm = dir.join("prog.wasm");
    let build = cli()
        .args(["build", "--target", "wasm32-wasip2", "-o"])
        .arg(&wasm)
        .arg(source)
        .output()
        .unwrap();
    assert!(build.status.success(), "wasm build: {build:?}");
    if wasmtime_available() {
        let output = Command::new("wasmtime")
            .args([
                "run",
                "-C",
                "cache=n",
                "--invoke",
                "wasi:cli/run.run@0.2.3()",
            ])
            .arg(dir.join("prog.component.wasm"))
            .output()
            .unwrap();
        let mut observed = observe(&output, dir, true);
        // `--invoke` prints the result of a completed `run` after the program output.
        if let Some(stripped) = observed.stdout.strip_suffix("ok\n") {
            observed.stdout = stripped.to_string();
        }
        seen.push(("wasm", observed));
    }
    seen
}

/// Writes `program` and its unhinted copy (blank `@inline` lines) under `root` and returns
/// what both observed on every path, checking that the two agree path by path.
fn compare_hinted_and_plain(
    root: &Path,
    name: &str,
    program: &str,
    with_tests: bool,
) -> Vec<(&'static str, Observed)> {
    assert!(program.contains("@inline"), "{name} has no hint");
    let plain: String = program
        .lines()
        .map(|line| {
            if line.trim() == "@inline" {
                "\n".to_string()
            } else {
                format!("{line}\n")
            }
        })
        .collect();
    let mut results = Vec::new();
    for (variant, text) in [("hinted", program.to_string()), ("plain", plain)] {
        let dir = root.join(name).join(variant);
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("prog.avo");
        fs::write(&source, text).unwrap();
        results.push(run_everywhere(&dir, &source, with_tests));
    }
    let plain = results.pop().unwrap();
    let hinted = results.pop().unwrap();
    assert_eq!(hinted.len(), plain.len());
    for ((path, h), (_, p)) in hinted.iter().zip(&plain) {
        assert_eq!(h, p, "{name}: `@inline` changed the {path} result");
    }
    hinted
}

/// Evaluation order of arguments, MVS copies, COW after sharing, strings and records built by
/// hinted helpers inside and outside loops. The test block runs under the strict allocation
/// audit, so every heap value made through an inlined helper is released (Perceus balance).
const SEMANTICS: &str = r#"struct Holder {
    items: [i64]
    tag: str
}

fn tick(label: str, v: i64) -> i64 {
    print(label)
    return v
}

@inline
fn combine(a: i64, b: i64) -> i64 {
    return a * 10 + b
}

@inline
fn wrap(xs: [i64], tag: str) -> Holder {
    return Holder { items: xs, tag: tag }
}

@inline
fn head(xs: [i64]) -> i64 {
    return xs[0]
}

@inline
fn shout(s: str) -> str {
    return s + "!"
}

@inline
fn safe_div(a: i64, b: i64) -> i64 {
    if b == 0 {
        return 0
    }
    return a / b
}

fn main() {
    print("{combine(tick("a", 1), tick("b", 2))}")
    let mut xs = [1, 2, 3]
    let h = wrap(xs, "t")
    xs[0] = 9
    print(" {h.items[0]} {xs[0]} {head(xs)} {head(h.items)}")
    let s = "ab"
    let t = shout(s)
    print(" {s} {t} {shout(h.tag)}")
    let mut total = 0
    let mut i = 0
    while i < 4 {
        let w = wrap([i, i + 1], shout("x"))
        total += head(w.items) + safe_div(10, i) + w.tag.len
        i += 1
    }
    print(" {total}")
}

test "ownership through hinted helpers" {
    let mut xs = [4, 5]
    let h = wrap(xs, "k")
    xs[1] = 7
    assert h.items[1] == 5
    assert shout(h.tag) == "k!"
    assert combine(head(xs), 2) == 42
    let mut i = 0
    while i < 3 {
        let w = wrap([i], shout("y"))
        assert head(w.items) == i
        i += 1
    }
}
"#;

#[test]
fn inline_keeps_evaluation_order_and_value_semantics_on_every_path() {
    let root = temp_dir("semantics");
    let seen = compare_hinted_and_plain(&root, "semantics", SEMANTICS, true);
    for (path, observed) in &seen {
        match *path {
            "test" => assert!(
                observed.stdout.contains("1 passed; 0 failed"),
                "{path}: {observed:?}"
            ),
            _ => assert_eq!(
                (observed.code, observed.stdout.as_str()),
                (Some(0), "ab12 1 9 9 1 ab ab! t! 32"),
                "{path}: {observed:?}"
            ),
        }
    }
    fs::remove_dir_all(root).ok();
}

/// A trap inside a hinted helper: the program output before it, the exit status and the trap
/// report (code and message) match the unhinted program on every path. `test` reports the
/// same failed test.
#[test]
fn inline_keeps_traps_and_contract_failures_on_every_path() {
    const CASES: &[(&str, &str, &str)] = &[
        (
            "overflow",
            "@inline\nfn grow(x: i64) -> i64 {\n    return x * 4 + 1\n}\n",
            "grow(big())",
        ),
        (
            "index",
            "@inline\nfn at(xs: [i64], i: i64) -> i64 {\n    return xs[i]\n}\n",
            "at([1, 2], small())",
        ),
        (
            "requires",
            "@inline\nfn half(x: i64) -> i64\n    requires x > 0\n{\n    return x / 2\n}\n",
            "half(0 - small())",
        ),
        (
            "ensures",
            "@inline\nfn bump(x: i64) -> i64\n    ensures result > x\n{\n    return x\n}\n",
            "bump(small())",
        ),
    ];
    let root = temp_dir("traps");
    for (name, helper, call) in CASES {
        // The operands come from loops so no static check can decide the trap.
        let program = format!(
            "{helper}\nfn big() -> i64 {{\n    let mut n = 1\n    let mut i = 0\n    while i < 62 {{\n        n = n * 2\n        i += 1\n    }}\n    return n\n}}\n\nfn small() -> i64 {{\n    let mut n = 0\n    while n < 3 {{\n        n += 1\n    }}\n    return n\n}}\n\nfn main() {{\n    print(\"start \")\n    print(\"{{{call}}}\")\n}}\n\ntest \"trap\" {{\n    assert {call} != 7\n}}\n"
        );
        let seen = compare_hinted_and_plain(&root, name, &program, true);
        for (path, observed) in &seen {
            assert_ne!(
                observed.code,
                Some(0),
                "{name} {path} must fail: {observed:?}"
            );
            if *path != "test" {
                assert_eq!(observed.stdout, "start ", "{name} {path}: {observed:?}");
            }
        }
    }
    fs::remove_dir_all(root).ok();
}

/// `check` reports the same diagnostics, with the same spans, for a program with a hinted
/// helper whether or not the hint is present: API status warnings and an MVS error in a
/// caller of the helper.
#[test]
fn inline_keeps_diagnostics() {
    let program = "@deprecated(note: \"old\")\nfn legacy() -> i64 {\n    return 1\n}\n\n@inline\nfn add(a: i64, b: i64) -> i64 {\n    return a + b\n}\n\nfn swap_add(a: mut i64, b: mut i64) {\n    a += b\n}\n\nfn main() {\n    let mut x = add(legacy(), 2)\n    swap_add(x, x)\n    print(\"{add(x, 1)}\")\n}\n";
    let plain = program.replace("@inline\n", "\n");
    let root = temp_dir("diagnostics");
    let mut reports = Vec::new();
    for (variant, text) in [("hinted", program.to_string()), ("plain", plain)] {
        let dir = root.join(variant);
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("prog.avo");
        fs::write(&source, text).unwrap();
        let check = cli()
            .args(["check", "--error-format=ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        reports.push(observe(&check, &dir, false));
    }
    assert_eq!(reports[0], reports[1]);
    assert_eq!(reports[0].code, Some(1), "{:?}", reports[0]);
    for code in ["\"W4025\"", "\"E"] {
        assert!(reports[0].stdout.contains(code), "{code}: {:?}", reports[0]);
    }
    fs::remove_dir_all(root).ok();
}
