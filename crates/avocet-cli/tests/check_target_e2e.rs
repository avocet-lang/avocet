//! End-to-end tests for `avocet check --target <TRIPLE>` (TOOL-4).
//!
//! Verifies:
//! 1. Valid WASM programs pass `avocet check --target wasm32-wasip2` (human & AI-JSON),
//!    preserve warnings (such as `W4025`), and write no `.wasm`/`.wit` files.
//! 2. Span-level `wasm_target_diagnostics` (List mutation, function
//!    values/closures) emit the same `E4017` code and source span as
//!    `avocet build --target=wasm32-wasip2`.
//! 3. Lowering-level WASI/WASM gaps (`std.env.args`, `std.process.run`, `std.fs.read_text_async`,
//!    `std.json.encode`, `f64`/`u64` print, WIT name collisions) are caught
//!    by `avocet check --target wasm32-wasip2` with target-specific diagnostics (human & AI-JSON) anchored to the
//!    offending function's line, while default native `avocet check` continues to accept them.
//! 4. Workspaces (clean WASM workspace, multi-member workspace with a WASM-incompatible member,
//!    and native cross-target `[native.<os>]` selection) and invalid target triples (exit code 2).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

static SEQ: AtomicU64 = AtomicU64::new(1);

struct TestTempDir(PathBuf);

impl TestTempDir {
    fn new(name: &str) -> Self {
        loop {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("avocet_check_target_{name}_{pid}_{nonce}_{seq}"));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create temp dir {}: {error}", path.display()),
            }
        }
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&path, content).expect("write fixture");
        path
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn avocet_bin() -> &'static str {
    env!("CARGO_BIN_EXE_avocet")
}

fn run_avocet(args: &[&str]) -> Output {
    Command::new(avocet_bin())
        .args(args)
        .output()
        .expect("spawn avocet")
}

