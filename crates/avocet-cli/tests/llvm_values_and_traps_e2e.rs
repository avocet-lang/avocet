//! Week 93 (LLVM-1, LLVM-2): Release builds compile each supported function with LLVM.
//!
//! - LLVM emits every function whose types and operations it lowers; Cranelift compiles the
//!   rest and the entry point, and both objects link into one executable. The build names the
//!   functions left to Cranelift and reports `llvm-fns=k/n`.
//! - Sized integers, `f64`, casts, `/` and `%`, string interpolation and methods, `mut`
//!   parameters of every value type, contract conditions, optionals, `Result` with `?` and
//!   tuples compile to LLVM: each `tests/llvm_values` fixture builds with no function left to
//!   Cranelift and prints what the Debug build prints.
//! - LLVM traps report the same runtime errors as Cranelift (`E3020`, `E3021`, contracts).
//! - A `mut` argument keeps its writes across the LLVM/Cranelift boundary in both directions.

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

fn text(out: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_week93_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn exe(dir: &Path, name: &str) -> PathBuf {
    dir.join(if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    })
}

/// Builds `source` with `--release`; `None` when no LLVM compiler is installed and the
/// environment does not require one.
fn release(source: &Path, dest: &Path) -> Option<Output> {
    let out = avocet()
        .args(["build", "--release", "--verbose", "-o"])
        .arg(dest)
        .arg(source)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    if !stdout(&out).contains("LLVM -O3:") {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
            "{}",
            text(&out)
        );
        return None;
    }
    Some(out)
}

/// Builds `source` with `--release --allow-cranelift-fallback`; `None` when no LLVM compiler is
/// installed and the environment does not require one.
fn release_mixed(source: &Path, dest: &Path, cranelift_fns: &str) -> Option<Output> {
    let out = avocet()
        .env("AVOCET_TEST_CRANELIFT_FNS", cranelift_fns)
        .args([
            "build",
            "--release",
            "--allow-cranelift-fallback",
            "--verbose",
            "-o",
        ])
        .arg(dest)
        .arg(source)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    if !stdout(&out).contains("LLVM -O3:") {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
            "{}",
            text(&out)
        );
        return None;
    }
    Some(out)
}

fn debug(source: &Path, dest: &Path) {
    let out = avocet()
        .args(["build", "-o"])
        .arg(dest)
        .arg(source)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
}

fn run(path: &Path) -> Output {
    Command::new(path).output().unwrap()
}

/// `(k, n)` of the `llvm-fns=k/n` build summary.
fn llvm_fns(out: &Output) -> (usize, usize) {
    let summary = stdout(out);
    let counts = summary
        .split("llvm-fns=")
        .nth(1)
        .and_then(|rest| rest.split([']', '\n']).next())
        .unwrap_or_else(|| panic!("{}", text(out)));
    let (k, n) = counts.split_once('/').unwrap();
    (k.parse().unwrap(), n.parse().unwrap())
}

#[test]
fn owned_string_append_preserves_values_in_jit_debug_and_llvm() {
    let source = repo().join("tests/llvm_values/strings_owned_append.avo");
    let dir = scratch("owned_append");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));

    let debug_bin = exe(&dir, "debug");
    debug(&source, &debug_bin);
    let output = run(&debug_bin);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(stdout(&output), "한!한!?\n");

    let llvm_bin = exe(&dir, "release");
    let ir = dir.join("append.ll");
    let build = avocet()
        .args(["build", "--release", "--emit-llvm-ir"])
        .arg(&ir)
        .arg("-o")
        .arg(&llvm_bin)
        .arg(&source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", text(&build));
    if stdout(&build).contains("LLVM -O3:") {
        let (compiled, total) = llvm_fns(&build);
        assert_eq!(compiled, total, "{}", text(&build));
        let ir = fs::read_to_string(ir).unwrap();
        assert!(ir.contains("call ptr @avocet_str_append_owned("));
        assert!(ir.contains("call ptr @avocet_str_concat("));
    } else {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
            "{}",
            text(&build)
        );
    }
    let output = run(&llvm_bin);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(stdout(&output), "한!한!?\n");
}

