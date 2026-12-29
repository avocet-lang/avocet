//! Week 85: `check` and native code generation agree (`v0.1.1` gate), and generics of other
//! modules and packages run (GEN-1).
//!
//! - Every `tests/ui/pass` fixture that `check` accepts compiles to a Debug and a Release object.
//! - Generic functions and methods of sibling modules and dependency packages, instantiated with
//!   the caller's records and enums, run the same under `test`, Debug and Release.
//! - Known mismatches stay pinned to the week that fixes them, so a fix must update this list.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_w85_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// `check` mismatches that a later week fixes: `(fixture, week, part of the build error)`.
/// Week 86 fixed `field_default_list.avo` (P5); `language_declaration_defaults_e2e` runs it.
const KNOWN_MISMATCHES: &[(&str, &str, &str)] = &[];

/// Builds `args` in Debug and in Release and returns each run's stdout.
fn run_native(args: &[&std::ffi::OsStr], dir: &Path) -> Vec<(&'static str, String)> {
    let executable = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
    let mut runs = Vec::new();
    for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&executable)
            .args(args)
            .output()
            .unwrap();
        assert!(build.status.success(), "{profile} build: {}", text(&build));
        let run = Command::new(&executable).output().unwrap();
        assert!(run.status.success(), "{profile} run: {}", text(&run));
        runs.push((
            profile,
            String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
        ));
    }
    runs
}