fn parse_json(output: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout).unwrap_or_else(|err| {
        panic!(
            "expected valid AI-JSON on stdout ({err}); status={:?}\nstdout:\n{stdout}\nstderr:\n{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn diag_codes(report: &Value) -> Vec<&str> {
    report["diagnostics"]
        .as_array()
        .expect("diagnostics array")
        .iter()
        .filter_map(|d| d["code"].as_str())
        .collect()
}

fn primary_span(diag: &Value) -> (&str, u64, u64) {
    let span = diag["spans"]
        .as_array()
        .expect("spans array")
        .iter()
        .find(|s| s["role"].as_str() == Some("primary"))
        .expect("primary span");
    (
        span["file"].as_str().unwrap_or(""),
        span["line"].as_u64().expect("line"),
        span["col_start"].as_u64().expect("col_start"),
    )
}

#[test]
fn valid_wasm_file_passes_check_target_preserves_warnings_and_writes_no_artifacts() {
    let dir = TestTempDir::new("valid_wasm");
    let file = dir.write(
        "ok.avo",
        r#"@deprecated(since: "0.1.0", note: "use add2")
fn legacy(a: i64) -> i64 {
    return a + 1
}

pub fn add2(a: i64, b: i64) -> i64 {
    return a + b
}

pub fn main() {
    println("{legacy(41)}")
}
"#,
    );
    let file_str = file.to_str().unwrap();

    for target in ["wasm32-wasip2", "wasm32-wasi", "wasm"] {
        let out = run_avocet(&[
            "check",
            "--target",
            target,
            "--error-format",
            "ai-json",
            file_str,
        ]);
        assert!(
            out.status.success(),
            "check --target {target} should succeed: stdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let report = parse_json(&out);
        assert_eq!(report["status"].as_str(), Some("ok"));
        assert!(
            diag_codes(&report).contains(&"W4025"),
            "expected W4025 warning to be preserved under --target {target}: {report}"
        );
    }

    let human = run_avocet(&["check", "--target=wasm32-wasip2", file_str]);
    assert!(human.status.success());
    let human_stdout = String::from_utf8_lossy(&human.stdout);
    assert!(
        human_stdout.contains("W4025"),
        "expected W4025 in human output: {human_stdout}"
    );

    // `check --target wasm32-wasip2` must not emit .wasm or .wit files.
    let entries: Vec<String> = fs::read_dir(dir.path())
        .expect("read dir")
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        vec!["ok.avo".to_string()],
        "check --target must not write build artifacts"
    );
}

#[test]
fn span_level_wasm_diagnostics_match_build_in_check_target() {
    let cases = [
        (
            "list_pop",
            r#"pub fn main() {
    let mut xs = [1, 2, 3]
    let _ = xs.pop()
}
"#,
        ),
        (
            "list_clear_of_map_value",
            r#"pub fn main() {
    let m: {i64: [i64]} = {1: [10]}
    let mut xs = m[1]
    xs.clear()
}
"#,
        ),
        (
            "closure_value",
            r#"pub fn main() {
    let f = |x: i64| x + 1
    println("{f(41)}")
}
"#,
        ),
    ];

    for (name, src) in cases {
        let dir = TestTempDir::new(name);
        let file = dir.write(&format!("{name}.avo"), src);
        let file_str = file.to_str().unwrap();

        // Native check still accepts all of these.
        let native_out = run_avocet(&["check", "--error-format", "ai-json", file_str]);
        assert!(
            native_out.status.success(),
            "native check should pass for {name}: {}",
            String::from_utf8_lossy(&native_out.stdout)
        );

        let check_out = run_avocet(&[
            "check",
            "--target",
            "wasm32-wasip2",
            "--error-format",
            "ai-json",
            file_str,
        ]);
        let build_out = run_avocet(&[
            "build",
            "--target",
            "wasm32-wasip2",
            "--error-format",
            "ai-json",
            file_str,
        ]);
        assert_eq!(
            check_out.status.code(),
            Some(1),
            "check exit code for {name}"
        );
        assert_eq!(
            build_out.status.code(),
            Some(1),
            "build exit code for {name}"
        );

        let check_json = parse_json(&check_out);
        let build_json = parse_json(&build_out);
        assert_eq!(check_json["status"].as_str(), Some("error"));
        assert_eq!(build_json["status"].as_str(), Some("error"));

        let check_diags = check_json["diagnostics"].as_array().unwrap();
        let build_diags = build_json["diagnostics"].as_array().unwrap();
        assert_eq!(
            check_diags.len(),
            build_diags.len(),
            "diag count for {name}"
        );
        for (c, b) in check_diags.iter().zip(build_diags.iter()) {
            assert_eq!(c["code"], "E4017", "code for {name}");
            assert_eq!(c["code"], b["code"], "code parity for {name}");
            assert_eq!(c["message"], b["message"], "message parity for {name}");
            assert_eq!(
                primary_span(c),
                primary_span(b),
                "primary span parity for {name}"
            );
        }
    }
}