#[test]
fn scalars_fixture_compiles_every_function_with_llvm_and_matches_debug() {
    assert_value_fixture(
        "scalars",
        "255\n-21007\n-12000\n65000\n209\n-209\n14\n-7\n2.5\nfalse\n",
    );
}

#[test]
fn mut_params_fixture_compiles_every_function_with_llvm_and_matches_debug() {
    assert_value_fixture("mut_params", "16 3.75 true abcd! 100 3\n");
}

#[test]
fn optionals_fixture_compiles_every_function_with_llvm_and_matches_debug() {
    assert_value_fixture("optionals", "2\n-1\nlabel pos\nno label\n");
}

#[test]
fn results_tuples_fixture_compiles_every_function_with_llvm_and_matches_debug() {
    assert_value_fixture(
        "results_tuples",
        "ok 14\nerr not a digit: x\n42 n=21\n1.5 3\n",
    );
}

#[test]
fn strings_contracts_fixture_compiles_every_function_with_llvm_and_matches_debug() {
    assert_value_fixture(
        "strings_contracts",
        "[ADA] score=9.5 rank=3 ok=true\n.....a_b\n[]\n-1 1 0\n21\n",
    );
}

#[test]
fn utf8_iteration_compiles_every_function_with_llvm_and_matches_debug() {
    assert_value_fixture("strings_utf8_for", "2\n");
}

/// Reads `xs[row][col]` of `[[], [1.25, 3.5]]` in Debug and Release: LLVM reads both levels
/// inline, and an index out of bounds stops with the same diagnostic.
fn check_nested_list_read(name: &str, row: i64, col: i64, expected: &str) {
    let dir = scratch(&format!("nested_list_{name}"));
    let source = dir.join(format!("{name}.avo"));
    fs::write(
        &source,
        format!(
            r#"fn read(xs: [[f64]], i: i64, j: i64) -> f64 {{
    return xs[i][j]
}}

pub fn main() {{
    let mut xs: [[f64]] = []
    let empty: [f64] = []
    let mut row: [f64] = []
    row.push(1.25)
    row.push(3.5)
    xs.push(empty)
    xs.push(row)
    println(read(xs, {row}, {col}))
}}
"#
        ),
    )
    .unwrap();

    let debug_exe = exe(&dir, &format!("{name}_debug"));
    debug(&source, &debug_exe);
    let verify = |output: Output| {
        if name == "valid" {
            assert!(output.status.success(), "{name}: {}", text(&output));
            assert_eq!(stdout(&output), expected, "{name}");
        } else {
            assert_eq!(output.status.code(), Some(101), "{name}: {}", text(&output));
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains(&format!("E3023 index_out_of_bounds {expected}")),
                "{name}: {}",
                text(&output)
            );
        }
    };
    verify(run(&debug_exe));

    let release_exe = exe(&dir, &format!("{name}_release"));
    let ir_path = dir.join(format!("{name}.ll"));
    let build = avocet()
        .args(["build", "--release", "--emit-llvm-ir"])
        .arg(&ir_path)
        .arg("-o")
        .arg(&release_exe)
        .arg(&source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{name}: {}", text(&build));
    if !stdout(&build).contains("LLVM -O3:") {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
            "{}",
            text(&build)
        );
        let _ = fs::remove_dir_all(&dir);
        return;
    }
    assert_eq!(llvm_fns(&build), (2, 2), "{name}: {}", text(&build));
    let ir = fs::read_to_string(ir_path).unwrap();
    assert!(ir.contains("load ptr, ptr %list_elem"), "{ir}");
    assert!(ir.contains("load double, ptr %list_elem"), "{ir}");
    assert!(!ir.contains("@avocet_list_get"), "{ir}");

    assert!(ir.contains("call void @avocet_trap_list_bounds("));
    verify(run(&release_exe));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn nested_list_read_inlines_both_levels() {
    check_nested_list_read("valid", 1, 1, "3.5\n");
}