#[test]
fn native_commands_report_the_same_unsupported_map_diagnostic() {
    let dir = scratch("map_diagnostics");
    let source = dir.join("main.avo");
    let manifest = dir.join("Avocet.toml");
    fs::write(
        &manifest,
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"main.avo\"\n",
    )
    .unwrap();
    fs::write(
        &source,
        "enum Wrap {\n    One(fn({u8: i64}) -> ())\n}\npub fn main() {\n    let m: {i64: Wrap} = {:}\n    println(m.len)\n}\n",
    )
    .unwrap();
    for args in [
        vec![source.as_os_str()],
        vec!["--manifest-path".as_ref(), manifest.as_os_str()],
    ] {
        let mut reports = Vec::new();
        for command in ["check", "run", "build"] {
            let output = avocet()
                .args([command, "--error-format", "ai-json"])
                .args(&args)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1), "{}", text(&output));
            let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(report["diagnostics"][0]["code"], "E4017", "{report}");
            reports.push(report);
        }
        assert_eq!(reports[0], reports[1]);
        assert_eq!(reports[0], reports[2]);
    }
    fs::write(
        &source,
        "pub fn main() {\n    let m: {i64: i64} = {0: 42}\n    println(m[0])\n}\n",
    )
    .unwrap();
    for command in ["check", "run", "build"] {
        let output = avocet().arg(command).arg(&source).output().unwrap();
        assert!(output.status.success(), "{}", text(&output));
        if command == "run" {
            assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "42");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unknown_methods_only_get_plausible_automatic_renames() {
    let dir = scratch("method_diagnostics");
    let source = dir.join("main.avo");
    for (method, replacement) in [
        ("shuffle", None),
        ("length", Some("len")),
        ("psh", Some("push")),
    ] {
        let args = if method == "psh" { "1" } else { "" };
        fs::write(
            &source,
            format!("pub fn main() {{\n    let mut xs = [1]\n    xs.{method}({args})\n}}\n"),
        )
        .unwrap();
        let output = avocet()
            .args(["check", "--error-format", "ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let diag = &report["diagnostics"][0];
        assert_eq!(diag["code"], "E4008", "{report}");
        let patch = &diag["patches"][0];
        assert_eq!(patch["safe_auto_apply"], replacement.is_some(), "{report}");
        assert_eq!(
            patch["edits"][0]["replacement"].as_str(),
            replacement,
            "{report}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn checked_ui_fixtures_compile_in_debug_and_release() {
    assert_checked_fixtures_compile("objects", &[]);
}

#[test]
fn checked_ui_fixtures_compile_in_debug_and_release_for_release() {
    assert_checked_fixtures_compile("release_objects", &["--release"]);
}

/// Every fixture that `check` accepts compiles with `flags`.
fn assert_checked_fixtures_compile(name: &str, flags: &[&str]) {
    let pass = repo().join("tests/ui/pass");
    let out = scratch(name);
    let mut fixtures: Vec<PathBuf> = fs::read_dir(&pass)
        .unwrap()
        .map(|e| e.unwrap().path())
        // These need system headers or Python; the FFI suites build them when available.
        .filter(|p| {
            p.extension().is_some_and(|e| e == "avo")
                && !matches!(
                    p.file_name().unwrap().to_str().unwrap(),
                    "ffi_sqlite_pinning.avo" | "jit_ffi_libc.avo" | "jit_ffi_python.avo"
                )
        })
        .collect();
    fixtures.sort();

    let workers = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    let chunks: Vec<Vec<PathBuf>> = (0..workers)
        .map(|w| fixtures.iter().skip(w).step_by(workers).cloned().collect())
        .collect();
    let failures: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = chunks
            .iter()
            .enumerate()
            .map(|(w, chunk)| {
                let out = &out;
                scope.spawn(move || {
                    let mut failures = Vec::new();
                    for path in chunk {
                        let name = path.file_name().unwrap().to_str().unwrap();
                        let check = avocet().arg("check").arg(path).output().unwrap();
                        if !check.status.success() {
                            continue;
                        }
                        let build = avocet()
                            .args(["build", "--emit-obj"])
                            .args(flags)
                            .arg("-o")
                            .arg(out.join(format!("w{w}.obj")))
                            .arg(path)
                            .output()
                            .unwrap();
                        if !build.status.success() {
                            failures.push(format!("{name} {flags:?}: {}", text(&build)));
                        }
                    }
                    failures
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    });
    assert!(
        failures.is_empty(),
        "`check` accepted these fixtures, but code generation failed:\n{}",
        failures.join("\n")
    );
}

#[test]
fn known_mismatches_stay_pinned_to_their_week() {
    let dir = scratch("known");
    for (fixture, week, error) in KNOWN_MISMATCHES {
        let path = repo().join("tests/ui/parity").join(fixture);
        let check = avocet().arg("check").arg(&path).output().unwrap();
        assert!(check.status.success(), "{fixture}: {}", text(&check));
        let build = avocet()
            .args(["build", "--emit-obj", "-o"])
            .arg(dir.join("known.obj"))
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            !build.status.success() && text(&build).contains(error),
            "{fixture} builds now; remove it from KNOWN_MISMATCHES ({week}) and test it: {}",
            text(&build)
        );
    }
}

const GENERICS_MAIN_OUTPUT: &str = "\
2 ann 2
rename bob
k set 7
3
11
hello
eve
inc
";

#[test]
fn generics_of_sibling_modules_run_in_every_backend() {
    let main = repo().join("tests/ui/modules/generics_main.avo");
    let check = avocet().arg("check").arg(&main).output().unwrap();
    assert!(check.status.success(), "{}", text(&check));

    let test = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&main)
        .output()
        .unwrap();
    assert!(test.status.success(), "{}", text(&test));
    assert!(
        text(&test).contains("2 passed; 0 failed"),
        "{}",
        text(&test)
    );

    let dir = scratch("siblings");
    for (profile, stdout) in run_native(&[main.as_os_str()], &dir) {
        assert_eq!(stdout, GENERICS_MAIN_OUTPUT, "{profile}");
    }
}

#[test]
fn generic_impl_methods_specialize_for_float_and_string_receivers() {
    let fixture = repo().join("tests/ui/parity/generic_impl_values.avo");
    let test = avocet().arg("test").arg(&fixture).output().unwrap();
    assert!(test.status.success(), "{}", text(&test));
    let dir = scratch("generic_impl");
    for (profile, stdout) in run_native(&[fixture.as_os_str()], &dir) {
        assert_eq!(stdout, "5\n3\n7 seven\n1.5 true\n", "{profile}");
    }
}

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

#[test]
fn generics_of_dependency_packages_run_in_every_backend() {
    let root = scratch("packages");
    write(
        &root.join("Avocet.toml"),
        "[workspace]\nmembers = [\"core\", \"widgets\", \"app\"]\ndefault-member = \"app\"\n",
    );
    write(
        &root.join("core/Avocet.toml"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    );
    write(
        &root.join("core/src/lib.avo"),
        r#"pub enum Node<M> {
    Text(str)
    Button(str, M)
}

pub fn text<M>(s: str) -> Node<M> {
    return Node.Text(s)
}

pub fn button<M>(label: str, msg: M) -> Node<M> {
    return Node.Button(label, msg)
}
"#,
    );
    // A package between the app and `core` instantiates `core`'s generics with its own parameter.
    write(
        &root.join("widgets/Avocet.toml"),
        "[package]\nname = \"widgets\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ncore = { path = \"../core\" }\n",
    );
    write(
        &root.join("widgets/src/lib.avo"),
        r#"use core

pub fn labeled<M>(label: str, msg: M) -> [core.Node<M>] {
    return [core.text<M>(label), core.button<M>(label, msg)]
}
"#,
    );
    write(
        &root.join("app/Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ncore = { path = \"../core\" }\nwidgets = { path = \"../widgets\" }\n",
    );
    write(
        &root.join("app/src/main.avo"),
        r#"use core
use widgets

enum Msg {
    Inc
    Dec
}

fn show(n: core.Node<Msg>) -> str {
    match n {
        core.Node.Text(s) => "text {s}",
        core.Node.Button(s, m) => match m {
            Msg.Inc => "button {s} inc",
            Msg.Dec => "button {s} dec",
        },
    }
}

fn main() {
    let nodes = widgets.labeled<Msg>("+", Msg.Inc)
    println(nodes.len())
    println(show(nodes[0]))
    println(show(nodes[1]))
    println(show(core.button<Msg>("-", Msg.Dec)))
}
"#,
    );
    let manifest = root.join("Avocet.toml");
    let check = avocet()
        .arg("check")
        .arg("--manifest-path")
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(check.status.success(), "{}", text(&check));
    let out = scratch("packages_out");
    for (profile, stdout) in run_native(&["--manifest-path".as_ref(), manifest.as_os_str()], &out) {
        assert_eq!(
            stdout, "2\ntext +\nbutton + inc\nbutton - dec\n",
            "{profile}"
        );
    }
}

#[test]
fn rejected_bodies_have_identical_native_errors_with_or_without_allocation_auditing() {
    let dir = scratch("native_rejection");
    let source = dir.join("main.avo");
    fs::write(&source, "fn bad() -> i64 {\n    let rows: {u8: i64} = {:}\n    return 0\n}\nfn main() { println(bad()) }\n").unwrap();
    let mut expected = None;
    for audit in [None, Some("0"), Some("1")] {
        for command in ["check", "run", "build"] {
            let mut cmd = avocet();
            cmd.env_remove("AVOCET_STRICT_ALLOC_AUDIT");
            if let Some(value) = audit {
                cmd.env("AVOCET_STRICT_ALLOC_AUDIT", value);
            }
            let output = cmd
                .args([command, "--error-format", "ai-json"])
                .arg(&source)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1), "{}", text(&output));
            let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(report["summary"]["warnings"], 0);
            let errors = report["diagnostics"].as_array().unwrap();
            assert_eq!(errors.len(), 2, "{report}");
            assert!(errors.iter().all(|d| d["code"] == "E4017"));
            assert!(
                errors[0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("binding 'rows' of type '{u8: i64}'")
            );
            assert_eq!(errors[0]["spans"][0]["line"], 2);
            assert_eq!(errors[0]["spans"][0]["col_start"], 5);
            assert!(
                errors[1]["message"]
                    .as_str()
                    .unwrap()
                    .contains("call 'bad'")
            );
            assert_eq!(expected.get_or_insert_with(|| report.clone()), &report);
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn native_check_includes_uncalled_methods_and_inline_tests() {
    let dir = scratch("native_method_test");
    let source = dir.join("main.avo");
    fs::write(
        &source,
        r#"struct Sample { value: i64 }
impl Sample {
    fn size(self) -> i64 {
        let rows: {u8: i64} = {:}
        return self.value
    }
}
test "rejected test" {
    let rows: {u8: i64} = {:}
    assert true
}
fn main() {}"#,
    )
    .unwrap();
    let output = avocet()
        .args(["check", "--error-format", "ai-json"])
        .arg(&source)
        .env_remove("AVOCET_STRICT_ALLOC_AUDIT")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", text(&output));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let errors = report["diagnostics"].as_array().unwrap();
    assert_eq!(errors.len(), 2, "{report}");
    assert!(errors.iter().all(|d| d["code"] == "E4017"));
    assert_eq!(errors[0]["spans"][0]["line"], 4);
    assert_eq!(errors[1]["spans"][0]["line"], 9);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn std_par_check_diagnoses_unsupported_kernels_with_locations() {
    let dir = scratch("par_check_parity");
    let source = dir.join("main.avo");
    let cases: &[(&str, &str, &str, usize)] = &[
        (
            "direct recursion",
            "use std.par\nfn fact(n: i64) -> i64 {\n    if n <= 1 { return 1 }\n    return n * fact(n - 1)\n}\npub fn main() {\n    let ys = par.map([1, 2], |x| fact(x))\n    println(ys[0])\n}\n",
            "E5010",
            7,
        ),
        (
            "mutual recursion",
            "use std.par\nfn even_step(n: i64) -> i64 {\n    if n <= 0 { return 1 }\n    return odd_step(n - 1)\n}\nfn odd_step(n: i64) -> i64 {\n    if n <= 0 { return 0 }\n    return even_step(n - 1)\n}\npub fn main() {\n    let ys = par.map([1, 2], |x| even_step(x))\n    println(ys[0])\n}\n",
            "E5010",
            11,
        ),
        (
            "host stdlib call",
            "use std.par\nuse std.time\npub fn main() {\n    let ys = par.map([1, 2], |x| x + time.unix_ms())\n    println(ys[0])\n}\n",
            "E5010",
            4,
        ),
        (
            "unit returning kernel",
            "use std.par\npub fn main() {\n    let ys = par.map([1, 2], |x| ())\n    println(ys.len)\n}\n",
            "E5010",
            3,
        ),
        // Loops, contracts, `mut` variables and `match` are device-safe: the kernel runs as a loop.
        (
            "heap allocation behind a loop",
            "use std.par\nfn len(n: i64) -> i64 {\n    let xs = [n]\n    return xs.len\n}\nfn count(n: i64) -> i64 {\n    let mut acc = 0\n    for i in 0..n {\n        acc += len(i)\n    }\n    return acc\n}\npub fn main() {\n    let ys = par.map([1, 2], |x| count(x))\n    println(ys[0])\n}\n",
            "E5010",
            14,
        ),
        (
            "heap allocation in a contract",
            "use std.par\nfn pos(x: i64) -> i64\n    requires \"{x}\".len > 0\n{\n    return x + 1\n}\npub fn main() {\n    let ys = par.map([1, 2], |x| pos(x))\n    println(ys[0])\n}\n",
            "E5010",
            8,
        ),
        (
            "function without a result as a kernel",
            "use std.par\nfn nothing(x: i64) {\n}\npub fn main() {\n    let ys = par.map([1, 2], nothing)\n    println(ys.len)\n}\n",
            "E5010",
            5,
        ),
        (
            "captured variable changed",
            "use std.par\npub fn main() {\n    let mut sum = 0\n    let ys = par.map([1, 2], |x| {\n        sum += x\n        x\n    })\n    println(ys[0] + sum)\n}\n",
            "E4017",
            5,
        ),
        (
            "captured variable changed by a call",
            "use std.par\nfn add(total: mut i64, x: i64) {\n    total += x\n}\npub fn main() {\n    let mut sum = 0\n    let ys = par.map([1, 2], |x| {\n        add(sum, x)\n        x\n    })\n    println(ys[0] + sum)\n}\n",
            "E4017",
            8,
        ),
        (
            "return in a loop of a kernel",
            "use std.par\npub fn main() {\n    let ys = par.map([1, 2], |x| {\n        for i in 0..x {\n            return i\n        }\n        x\n    })\n    println(ys[0])\n}\n",
            "E4017",
            5,
        ),
        (
            "non-inline kernel variable",
            "use std.par\npub fn main() {\n    let f = |x: i64| x + 1\n    let ys = par.map([1, 2], f)\n    println(ys[0])\n}\n",
            "E4017",
            4,
        ),
    ];

    for &(label, code, expected_code, expected_line) in cases {
        fs::write(&source, code).unwrap();
        let output = avocet()
            .args(["check", "--error-format", "ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{label}: {}", text(&output));
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let errors = report["diagnostics"].as_array().unwrap();
        assert!(!errors.is_empty(), "{label}: {report}");
        assert_eq!(errors[0]["code"], expected_code, "{label}: {report}");
        assert_eq!(
            errors[0]["spans"][0]["line"], expected_line,
            "{label}: {report}"
        );
    }

    // Cross-module unsafe callees are diagnosed at the call site too.
    let helper = dir.join("helper.avo");
    fs::write(
        &helper,
        "pub fn bad(x: f64) -> f64 {\n    let xs = [x]\n    return xs[0]\n}\npub fn guarded(x: i64) -> i64\n    requires \"{x}\".len > 0\n{\n    return x + 1\n}\n",
    )
    .unwrap();
    for (label, call, expected_code) in [
        ("foreign unsafe", "helper.bad(x)", "E5010"),
        ("foreign contract", "helper.guarded(x)", "E5010"),
    ] {
        let list = if label == "foreign unsafe" {
            "[1.0, 2.0]"
        } else {
            "[1, 2]"
        };
        fs::write(
            &source,
            format!(
                "use std.par\nuse helper\npub fn main() {{\n    let ys = par.map({list}, |x| {call})\n    println(ys[0])\n}}\n"
            ),
        )
        .unwrap();
        let output = avocet()
            .args(["check", "--error-format", "ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{label}: {}", text(&output));
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let errors = report["diagnostics"].as_array().unwrap();
        assert!(!errors.is_empty(), "{label}: {report}");
        assert_eq!(errors[0]["code"], expected_code, "{label}: {report}");
        assert_eq!(errors[0]["spans"][0]["line"], 4, "{label}: {report}");
    }

    fs::remove_dir_all(dir).unwrap();
}

/// Hotfix 11z: deeply nested code compiles in every mode, and the limit is an error with a
/// location, not a stack overflow.
#[test]
fn deeply_nested_code_compiles_or_is_an_error() {
    const DEPTH: usize = 400;
    let dir = scratch("deep");
    let source = dir.join("main.avo");
    let nest = |before: &str, inner: &str, after: &str, depth: usize| {
        format!("{}{inner}{}", before.repeat(depth), after.repeat(depth))
    };
    let arms: String = (0..DEPTH)
        .map(|i| format!("if x == {i} {{ return {i} }} else "))
        .collect();
    let program = format!(
        r#"fn same(x: i64) -> i64 {{ return x }}
fn pick(x: i64) -> i64 {{
    {arms}{{ return -1 }}
}}
fn total() -> i64 {{
    let mut n = 0
    {}
    {}
    let sum = {}
    let text = {}
    return n + sum + {} + text.len() + pick(7)
}}
test "deep code" {{
    assert total() == {}
}}
fn main() {{
    println(total())
}}
"#,
        nest("if true { ", "n += 1", " }", DEPTH),
        nest("while n < 2 { ", "n += 1", " }", DEPTH),
        nest("", "1", " + 1", DEPTH),
        nest("", "\"ab\"", ".trim()", DEPTH),
        nest("same(", "1", ")", DEPTH),
        DEPTH + 13,
    );
    fs::write(&source, program).unwrap();
    let test = avocet().arg("test").arg(&source).output().unwrap();
    assert!(test.status.success(), "{}", text(&test));
    for (profile, output) in run_native(&[source.as_os_str()], &dir) {
        assert_eq!(output, format!("{}\n", DEPTH + 13), "{profile}");
    }

    let deep = nest("if true { ", "f()", " }", 5000);
    fs::write(
        &source,
        format!("fn f() {{}}\nfn main() {{\n    {deep}\n}}\n"),
    )
    .unwrap();
    for command in ["check", "test", "build", "fmt"] {
        let output = avocet()
            .arg(command)
            .arg(&source)
            .current_dir(&dir)
            .output()
            .unwrap();
        let shown = text(&output);
        assert_eq!(output.status.code(), Some(1), "{command}: {shown}");
        assert_eq!(
            shown.matches("error[E1031]").count(),
            1,
            "{command}: {shown}"
        );
        assert!(shown.contains("main.avo:3:"), "{command}: {shown}");
    }
    fs::remove_dir_all(dir).unwrap();
}