#[test]
fn wasm_check_accepts_defer_in_impl_method() {
    let dir = TestTempDir::new("impl_method_defer");
    let file = dir.write(
        "impl_method_defer.avo",
        r#"struct Counter { n: i64 }
impl Counter {
    fn bump(self) -> i64 {
        defer println("done")
        return self.n + 1
    }
}

pub fn main() {
    let c = Counter { n: 1 }
    println(c.bump())
}
"#,
    );
    let output = run_avocet(&["check", "--target", "wasm32-wasip2", file.to_str().unwrap()]);
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn wasm_check_accepts_wasm1_stage1_features() {
    let dir = TestTempDir::new("wasm1_stage1");
    let file = dir.write(
        "stage1.avo",
        r#"const GLOBAL_BASE: i64 = 10
const POS_INF: f64 = 1.0 / 0.0

trait Scale {
    fn scale(mut self, factor: i64) -> i64
}

struct Val { n: i64 }

impl Scale for Val {
    fn scale(mut self, factor: i64) -> i64 {
        self.n *= factor
        return self.n
    }
}

fn apply<T: Scale>(x: mut T, factor: i64) -> i64 {
    return x.scale(factor)
}

fn parse_and_scale(raw: str) -> i64? {
    defer println("exit")
    const LOCAL_BONUS: i64 = 2
    let n = raw.parse_int()?
    let mut v = Val { n: n + GLOBAL_BASE + LOCAL_BONUS }
    return Some(apply(v, 3))
}

pub fn main() {
    let padded = "42".pad_left(4, "0").pad_right(6, ".")
    let is_inf = match "inf".parse_float() {
        Some(f) => f == POS_INF,
        none => false,
    }
    println("{padded}:{is_inf}:{parse_and_scale("5") ?? -1}")
}
"#,
    );
    let file_str = file.to_str().unwrap();
    let json_out = run_avocet(&[
        "check",
        "--target",
        "wasm32-wasip2",
        "--error-format",
        "ai-json",
        file_str,
    ]);
    assert!(
        json_out.status.success(),
        "check --target wasm32-wasip2 should accept WASM-1 Stage 1 features: stdout={}\nstderr={}",
        String::from_utf8_lossy(&json_out.stdout),
        String::from_utf8_lossy(&json_out.stderr)
    );
    assert_eq!(parse_json(&json_out)["status"].as_str(), Some("ok"));
}

#[test]
fn wasm_checks_concrete_generic_instances_only() {
    let dir = TestTempDir::new("generic_template_target");
    let template = "fn shows_float<T>(value: T) -> i64 {\n    println(1.5)\n    return 1\n}\n";
    let unused = dir.write(
        "unused.avo",
        &format!("{template}pub fn main() {{ println(1) }}\n"),
    );
    let unused_check = run_avocet(&[
        "check",
        "--target",
        "wasm32-wasip2",
        unused.to_str().unwrap(),
    ]);
    assert!(unused_check.status.success(), "{unused_check:?}");
    let used = dir.write(
        "used.avo",
        &format!("{template}pub fn main() {{ println(shows_float(1)) }}\n"),
    );
    let used_check = run_avocet(&["check", "--target", "wasm32-wasip2", used.to_str().unwrap()]);
    assert!(!used_check.status.success(), "{used_check:?}");
    assert!(
        String::from_utf8_lossy(&used_check.stdout).contains("E4017"),
        "{used_check:?}"
    );

    let template = "use std.env\nfn uses_env<T>(value: T) -> i64 { return std.env.args().len }\n";
    let unused = dir.write(
        "unused_env.avo",
        &format!("{template}pub fn main() {{ println(1) }}\n"),
    );
    let unused_check = run_avocet(&[
        "check",
        "--target",
        "wasm32-wasip2",
        unused.to_str().unwrap(),
    ]);
    assert!(unused_check.status.success(), "{unused_check:?}");
    let used = dir.write(
        "used_env.avo",
        &format!("{template}pub fn main() {{ println(uses_env(1)) }}\n"),
    );
    let used_check = run_avocet(&["check", "--target", "wasm32-wasip2", used.to_str().unwrap()]);
    assert!(!used_check.status.success(), "{used_check:?}");
    assert!(
        String::from_utf8_lossy(&used_check.stdout).contains("E4017"),
        "{used_check:?}"
    );
}

#[test]
fn lowering_and_wasi_gaps_fail_pre_build_with_e4017_and_function_spans() {
    struct Case {
        name: &'static str,
        src: &'static str,
        expected_line: u64,
        expected_substr: &'static str,
    }

    let cases = [
        Case {
            name: "std_env_args",
            src: r#"use std.env

fn read_args() -> i64 {
    let args = std.env.args()
    return args.len
}

pub fn main() {
    println("{read_args()}")
}
"#,
            expected_line: 3,
            expected_substr: "std.env.args",
        },
        Case {
            name: "std_process_run",
            src: r#"use std.process

pub async fn invoke() {
    let _ = await std.process.run("program", [], none, 1000, 1024)
}

pub fn main() {
    println("ok")
}
"#,
            expected_line: 3,
            expected_substr: "std.process.run",
        },
        Case {
            name: "std_fs_async",
            src: r#"use std.fs

async fn load() -> i64 {
    let _ = await std.fs.read_text_async("missing.txt")
    return 0
}

pub fn main() {
    println("ok")
}
"#,
            expected_line: 3,
            expected_substr: "std.fs.read_text_async",
        },
        Case {
            name: "std_json_encode",
            src: r#"use std.json

fn encode_num() -> str {
    return std.json.encode(42)
}

pub fn main() {
    println(encode_num())
}
"#,
            expected_line: 3,
            expected_substr: "std.json.encode",
        },
        Case {
            name: "f64_print",
            src: r#"fn show_float() {
    let x: f64 = 1.5
    println("{x}")
}

pub fn main() {
    show_float()
}
"#,
            expected_line: 1,
            expected_substr: "show_float",
        },
    ];

    for case in cases {
        let dir = TestTempDir::new(case.name);
        let file = dir.write(&format!("{}.avo", case.name), case.src);
        let file_str = file.to_str().unwrap();

        // Native check must still pass without error.
        let native_out = run_avocet(&["check", "--error-format", "ai-json", file_str]);
        assert!(
            native_out.status.success(),
            "native check should pass for {}: stdout={}\nstderr={}",
            case.name,
            String::from_utf8_lossy(&native_out.stdout),
            String::from_utf8_lossy(&native_out.stderr)
        );

        // WASM check must fail with E4017 in both human and AI-JSON formats.
        let json_out = run_avocet(&[
            "check",
            "--target",
            "wasm32-wasip2",
            "--error-format",
            "ai-json",
            file_str,
        ]);
        assert_eq!(
            json_out.status.code(),
            Some(1),
            "expected exit 1 for {} under wasm32-wasip2; stdout={}\nstderr={}",
            case.name,
            String::from_utf8_lossy(&json_out.stdout),
            String::from_utf8_lossy(&json_out.stderr)
        );
        let report = parse_json(&json_out);
        assert_eq!(report["status"].as_str(), Some("error"));
        let diags = report["diagnostics"].as_array().unwrap();
        assert!(!diags.is_empty(), "expected diagnostics for {}", case.name);
        assert!(
            diags.iter().all(|d| d["code"].as_str() == Some("E4017")),
            "expected all diagnostics to be E4017 for {}: {report}",
            case.name
        );
        let first = &diags[0];
        let msg = first["message"].as_str().unwrap_or("");
        assert!(
            msg.contains(case.expected_substr),
            "expected '{}' in message for {}, got: {msg}",
            case.expected_substr,
            case.name
        );
        let (_, line, _) = primary_span(first);
        assert_eq!(
            line, case.expected_line,
            "expected diagnostic anchored to function line {} for {}, got line {} (diag: {first})",
            case.expected_line, case.name, line
        );

        let human_out = run_avocet(&["check", "--target=wasm32-wasip2", file_str]);
        assert_eq!(human_out.status.code(), Some(1));
        let human_stdout = String::from_utf8_lossy(&human_out.stdout);
        assert!(
            human_stdout.contains("E4017") && human_stdout.contains(case.expected_substr),
            "human output for {} missing E4017 or '{}':\n{human_stdout}",
            case.name,
            case.expected_substr
        );
    }
}