#[test]
fn nested_list_read_of_an_empty_row_traps() {
    check_nested_list_read("empty_row", 0, 0, "at 2:17 (index=0, len=0)");
}

#[test]
fn nested_list_read_of_a_negative_row_traps() {
    check_nested_list_read("negative_row", -1, 0, "at 2:14 (index=-1, len=2)");
}

#[test]
fn nested_list_read_past_the_last_column_traps() {
    check_nested_list_read("large_column", 1, 2, "at 2:17 (index=2, len=2)");
}

/// Builds `tests/llvm_values/<name>.avo` in Debug and Release. LLVM must compile every function
/// and both executables must print `expected`.
fn assert_value_fixture(name: &str, expected: &str) {
    let dir = scratch(name);
    let source = repo().join(format!("tests/llvm_values/{name}.avo"));
    let debug_exe = exe(&dir, &format!("{name}_debug"));
    debug(&source, &debug_exe);
    let debug_run = run(&debug_exe);
    assert!(debug_run.status.success(), "{name}: {}", text(&debug_run));
    assert_eq!(stdout(&debug_run), expected, "{name}");

    let release_exe = exe(&dir, &format!("{name}_release"));
    let Some(build) = release(&source, &release_exe) else {
        let _ = fs::remove_dir_all(&dir);
        return;
    };
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(!stderr.contains("to Cranelift"), "{name}: {}", text(&build));
    let (k, n) = llvm_fns(&build);
    assert_eq!(k, n, "{name}: {}", text(&build));
    let release_run = run(&release_exe);
    assert!(
        release_run.status.success(),
        "{name}: {}",
        text(&release_run)
    );
    assert_eq!(stdout(&release_run), expected, "{name}");
    let _ = fs::remove_dir_all(&dir);
}