#[test]
fn wit_duplicate_export_conflict_is_reported_by_check_target_wasm() {
    let dir = TestTempDir::new("wit_conflict");
    let file = dir.write(
        "wit_dup.avo",
        r#"pub struct Part {
    a: i64,
}

pub fn part(n: i64) -> Part {
    return Part { a: n }
}

pub fn main() {
    println("{part(1).a}")
}
"#,
    );
    let file_str = file.to_str().unwrap();

    assert!(run_avocet(&["check", file_str]).status.success());

    let out = run_avocet(&[
        "check",
        "--target",
        "wasm32-wasip2",
        "--error-format",
        "ai-json",
        file_str,
    ]);
    assert_eq!(out.status.code(), Some(1));
    let report = parse_json(&out);
    assert_eq!(report["status"].as_str(), Some("error"));
    assert!(diag_codes(&report).contains(&"E4027"));
    let joined: String = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["message"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains("WIT name") && joined.contains("part"),
        "expected WIT duplicate error details, got:\n{joined}"
    );
}

#[test]
fn workspace_check_target_wasm_and_native_cross_targets() {
    // 1. Clean WASM workspace passes `check --target wasm32-wasip2`.
    let clean_ws = TestTempDir::new("ws_clean_wasm");
    let clean_manifest = clean_ws.write(
        "Avocet.toml",
        r#"[package]
name = "wasm_app"
version = "0.1.0"
"#,
    );
    clean_ws.write(
        "src/main.avo",
        r#"pub fn add(a: i64, b: i64) -> i64 {
    return a + b
}

pub fn main() {
    println("{add(2, 3)}")
}
"#,
    );
    let clean_out = run_avocet(&[
        "check",
        "--manifest-path",
        clean_manifest.to_str().unwrap(),
        "--target",
        "wasm32-wasip2",
        "--error-format",
        "ai-json",
    ]);
    assert!(
        clean_out.status.success(),
        "clean WASM workspace should pass: stdout={}\nstderr={}",
        String::from_utf8_lossy(&clean_out.stdout),
        String::from_utf8_lossy(&clean_out.stderr)
    );
    assert_eq!(parse_json(&clean_out)["status"].as_str(), Some("ok"));

    // 2. Multi-member workspace catches WASI-incompatible member under `--target wasm32-wasip2`.
    let multi_ws = TestTempDir::new("ws_multi_wasm");
    let multi_manifest = multi_ws.write(
        "Avocet.toml",
        r#"[workspace]
members = ["app", "cli_helper"]
"#,
    );
    multi_ws.write(
        "app/Avocet.toml",
        r#"[package]
name = "app"
version = "0.1.0"
"#,
    );
    multi_ws.write(
        "app/src/main.avo",
        r#"pub fn main() {
    println("ok")
}
"#,
    );
    multi_ws.write(
        "cli_helper/Avocet.toml",
        r#"[package]
name = "cli_helper"
version = "0.1.0"
"#,
    );
    multi_ws.write(
        "cli_helper/src/lib.avo",
        r#"use std.env

pub fn arg_count() -> i64 {
    return std.env.args().len
}
"#,
    );

    // Native check passes on the multi-member workspace.
    let native_ws_out = run_avocet(&[
        "check",
        "--manifest-path",
        multi_manifest.to_str().unwrap(),
        "--error-format",
        "ai-json",
    ]);
    assert!(
        native_ws_out.status.success(),
        "native workspace check should pass: {}",
        String::from_utf8_lossy(&native_ws_out.stdout)
    );

    // WASM check reports E4017 anchored to cli_helper/src/lib.avo line 3.
    let wasm_ws_out = run_avocet(&[
        "check",
        "--manifest-path",
        multi_manifest.to_str().unwrap(),
        "--target",
        "wasm32-wasip2",
        "--error-format",
        "ai-json",
    ]);
    assert_eq!(wasm_ws_out.status.code(), Some(1));
    let report = parse_json(&wasm_ws_out);
    assert_eq!(report["status"].as_str(), Some("error"));
    let diags = report["diagnostics"].as_array().unwrap();
    assert_eq!(diags.len(), 1, "expected 1 diagnostic: {report}");
    assert_eq!(diags[0]["code"].as_str(), Some("E4017"));
    let (file, line, _) = primary_span(&diags[0]);
    assert!(
        file.ends_with("lib.avo"),
        "expected error in cli_helper/src/lib.avo, got: {file}"
    );
    assert_eq!(line, 3);

    // 3. Native cross-targets select the target OS's `[native.<os>]` include-dirs table.
    let native_ws = TestTempDir::new("ws_native_platform");
    let native_manifest = native_ws.write(
        "Avocet.toml",
        r#"[package]
name = "c_check"
version = "0.1.0"

[native.windows]
include-dirs = ["inc_win"]

[native.macos]
include-dirs = ["inc_mac"]
"#,
    );
    native_ws.write("inc_win/plat_only.h", "int plat_val(void);\n");
    native_ws.write("inc_mac/other.h", "int other_val(void);\n");
    native_ws.write(
        "src/main.avo",
        r#"use c "plat_only.h"

pub fn main() {
    let _ = plat_only.plat_val()
}
"#,
    );
    let win_out = run_avocet(&[
        "check",
        "--manifest-path",
        native_manifest.to_str().unwrap(),
        "--target",
        "x86_64-pc-windows-msvc",
        "--error-format",
        "ai-json",
    ]);
    assert!(
        win_out.status.success(),
        "check --target x86_64-pc-windows-msvc should pick [native.windows]: stdout={}\nstderr={}",
        String::from_utf8_lossy(&win_out.stdout),
        String::from_utf8_lossy(&win_out.stderr)
    );
    let mac_out = run_avocet(&[
        "check",
        "--manifest-path",
        native_manifest.to_str().unwrap(),
        "--target",
        "aarch64-apple-darwin",
        "--error-format",
        "ai-json",
    ]);
    assert_eq!(
        mac_out.status.code(),
        Some(1),
        "check --target aarch64-apple-darwin should use [native.macos] (missing header)"
    );
    // 4. Single-file `use c` passes native check with `-I` and fails under `--target wasm32-wasip2`.
    let c_dir = TestTempDir::new("c_ffi_wasm");
    c_dir.write("inc/demo.h", "int demo_val(void);\n");
    let c_file = c_dir.write(
        "c_demo.avo",
        r#"use c "demo.h"

fn call_c() -> i32 {
    return demo.demo_val()
}

pub fn main() {
    println("{call_c()}")
}
"#,
    );
    let inc_dir = c_dir.path().join("inc");
    let c_native = run_avocet(&[
        "check",
        "-I",
        inc_dir.to_str().unwrap(),
        c_file.to_str().unwrap(),
    ]);
    assert!(
        c_native.status.success(),
        "native check with -I should pass: stdout={}\nstderr={}",
        String::from_utf8_lossy(&c_native.stdout),
        String::from_utf8_lossy(&c_native.stderr)
    );
    let c_wasm = run_avocet(&[
        "check",
        "--target",
        "wasm32-wasip2",
        "--error-format",
        "ai-json",
        "-I",
        inc_dir.to_str().unwrap(),
        c_file.to_str().unwrap(),
    ]);
    assert_eq!(c_wasm.status.code(), Some(1));
    let c_report = parse_json(&c_wasm);
    assert_eq!(c_report["status"].as_str(), Some("error"));
    assert!(
        diag_codes(&c_report).contains(&"E4017"),
        "expected E4017 for C FFI under wasm32-wasip2: {c_report}"
    );
}