/// Debug and Release executables of `body` report `message` when they trap.
fn assert_trap_message(name: &str, body: &str, message: &str) {
    let dir = scratch(&format!("trap_{name}"));
    let source = dir.join(format!("{name}.avo"));
    fs::write(&source, body).unwrap();
    let debug_exe = exe(&dir, &format!("{name}_debug"));
    debug(&source, &debug_exe);
    let debug_run = run(&debug_exe);
    assert_eq!(debug_run.status.code(), Some(101), "{}", text(&debug_run));
    assert!(
        String::from_utf8_lossy(&debug_run.stderr).contains(message),
        "{}",
        text(&debug_run)
    );
    let release_exe = exe(&dir, &format!("{name}_release"));
    let Some(build) = release(&source, &release_exe) else {
        return;
    };
    let (k, n) = llvm_fns(&build);
    assert_eq!(k, n, "{name}: {}", text(&build));
    let release_run = run(&release_exe);
    assert_eq!(
        release_run.status.code(),
        Some(101),
        "{}",
        text(&release_run)
    );
    assert!(
        String::from_utf8_lossy(&release_run.stderr).contains(message),
        "{}",
        text(&release_run)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn llvm_traps_report_the_runtime_errors_cranelift_reports() {
    assert_trap_message(
        "overflow",
        "fn add(a: u8, b: u8) -> u8 {\n    return a + b\n}\npub fn main() {\n    println(add(200, 100))\n}\n",
        "E3021: integer overflow at 2:12",
    );
}

#[test]
fn llvm_traps_report_the_runtime_errors_cranelift_reports_for_division_by_zero() {
    assert_trap_message(
        "division",
        "fn rem(a: i64, b: i64) -> i64 {\n    return a % b\n}\npub fn main() {\n    println(rem(7, 0))\n}\n",
        "E3020: integer division by zero at 2:16",
    );
}

#[test]
fn numeric_shift_location_matches_jit_diagnostic() {
    let source = "fn shift(n: i64) -> u8 {\n    return u8(1) << n\n}\npub fn main() { println(shift(9)) }\ntest \"shift\" { println(shift(9)) }\n";
    let dir = scratch("numeric_shift_location");
    let path = dir.join("shift.avo");
    fs::write(&path, source).unwrap();
    let diagnostic = avocet().arg("test").arg(&path).output().unwrap();
    assert!(!diagnostic.status.success());
    assert!(text(&diagnostic).contains(":2:18"), "{}", text(&diagnostic));
    let jit = avocet().arg("run").arg(&path).output().unwrap();
    assert!(
        text(&jit).contains("E3024 invalid_shift_count at 2:18"),
        "{}",
        text(&jit)
    );
    assert_trap_message(
        "shift_location",
        source,
        "E3024 invalid_shift_count at 2:18",
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn numeric_parallel_shift_location_matches_jit_diagnostic() {
    let source = "use std.par\nfn work() -> [i64] {\n    return par.map([64], |x| 1 << x)\n}\npub fn main() { println(work()[0]) }\ntest \"shift\" { println(work()[0]) }\n";
    let dir = scratch("numeric_parallel_shift_location");
    let path = dir.join("shift.avo");
    fs::write(&path, source).unwrap();
    let diagnostic = avocet().arg("test").arg(&path).output().unwrap();
    assert!(!diagnostic.status.success());
    assert!(text(&diagnostic).contains(":3:32"), "{}", text(&diagnostic));
    assert_trap_message(
        "parallel_shift_location",
        source,
        "E3024 invalid_shift_count at 3:32",
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn numeric_parallel_division_location_matches_jit_diagnostic() {
    let source = "use std.par\nfn work() -> [i64] {\n    return par.map([0], |x| 10 / x)\n}\npub fn main() { println(work()[0]) }\ntest \"division\" { println(work()[0]) }\n";
    let dir = scratch("numeric_parallel_division_location");
    let path = dir.join("division.avo");
    fs::write(&path, source).unwrap();
    let diagnostic = avocet().arg("test").arg(&path).output().unwrap();
    assert!(!diagnostic.status.success());
    assert!(text(&diagnostic).contains(":3:34"), "{}", text(&diagnostic));
    assert_trap_message(
        "parallel_division_location",
        source,
        "E3020: integer division by zero at 3:34",
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn numeric_shift_column_counts_unicode_characters() {
    let source = "fn shift(n: i64) -> i64 { return (\"한\".len + 1) << n }\npub fn main() { println(shift(64)) }\ntest \"shift\" { println(shift(64)) }\n";
    let dir = scratch("numeric_unicode_shift_location");
    let path = dir.join("shift.avo");
    fs::write(&path, source).unwrap();
    let diagnostic = avocet().arg("test").arg(&path).output().unwrap();
    assert!(!diagnostic.status.success());
    assert!(text(&diagnostic).contains(":1:48"), "{}", text(&diagnostic));
    assert_trap_message(
        "unicode_shift_location",
        source,
        "E3024 invalid_shift_count at 1:48",
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn numeric_locations_match_jit_for_operations_and_conversions() {
    let cases = [
        (
            "divide",
            "fn calc(a: i64) -> i64 { return 9 / a }",
            "calc(0)",
            "E3020",
        ),
        (
            "overflow",
            "fn calc(a: i8) -> i8 { return a + 1 }",
            "calc(127)",
            "E3021",
        ),
        (
            "convert",
            "fn calc(a: i64) -> u8 { return u8(a) }",
            "calc(-1)",
            "E3021",
        ),
        (
            "negate",
            "fn calc(a: i8) -> i8 { return -a }",
            "calc(-128)",
            "E3021",
        ),
        (
            "compound",
            "fn calc(a: i8) -> i8 {\n    let mut n: i8 = 127\n    n += a\n    return n\n}",
            "calc(1)",
            "E3021",
        ),
        (
            "clamp",
            "fn calc(a: i64) -> i64 { return a.clamp(9, 2) }",
            "calc(1)",
            "E3025",
        ),
    ];
    for (name, function, call, code) in cases {
        let source = format!(
            "{function}\npub fn main() {{ println({call}) }}\ntest \"trap\" {{ println({call}) }}\n"
        );
        let dir = scratch(&format!("numeric_{name}"));
        let path = dir.join("case.avo");
        fs::write(&path, &source).unwrap();
        let diagnostic = avocet().arg("test").arg(&path).output().unwrap();
        let output = text(&diagnostic);
        assert!(
            !diagnostic.status.success() && output.contains(code),
            "{output}"
        );
        // Diagnostics write paths with `/` on every platform.
        let marker = format!("{}:", path.to_string_lossy().replace('\\', "/"));
        let position = output
            .lines()
            .find_map(|line| line.split_once(&marker).map(|(_, pos)| pos.trim()))
            .expect(&output);
        assert_trap_message(
            &format!("numeric_{name}"),
            &source,
            &format!(" at {position}"),
        );
        let _ = fs::remove_dir_all(dir);
    }
}

#[test]
fn llvm_traps_report_the_runtime_errors_cranelift_reports_for_a_failed_precondition() {
    assert_trap_message(
        "requires",
        "fn half(n: i64, label: str) -> i64\n    requires n >= 0 and label.len > 0\n{\n    return n / 2\n}\npub fn main() {\n    println(half(-4, \"b\"))\n}\n",
        "E3012: contract precondition failed",
    );
}

#[test]
fn mixed_release_links_llvm_and_cranelift_functions_and_keeps_mut_writes() {
    let dir = scratch("mixed");
    let source = dir.join("mixed.avo");
    // `clif_flip` and `clif_part` interpolate a `u32` `id.index`, which LLVM leaves to
    // Cranelift; `llvm_bump` and `main` are LLVM functions calling across the boundary.
    fs::write(
        &source,
        r#"fn clif_flip(flag: mut bool, s: mut str, n: mut i64) {
    let mut p = std.arena.Pool.new<i64>()
    let id = p.insert(0)
    let tag = "{id.index}"
    flag = not flag
    s = s + "!"
    n += tag.len()
}

fn llvm_bump(flag: mut bool, s: mut str, n: mut i64) {
    clif_flip(flag, s, n)
    n *= 10
}

fn clif_part() -> str {
    let mut p = std.arena.Pool.new<i64>()
    let id = p.insert(0)
    let tag = "{id.index}x"
    let mut f = true
    let mut s = "x"
    let mut n = tag.len()
    llvm_bump(f, s, n)
    return "{f} {s} {n}"
}

pub fn main() {
    let mut f = false
    let mut s = "a"
    let mut n = 4
    llvm_bump(f, s, n)
    llvm_bump(f, s, n)
    println("{f} {s} {n}")
    println(clif_part())
}
"#,
    )
    .unwrap();
    let expected = "false a!! 510\nfalse x! 30\n";
    let debug_exe = exe(&dir, "mixed_debug");
    debug(&source, &debug_exe);
    assert_eq!(stdout(&run(&debug_exe)), expected);
    let release_exe = exe(&dir, "mixed_release");
    let strict_out = avocet()
        .env("AVOCET_TEST_CRANELIFT_FNS", "clif_*")
        .args(["build", "--release", "--verbose", "-o"])
        .arg(&release_exe)
        .arg(&source)
        .output()
        .unwrap();
    assert_eq!(strict_out.status.code(), Some(2), "{}", text(&strict_out));
    assert!(
        !release_exe.exists(),
        "strict failure must not write output"
    );
    let strict_stderr = String::from_utf8_lossy(&strict_out.stderr);
    assert!(
        strict_stderr.contains("clif_flip")
            && strict_stderr.contains("clif_part")
            && strict_stderr.contains("--allow-cranelift-fallback"),
        "{}",
        text(&strict_out)
    );
    if let Some(mixed_out) = release_mixed(&source, &release_exe, "clif_*") {
        let stderr = String::from_utf8_lossy(&mixed_out.stderr);
        assert!(
            stderr.contains("warning: LLVM Release leaves 2 of 4 functions to Cranelift:")
                && stderr.contains("'clif_flip' (")
                && stderr.contains("'clif_part' ("),
            "{}",
            text(&mixed_out)
        );
        assert_eq!(llvm_fns(&mixed_out), (2, 4), "{}", text(&mixed_out));
        let release_run = run(&release_exe);
        assert!(release_run.status.success(), "{}", text(&release_run));
        assert_eq!(stdout(&release_run), expected);
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn list_bounds_static_and_jit_diagnostics() {
    let dir = scratch("list_bounds");
    let path = dir.join("bounds.avo");
    for (body, detail) in [
        ("let xs = [0, 1] let i = 2 return xs[i]", "index=2 len=2"),
        ("let xs: [i64] = [] return xs[i]", "len=0"),
        ("return values[-1]", "index=-1"),
        (
            "let rows = [[0], [1, 2]] return rows[0][1]",
            "index=1 len=1",
        ),
    ] {
        fs::write(
            &path,
            format!("fn bad(values: [i64], i: i64) -> i64 {{ {body} }}"),
        )
        .unwrap();
        for args in [&["check"][..], &["build"], &["build", "--release"]] {
            let out = avocet().args(args).arg(&path).output().unwrap();
            assert!(
                !out.status.success()
                    && text(&out).contains("E3023")
                    && text(&out).contains(detail),
                "{}",
                text(&out)
            );
        }
    }
    fs::write(
        &path,
        r#"fn read(xs: [i64], i: i64) -> i64 {
    return xs[i]
}
test "safe" {
    let xs = [0]
    assert xs.get(-1) == none
    assert xs.get(1) == none
    assert xs.get(0) == Some(0)
    if false { println(xs[1]) }
    assert true or xs[2] == 0
}
test "bounds" { println(read([0], -1)) }
"#,
    )
    .unwrap();
    let jit = avocet()
        .args(["test", "--error-format=ai-json"])
        .arg(&path)
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&jit.stdout).unwrap();
    assert!(!jit.status.success(), "{report}");
    assert_eq!(report["summary"]["errors"], 1, "{report}");
    let diag = &report["diagnostics"][0];
    assert_eq!(diag["code"], "E3023", "{report}");
    assert_eq!(diag["category"], "index_out_of_bounds");
    assert_eq!(diag["spans"][0]["line"], 2);
    assert_eq!(diag["spans"][0]["col_start"], 14);
    assert!(
        diag["message"]
            .as_str()
            .unwrap()
            .contains("index=-1, len=1")
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unused_nested_read_traps_before_column_side_effect() {
    let dir = scratch("list_bounds_order");
    let path = dir.join("order.avo");
    fs::write(
        &path,
        r#"fn column() -> i64 { println(99) return 0 }
fn read(rows: [[i64]], i: i64) {
    rows[i][column()]
}
pub fn main() {
    let mut rows: [[i64]] = []
    rows.push([42])
    read(rows, 1)
}
"#,
    )
    .unwrap();
    for optimized in [false, true] {
        let bin = exe(&dir, if optimized { "release" } else { "debug" });
        if optimized {
            if release(&path, &bin).is_none() {
                continue;
            }
        } else {
            debug(&path, &bin);
        }
        let out = run(&bin);
        assert_eq!(out.status.code(), Some(101), "{}", text(&out));
        assert!(
            stdout(&out).is_empty() && text(&out).contains("E3023"),
            "{}",
            text(&out)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn list_index_write_traps_with_read_bounds_diagnostic() {
    let dir = scratch("list_bounds_write");
    let path = dir.join("write.avo");
    fs::write(
        &path,
        r#"fn value() -> i64 { println(99) return 8 }
fn read(i: i64) -> i64 {
    let mut xs = [0]
    xs[i] = value()
    return xs[0]
}
pub fn main() { println(read(1)) }
"#,
    )
    .unwrap();
    let debug_bin = exe(&dir, "debug");
    debug(&path, &debug_bin);
    let debug_out = run(&debug_bin);
    assert_eq!(debug_out.status.code(), Some(101), "{}", text(&debug_out));
    assert_eq!(stdout(&debug_out), "99\n", "{}", text(&debug_out));
    assert!(
        text(&debug_out).contains("E3023 index_out_of_bounds at 4:7 (index=1, len=1)"),
        "{}",
        text(&debug_out)
    );

    let release_bin = exe(&dir, "release");
    if let Some(build) = release(&path, &release_bin) {
        assert_eq!(llvm_fns(&build), (3, 3), "{}", text(&build));
        let out = run(&release_bin);
        assert_eq!(out.status.code(), Some(101), "{}", text(&out));
        assert_eq!(stdout(&out), "99\n", "{}", text(&out));
        assert!(
            text(&out).contains("E3023 index_out_of_bounds at 4:7 (index=1, len=1)"),
            "{}",
            text(&out)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn statically_invalid_list_index_write_is_a_compile_error() {
    let dir = scratch("list_bounds_static_write");
    let path = dir.join("write.avo");
    fs::write(&path, "pub fn main() { let mut xs = [0] xs[-1] = 8 }\n").unwrap();
    let out = avocet()
        .args(["check", "--error-format=ai-json"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", text(&out));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["summary"]["errors"], 1, "{report}");
    assert_eq!(report["diagnostics"][0]["code"], "E3023", "{report}");
    assert_eq!(
        report["diagnostics"][0]["category"], "index_out_of_bounds",
        "{report}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn jit_list_index_write_traps_with_original_site() {
    let dir = scratch("list_bounds_jit_write");
    let path = dir.join("write.avo");
    fs::write(
        &path,
        r#"fn write(i: i64) {
    let mut xs = [0]
    xs[i] = 8
}
test "out of bounds write" { write(1) }
"#,
    )
    .unwrap();
    let out = avocet()
        .args(["test", "--error-format=ai-json"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", text(&out));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["diagnostics"][0]["code"], "E3023", "{report}");
    assert_eq!(report["diagnostics"][0]["category"], "index_out_of_bounds");
    assert_eq!(report["diagnostics"][0]["spans"][0]["line"], 3);
    let _ = fs::remove_dir_all(&dir);
}

/// Runs the tests of `path` in the JIT, which all fail, and returns the code, file, line and
/// message of each diagnostic.
fn jit_failures(path: &Path) -> Vec<(String, String, u64, String)> {
    let out = avocet()
        .args(["test", "--error-format=ai-json"])
        .arg(path)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", text(&out));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut failures: Vec<_> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|diag| {
            let span = &diag["spans"][0];
            let file = Path::new(span["file"].as_str().unwrap_or_default());
            (
                diag["code"].as_str().unwrap().to_string(),
                file.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                span["line"].as_u64().unwrap_or(0),
                diag["message"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    failures.sort();
    failures
}

#[track_caller]
fn assert_failures(actual: &[(String, String, u64, String)], expected: &[(&str, &str, u64, &str)]) {
    assert_eq!(actual.len(), expected.len(), "{actual:#?}");
    for (actual, expected) in actual.iter().zip(expected) {
        assert!(
            (actual.0.as_str(), actual.1.as_str(), actual.2)
                == (expected.0, expected.1, expected.2)
                && actual.3.contains(expected.3),
            "expected {expected:?} in {actual:?}"
        );
    }
}

/// The diagnostics are made after the last test ran; each keeps the values of its own trap.
#[test]
fn each_failed_jit_test_reports_the_site_and_values_of_its_own_trap() {
    let dir = scratch("jit_traps_of_many_tests");
    let path = dir.join("many.avo");
    fs::write(
        &path,
        r#"fn read(xs: [i64], i: i64) -> i64 {
    return xs[i]
}
fn write(i: i64) {
    let mut xs = [0]
    xs[i] = 8
}
fn shift(n: i64) -> i64 {
    return 1 << n
}
fn clamp(lo: i64, hi: i64) -> i64 {
    return 5.clamp(lo, hi)
}
test "read" { println(read([0], -1)) }
test "write" { write(3) }
test "shift" { println(shift(64)) }
test "clamp" { println(clamp(9, 2)) }
test "passes" { assert read([7], 0) == 7 }
test "read again" { println(read([0, 1], 2)) }
test "shift again" { println(shift(70)) }
test "clamp again" { println(clamp(4, 3)) }
test "passes last" { assert shift(1) == 2 }
"#,
    )
    .unwrap();
    assert_failures(
        &jit_failures(&path),
        &[
            ("E3023", "many.avo", 2, "index=-1, len=1"),
            ("E3023", "many.avo", 2, "index=2, len=2"),
            ("E3023", "many.avo", 6, "index=3, len=1"),
            ("E3024", "many.avo", 9, "shift count 64"),
            ("E3024", "many.avo", 9, "shift count 70"),
            ("E3025", "many.avo", 12, "lo=4 (i64), hi=3"),
            ("E3025", "many.avo", 12, "lo=9 (i64), hi=2"),
        ],
    );
    let _ = fs::remove_dir_all(&dir);
}

/// A task traps on a worker thread, and the thread that waits for it continues the trap.
#[test]
fn jit_traps_of_tasks_keep_their_site_and_values() {
    let dir = scratch("jit_traps_of_tasks");
    let path = dir.join("tasks.avo");
    fs::write(
        &path,
        r#"fn read(xs: [i64], i: i64) -> i64 {
    return xs[i]
}
fn shift(n: i64) -> i64 {
    return 1 << n
}
fn clamp(lo: i64, hi: i64) -> i64 {
    return 5.clamp(lo, hi)
}
async fn read_in_task(i: i64) -> i64 {
    return await task.scope(|s| async {
        let t = s.spawn(|| async { return read([1, 2], i) })
        return await t
    })
}
async fn shift_in_task(n: i64) -> i64 {
    return await task.scope(|s| async {
        let t = s.spawn(|| async { return shift(n) })
        return await t
    })
}
async fn clamp_in_nested_task(lo: i64) -> i64 {
    return await task.scope(|s| async {
        let t = s.spawn(|| async {
            return await task.scope(|inner| async {
                let u = inner.spawn(|| async { return clamp(lo, 2) })
                return await u
            })
        })
        return await t
    })
}
test "read" { println(await read_in_task(5)) }
test "shift" { println(await shift_in_task(65)) }
test "clamp" { println(await clamp_in_nested_task(9)) }
test "read again" { println(await read_in_task(6)) }
"#,
    )
    .unwrap();
    assert_failures(
        &jit_failures(&path),
        &[
            ("E3023", "tasks.avo", 2, "index=5, len=2"),
            ("E3023", "tasks.avo", 2, "index=6, len=2"),
            ("E3024", "tasks.avo", 5, "shift count 65"),
            ("E3025", "tasks.avo", 8, "lo=9 (i64), hi=2"),
        ],
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn jit_traps_in_an_imported_module_keep_their_site_and_values() {
    let dir = scratch("jit_traps_of_modules");
    fs::write(
        dir.join("lib.avo"),
        r#"pub fn read(xs: [i64], i: i64) -> i64 {
    return xs[i]
}
pub fn shift(n: i64) -> i64 {
    return 1 << n
}
"#,
    )
    .unwrap();
    let path = dir.join("main.avo");
    fs::write(
        &path,
        r#"use lib

fn local(xs: [i64], i: i64) -> i64 {

    return xs[i]
}
test "lib read" { println(lib.read([0], 4)) }
test "local read" { println(local([0, 1], 3)) }
test "lib shift" { println(lib.shift(66)) }
"#,
    )
    .unwrap();
    assert_failures(
        &jit_failures(&path),
        &[
            ("E3023", "lib.avo", 2, "index=4, len=1"),
            ("E3023", "main.avo", 5, "index=3, len=2"),
            ("E3024", "lib.avo", 5, "shift count 66"),
        ],
    );
    let _ = fs::remove_dir_all(&dir);
}