#[test]
fn native_target_triples_and_invalid_target_error() {
    let dir = TestTempDir::new("native_triples");
    let file = dir.write(
        "native_ok.avo",
        r#"use std.env

pub fn main() {
    let m: {i64: i64} = {1: 2}
    println("{std.env.args().len + m.len}")
}
"#,
    );
    let file_str = file.to_str().unwrap();

    for triple in [
        "host",
        "native",
        "x86_64-unknown-linux-gnu",
        "x86_64-pc-windows-msvc",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
        "riscv64gc-unknown-linux-gnu",
    ] {
        let out = run_avocet(&["check", "--target", triple, file_str]);
        assert!(
            out.status.success(),
            "check --target {triple} should succeed on native-only code: stdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    for fmt in ["human", "ai-json"] {
        let bad = run_avocet(&[
            "check",
            "--target",
            "bogus-unknown-triple",
            "--error-format",
            fmt,
            file_str,
        ]);
        assert_eq!(
            bad.status.code(),
            Some(2),
            "invalid target exit code ({fmt})"
        );
        let stderr = String::from_utf8_lossy(&bad.stderr);
        assert!(
            stderr.contains("unsupported target 'bogus-unknown-triple'"),
            "unexpected stderr ({fmt}): {stderr}"
        );
    }
}

#[test]
fn wit_collision_reports_both_source_declarations_for_check_and_build() {
    let dir = TestTempDir::new("wit_collision_policy");
    let file = dir.write("collision.avo", "pub struct Part { a: i64 }\npub fn part(n: i64) -> Part { return Part { a: n } }\npub fn main() {}\n");
    let file = file.to_str().unwrap();
    let mut reports = Vec::new();
    for cmd in ["check", "build"] {
        let out = run_avocet(&[
            cmd,
            "--target",
            "wasm32-wasip2",
            "--error-format",
            "ai-json",
            file,
        ]);
        assert_eq!(
            out.status.code(),
            Some(1),
            "{cmd}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let report = parse_json(&out);
        let diagnostics = report["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 1, "{report}");
        let d = &diagnostics[0];
        assert_eq!(d["code"], "E4027");
        assert!(d["message"].as_str().unwrap().contains("part"));
        let spans = d["spans"].as_array().unwrap();
        assert_eq!(spans.len(), 2);
        assert!(spans.iter().any(|s| s["line"] == 1));
        assert!(spans.iter().any(|s| s["line"] == 2));
        assert!(
            d["patches"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["title"].as_str().unwrap().contains("Rename"))
        );
        reports.push(report);
    }
    assert_eq!(reports[0], reports[1]);
}

#[test]
fn wit_collision_matrix_and_multiple_errors() {
    let cases = [
        (
            "type_function",
            "pub struct Part { a: i64 }\npub fn part() {}\n",
            "part",
        ),
        (
            "functions",
            "pub fn get_part() {}\npub fn getPart() {}\n",
            "get-part",
        ),
        (
            "types",
            "pub struct PartA { a: i64 }\npub struct Part_a { a: i64 }\n",
            "part-a",
        ),
        (
            "payload",
            "pub enum Step { Turn { by: i64 } }\npub struct StepTurnPayload { a: i64 }\n",
            "step-turn-payload",
        ),
        ("fields", "pub struct Row { ab_c: i64, abC: i64 }\n", "ab-c"),
        ("variants", "pub enum Step { AbC, Ab_c }\n", "ab-c"),
        ("parameters", "pub fn f(ab_c: i64, abC: i64) {}\n", "ab-c"),
        (
            "payload_fields",
            "pub enum Choice { Named { ab_c: i64, abC: i64 } }\n",
            "ab-c",
        ),
        (
            "method_self",
            "pub struct Widget { n: i64 }\nimpl Widget { pub fn get(self, self_val: i64) -> i64 { return self_val } }\n",
            "self-val",
        ),
        (
            "method_function",
            "pub struct Widget { n: i64 }\nimpl Widget { pub fn get(self) -> i64 { return self.n } }\npub fn widget_get() {}\n",
            "widget-get",
        ),
        (
            "generic_instance",
            "pub fn item<T>(v: T) -> T { return v }\npub fn item_i64(v: i64) -> i64 { return v }\nfn call() -> i64 { return item(1) }\n",
            "item-i64",
        ),
        (
            "keyword",
            "pub fn result() {}\npub fn Result() {}\n",
            "%result",
        ),
    ];
    for (name, src, wit) in cases {
        let dir = TestTempDir::new(name);
        let file = dir.write("case.avo", &format!("{src}pub fn main() {{}}\n"));
        let file = file.to_str().unwrap();
        let mut reports = Vec::new();
        for cmd in ["check", "build"] {
            let out = run_avocet(&[
                cmd,
                "--target=wasm32-wasip2",
                "--error-format=ai-json",
                file,
            ]);
            assert_eq!(
                out.status.code(),
                Some(1),
                "{name} {cmd}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let report = parse_json(&out);
            let d = &report["diagnostics"][0];
            assert_eq!(d["code"], "E4027", "{name}: {report}");
            assert!(
                d["message"].as_str().unwrap().contains(wit),
                "{name}: {report}"
            );
            assert_eq!(d["spans"].as_array().unwrap().len(), 2, "{name}: {report}");
            reports.push(report);
        }
        assert_eq!(reports[0], reports[1], "{name}");
        if name == "generic_instance" {
            let d = &reports[0]["diagnostics"][0];
            assert!(d["message"].as_str().unwrap().contains("'item'"), "{d}");
            assert!(
                d["spans"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|s| s["line"] == 1 && s["label"] == "'item'"),
                "{d}"
            );
        }
        let human = run_avocet(&["check", "--target=wasm32-wasip2", file]);
        let printed = String::from_utf8_lossy(&human.stdout);
        assert!(
            printed.contains("E4027") && printed.contains(wit) && printed.contains("Rename"),
            "{name}: {printed}"
        );
        assert!(
            run_avocet(&["check", file]).status.success(),
            "native {name}"
        );
    }
    let dir = TestTempDir::new("multiple_wit");
    let file = dir.write("multi.avo", "pub struct Row { ab_c: i64, abC: i64 }\npub fn get_part() {}\npub fn getPart() {}\npub fn main() {}\n");
    let file = file.to_str().unwrap();
    let args = [
        "check",
        "--target=wasm32-wasip2",
        "--error-format=ai-json",
        file,
    ];
    let a = parse_json(&run_avocet(&args));
    let b = parse_json(&run_avocet(&args));
    assert_eq!(a, b);
    assert_eq!(diag_codes(&a), vec!["E4027", "E4027"]);
}

#[test]
fn wit_builtin_origin_uses_stdlib_file() {
    let dir = TestTempDir::new("wit_builtin");
    let file = dir.write("builtin.avo", "use std.io\npub struct StdIoError { a: i64 }\npub fn read() -> Result<str?, io.IoError> { return io.read_line() }\npub fn main() {}\n");
    let file = file.to_str().unwrap();
    let args = [
        "check",
        "--target=wasm32-wasip2",
        "--error-format=ai-json",
        file,
    ];
    let report = parse_json(&run_avocet(&args));
    let d = &report["diagnostics"][0];
    assert_eq!(d["code"], "E4027", "{report}");
    let spans = d["spans"].as_array().unwrap();
    assert!(
        spans
            .iter()
            .any(|s| s["file"].as_str().unwrap().ends_with("stdlib/std/io.avo") && s["line"] == 2),
        "{report}"
    );
    assert!(
        spans
            .iter()
            .any(|s| s["file"].as_str().unwrap().ends_with("builtin.avo") && s["line"] == 2),
        "{report}"
    );
}

#[test]
fn wit_collision_does_not_affect_native_run_and_build() {
    let dir = TestTempDir::new("wit_native");
    let file = dir.write("native.avo", "pub struct Part { a: i64 }\npub fn part(n: i64) -> Part { return Part { a: n } }\npub fn main() { println(part(1).a) }\n");
    let file = file.to_str().unwrap();
    for cmd in ["check", "run", "build"] {
        let out = run_avocet(&[cmd, file]);
        assert!(
            out.status.success(),
            "{cmd}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if cmd == "run" {
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "1");
        }
    }
}

#[test]
fn wit_unexported_workspace_module_does_not_report_collisions() {
    let dir = TestTempDir::new("wit_workspace");
    let manifest = dir.write("Avocet.toml", "[workspace]\nmembers = [\"app\", \"geo\"]\n");
    dir.write(
        "geo/Avocet.toml",
        "[package]\nname = \"geo\"\nversion = \"0.1.0\"\n",
    );
    dir.write(
        "geo/src/lib.avo",
        "pub fn get_part() -> i64 { return 1 }\npub fn getPart() -> i64 { return 2 }\n",
    );
    dir.write("app/Avocet.toml", "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\ngeo = { path = \"../geo\" }\n");
    dir.write("app/src/main.avo", "use geo\npub fn main() {}\n");
    let manifest = manifest.to_str().unwrap();
    for cmd in ["check", "build"] {
        let out = run_avocet(&[
            cmd,
            "--manifest-path",
            manifest,
            "--target=wasm32-wasip2",
            "--error-format=ai-json",
        ]);
        assert!(
            out.status.success(),
            "{cmd}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!diag_codes(&parse_json(&out)).contains(&"E4027"));
    }
    dir.write(
        "geo/src/lib.avo",
        "use std.env\npub fn argc() -> i64 { return std.env.args().len }\n",
    );
    dir.write("app/src/main.avo", "use std.io\npub struct StdIoError { a: i64 }\npub fn read() -> Result<str?, io.IoError> { return io.read_line() }\npub fn main() {}\n");
    let mut reports = Vec::new();
    for cmd in ["check", "build"] {
        let out = run_avocet(&[
            cmd,
            "--manifest-path",
            manifest,
            "--target=wasm32-wasip2",
            "--error-format=ai-json",
        ]);
        assert_eq!(
            out.status.code(),
            Some(1),
            "{cmd}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let report = parse_json(&out);
        assert_eq!(diag_codes(&report), vec!["E4027"], "{report}");
        assert!(
            report["diagnostics"][0]["spans"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["file"].as_str().unwrap().ends_with("stdlib/std/io.avo"))
        );
        reports.push(report);
    }
    assert_eq!(reports[0], reports[1]);
}
