//! End-to-end verification of compiled Avocet bodies in `stdlib/std/*.avo` (RFC-0026 stage 2).

#[path = "support/backends.rs"]
mod backends;

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use avocet_diag::SourceFile;
use avocet_hir::stdlib::{Catalog, embedded_sources, uses_std_body_in_ast};
use avocet_lsp::LspServer;
use avocet_mcp::McpServer;
use serde_json::json;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_std_bodies_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn single_file_runs_all_std_par_avocet_helpers_across_native_backends() {
    let source = r#"
use std.par

fn apply_i64(f: fn([i64]) -> i64, xs: [i64]) -> i64 {
    return f(xs)
}

pub fn main() {
    let s_i = par.sum_i64([1, 2, 3, 4, 5])
    let s_i_empty = std.par.sum_i64([])
    let s_f32 = par.sum_f32([f32(1.5), f32(2.5), f32(4.0)])
    let s_f32_empty = par.sum_f32([])
    let s_f64 = par.sum_f64([1.5, 2.5, 6.0])
    let s_f64_empty = par.sum_f64([])
    let saxpy = par.scale_add([f32(1.0), f32(2.0), f32(3.0)], [f32(10.0), f32(20.0), f32(30.0)], f32(2.0))
    let saxpy_empty = par.scale_add([], [], f32(3.0))
    let daxpy = std.par.scale_add_f64([1.0, 2.0, 3.0], [10.0, 20.0, 30.0], 3.0)
    let daxpy_empty = par.scale_add_f64([], [], 3.0)
    let d32 = par.dot_f32([f32(1.0), f32(2.0), f32(3.0)], [f32(4.0), f32(5.0), f32(6.0)])
    let d32_empty = par.dot_f32([], [])
    let d64 = std.par.dot_f64([1.0, 2.0, 3.0], [4.0, 5.0, 6.0])
    let d64_empty = par.dot_f64([], [])
    let indirect = apply_i64(par.sum_i64, [10, 20, 30])
    println("i={s_i},{s_i_empty},{indirect}")
    println("f32={s_f32},{s_f32_empty},{d32},{d32_empty}")
    println("f64={s_f64},{s_f64_empty},{d64},{d64_empty}")
    println("saxpy={saxpy[0]},{saxpy[1]},{saxpy[2]},{saxpy_empty.len}")
    println("daxpy={daxpy[0]},{daxpy[1]},{daxpy[2]},{daxpy_empty.len}")
}

test "std.par helpers run in single-file avocet test" {
    assert par.sum_i64([10, 20, 30]) == 60
    assert par.dot_f64([2.0, 3.0], [4.0, 5.0]) == 23.0
}
"#;
    let expected = "\
i=15,0,60
f32=8,0,32,0
f64=10,0,32,0
saxpy=12,24,36,0
daxpy=13,26,39,0
";
    backends::check("std_par_helpers", source, expected, None, false);

    // Also verify single-file `avocet check` and `avocet test`.
    let (dir, file) = backends::case("std_par_check_test", source);
    let (ok, text) = backends::avocet(&["check"], &file);
    assert!(ok, "avocet check failed:\n{text}");
    let (ok, text) = backends::avocet(&["test"], &file);
    assert!(ok, "avocet test failed:\n{text}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn std_par_avocet_helper_precondition_traps_across_native_backends() {
    for (name, call) in [
        (
            "scale_add_trap",
            "let _ = par.scale_add([f32(1.0), f32(2.0)], [f32(3.0)], f32(2.0))",
        ),
        (
            "scale_add_f64_trap",
            "let _ = par.scale_add_f64([1.0, 2.0], [3.0], 2.0)",
        ),
        (
            "dot_f32_trap",
            "let _ = par.dot_f32([f32(1.0)], [f32(2.0), f32(3.0)])",
        ),
        ("dot_f64_trap", "let _ = par.dot_f64([1.0], [2.0, 3.0])"),
    ] {
        let source = format!("use std.par\npub fn main() {{\n    {call}\n}}\n");
        backends::check(name, &source, "", Some("E3012"), false);
    }
}

#[test]
fn invalid_std_call_keeps_its_user_diagnostic() {
    let source = "use std.par\npub fn main() { let _ = par.dot_f64([1.0]) }\n";
    let (dir, file) = backends::case("invalid_std_call", source);
    for command in ["check", "build"] {
        let (ok, text) = backends::avocet(&[command], &file);
        assert!(!ok, "{text}");
        assert!(text.contains("error[E4003]"), "{text}");
        assert!(!text.contains("internal compiler error"), "{text}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn jit_reports_std_preconditions_at_each_users_call_site() {
    let source = "use std.par\n\ntest \"first\" {\n    let _ = par.dot_f64([1.0], [2.0, 3.0])\n}\n\ntest \"second\" {\n    let _ = par.dot_f64([1.0], [2.0])\n    let _ = par.dot_f64([1.0, 2.0], [3.0])\n}\n";
    let (dir, file) = backends::case("std_precondition_locations", source);
    let (ok, text) = backends::avocet(&["test"], &file);
    assert!(!ok, "{text}");
    assert_eq!(text.matches("error[E3012]").count(), 2, "{text}");
    assert!(text.contains("case.avo:4:13"), "{text}");
    assert!(text.contains("case.avo:9:13"), "{text}");
    assert_eq!(text.matches("stdlib/std/par.avo:49:5").count(), 2, "{text}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn jit_reports_std_preconditions_in_the_calling_workspace_module() {
    let dir = scratch("jit_workspace_location");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/math_ext.avo"),
        "use std.par\n\npub fn fail() {\n    let _ = par.dot_f64([1.0], [2.0, 3.0])\n}\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/main.avo"),
        "use math_ext\n\ntest \"location\" {\n    math_ext.fail()\n}\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(["test", "--manifest-path"])
        .arg(dir.join("Avocet.toml"))
        .output()
        .unwrap();
    let (_, text) = backends::text(&output);
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("error[E3012]"), "{text}");
    assert!(text.contains("math_ext.avo:4:13"), "{text}");
    assert!(text.contains("stdlib/std/par.avo:49:5"), "{text}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn jit_reports_std_function_value_location() {
    let source = "use std.par\nfn unrelated() -> i64 { return 5 }\nfn apply(f: fn([f64], [f64]) -> f64) -> f64 {\n    let _ = unrelated()\n    return f([1.0], [2.0, 3.0])\n}\ntest \"indirect\" {\n    let _ = apply(par.dot_f64)\n}\n";
    let (dir, file) = backends::case("std_indirect_location", source);
    let (ok, text) = backends::avocet(&["test"], &file);
    assert!(!ok, "{text}");
    assert!(text.contains("error[E3012]"), "{text}");
    assert!(text.contains("case.avo:8:19"), "{text}");
    assert!(text.contains("stdlib/std/par.avo:49:5"), "{text}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn workspace_package_calls_std_par_avocet_helpers_across_check_test_build_and_run() {
    let dir = scratch("workspace");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/math_ext.avo"),
        "use std.par\n\npub fn weighted_sum(xs: [f64], ys: [f64], alpha: f64) -> f64 {\n    let combined = par.scale_add_f64(xs, ys, alpha)\n    return par.sum_f64(combined)\n}\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/main.avo"),
        "use math_ext\nuse std.par\n\npub fn main() {\n    let w = math_ext.weighted_sum([1.0, 2.0], [3.0, 4.0], 2.0)\n    let total = par.sum_i64([10, 20, 30])\n    println(\"{w},{total}\")\n}\n\ntest \"workspace std.par\" {\n    assert par.sum_i64([1, 2, 3]) == 6\n    assert math_ext.weighted_sum([1.0, 2.0], [3.0, 4.0], 2.0) == 13.0\n}\n",
    )
    .unwrap();

    let avocet = env!("CARGO_BIN_EXE_avocet");
    let manifest = dir.join("Avocet.toml");
    for args in [
        vec!["check", "--manifest-path"],
        vec!["test", "--manifest-path"],
        vec!["run", "--manifest-path"],
    ] {
        let out = Command::new(avocet)
            .args(&args)
            .arg(&manifest)
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .output()
            .unwrap();
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{args:?} failed:\n{combined}");
        if args[0] == "run" {
            assert_eq!(combined.replace("\r\n", "\n"), "13,60\n");
        }
    }

    let bin = dir.join("app_debug.exe");
    let out = Command::new(avocet)
        .args(["build", "--manifest-path"])
        .arg(&manifest)
        .args(["-o", bin.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "workspace debug build failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let run = Command::new(&bin)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap();
    assert!(run.status.success());
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
        "13,60\n"
    );

    let rel = Command::new(avocet)
        .args(["run", "--release", "--manifest-path"])
        .arg(&manifest)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap();
    let rel_text = format!(
        "{}{}",
        String::from_utf8_lossy(&rel.stdout),
        String::from_utf8_lossy(&rel.stderr)
    );
    if !rel_text.contains("LLVM compiler unavailable")
        || std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_some()
    {
        assert!(
            rel.status.success(),
            "workspace release run failed:\n{rel_text}"
        );
        assert_eq!(rel_text.replace("\r\n", "\n"), "13,60\n");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_and_lsp_check_and_run_tests_for_std_par_avocet_helpers() {
    let source = r#"use std.par

pub fn compute() -> i64 {
    return par.sum_i64([4, 5, 6])
}

test "mcp runs std.par helper" {
    assert compute() == 15
    let out = par.scale_add_f64([1.0, 2.0], [3.0, 4.0], 2.0)
    assert out[0] == 5.0 and out[1] == 8.0
}
"#;
    let mut mcp = McpServer::new();
    let checked = mcp
        .tool_check(json!({
            "files": [{ "path": "src/par_user.avo", "content": source }],
            "include_patches": false
        }))
        .unwrap();
    assert_eq!(checked["status"], "ok", "{checked:#}");

    let tested = mcp
        .tool_run_tests(json!({
            "target_files": ["src/par_user.avo"]
        }))
        .unwrap();
    assert_eq!(tested["summary"]["passed"], 1, "{tested:#}");
    assert_eq!(tested["summary"]["failed"], 0, "{tested:#}");

    let queried = mcp
        .tool_query_symbol(json!({ "query": "std.par.sum_i64", "depth": 1 }))
        .unwrap();
    assert_eq!(queried["status"], "ok", "{queried:#}");
    assert!(
        queried["matches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["qualified_name"] == "std.par.sum_i64"),
        "{queried:#}"
    );

    let mut lsp = LspServer::new();
    let _ = lsp.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "capabilities": {} }
    }));
    let diag_msgs = lsp.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": {
                "uri": "file:///workspace/par_user.avo",
                "languageId": "avocet",
                "version": 1,
                "text": source
            }
        }
    }));
    let diags = diag_msgs
        .iter()
        .find(|m| m["method"] == "textDocument/publishDiagnostics")
        .expect("publishDiagnostics");
    assert_eq!(diags["params"]["diagnostics"], json!([]), "{diags:#}");
}

#[test]
fn unused_std_body_modules_are_skipped_and_catalog_fingerprint_tracks_body_changes() {
    // Calling only `extern fn` (`std.par.map`) must not trigger compiling `std.par` bodies.
    let extern_only = SourceFile::new(
        "extern_only.avo",
        "use std.par\npub fn main() { let _ = par.map([1, 2], |x| x + 1) }\n",
    );
    let parsed_extern = avocet_parser::parse(&extern_only);
    assert!(!uses_std_body_in_ast(&parsed_extern.program));

    // Calling an Avocet body helper (`std.par.sum_i64`) must trigger compilation.
    let uses_body = SourceFile::new(
        "uses_body.avo",
        "use std.par\npub fn main() { let _ = par.sum_i64([1, 2]) }\n",
    );
    let parsed_body = avocet_parser::parse(&uses_body);
    assert!(uses_std_body_in_ast(&parsed_body.program));

    // Editing a `std` Avocet body changes `Catalog::fingerprint()`, invalidating build caches.
    let original = Catalog::read(embedded_sources()).unwrap();
    let mut edited_sources = embedded_sources();
    for (module, src) in &mut edited_sources {
        if module == "std.par" {
            let text = src
                .content()
                .replace("std.par.reduce(xs, 0,", "std.par.reduce(xs, 1,");
            *src = SourceFile::new(src.name().to_string(), text);
        }
    }
    let edited = Catalog::read(edited_sources).unwrap();
    assert_ne!(original.fingerprint(), edited.fingerprint());
}

#[test]
fn check_dump_mir_shows_dot_f64_call_site_param_and_argument() {
    let source = "use std.par\n\npub fn main() {\n    let _ = par.dot_f64([1.0], [2.0])\n}\n";
    let (dir, file) = backends::case("dump_mir_dot_f64", source);
    let (ok, text) = backends::avocet(&["check", "--dump-mir"], &file);
    assert!(ok, "avocet check --dump-mir failed:\n{text}");
    assert!(text.contains("=== module std.par ==="), "{text}");
    let dot_section = text
        .split("fn dot_f64(")
        .nth(1)
        .expect("dot_f64 definition in MIR dump");
    let dot_sig = dot_section.lines().next().unwrap_or("");
    assert!(
        dot_sig.contains("$call_site: u32"),
        "expected $call_site: u32 param on dot_f64, got: fn dot_f64({dot_sig}"
    );
    assert!(
        dot_section.contains("$requires$dot_f64$0(a, b, $call_site)"),
        "expected dot_f64 to forward $call_site to $requires$dot_f64$0:\n{dot_section}"
    );
    assert!(
        text.contains("std.par.dot_f64("),
        "expected user caller to invoke std.par.dot_f64:\n{text}"
    );
    let call_line = text
        .lines()
        .find(|line| line.contains("std.par.dot_f64("))
        .expect("std.par.dot_f64 call line");
    assert!(
        call_line.contains(", 2097153)") || !call_line.ends_with(", 0)"),
        "expected non-zero constant call_site argument on std.par.dot_f64 call, got: {call_line}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn aot_single_file_reports_std_precondition_call_site_and_std_location() {
    let source = "use std.par\n\npub fn main() {\n    let _ = par.dot_f64([1.0], [2.0, 3.0])\n}\n";
    let (dir, file) = backends::case("aot_std_precondition_location", source);
    let bin = dir.join(if cfg!(windows) { "case.exe" } else { "case" });
    let out = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(["build", "-o"])
        .arg(&bin)
        .arg(&file)
        .output()
        .unwrap();
    let (_, build_text) = backends::text(&out);
    assert!(out.status.success(), "avocet build failed:\n{build_text}");

    let run = Command::new(&bin).output().unwrap();
    let (_, run_text) = backends::text(&run);
    assert!(!run.status.success(), "expected trap, got:\n{run_text}");
    assert!(run_text.contains("E3012"), "{run_text}");
    assert!(
        run_text.contains("case.avo:4:13"),
        "expected caller file:line:col in AOT trap output:\n{run_text}"
    );
    assert!(
        run_text.contains("stdlib/std/par.avo:49:5"),
        "expected std precondition file:line:col in AOT trap output:\n{run_text}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn aot_run_build_and_jit_test_agree_on_distinct_calls_and_success_then_failure() {
    let cases = [
        (
            "second_call_after_success",
            "use std.par\n\npub fn main() {\n    let _ = par.dot_f64([1.0], [2.0])\n    let _ = par.dot_f64([1.0, 2.0], [3.0])\n}\n\ntest \"second\" {\n    let _ = par.dot_f64([1.0], [2.0])\n    let _ = par.dot_f64([1.0, 2.0], [3.0])\n}\n",
            "case.avo:5:13",
            "case.avo:10:13",
        ),
        (
            "first_of_two_distinct_calls",
            "use std.par\n\npub fn main() {\n    let _ = par.dot_f64([1.0], [2.0, 3.0])\n    let _ = par.dot_f64([1.0, 2.0], [3.0])\n}\n\ntest \"first\" {\n    let _ = par.dot_f64([1.0], [2.0, 3.0])\n    let _ = par.dot_f64([1.0, 2.0], [3.0])\n}\n",
            "case.avo:4:13",
            "case.avo:9:13",
        ),
    ];

    for (name, source, main_site, test_site) in cases {
        let (dir, file) = backends::case(name, source);
        let (ok, test_text) = backends::avocet(&["test"], &file);
        assert!(!ok, "expected test trap:\n{test_text}");
        assert!(test_text.contains("E3012"), "{test_text}");
        assert!(test_text.contains(test_site), "{test_text}");
        assert!(test_text.contains("stdlib/std/par.avo:49:5"), "{test_text}");

        let (ok, run_text) = backends::avocet(&["run"], &file);
        assert!(!ok, "expected run trap:\n{run_text}");
        assert!(run_text.contains("E3012"), "{run_text}");
        assert!(run_text.contains(main_site), "{run_text}");
        assert!(run_text.contains("stdlib/std/par.avo:49:5"), "{run_text}");

        let bin = dir.join(if cfg!(windows) { "app.exe" } else { "app" });
        let out = Command::new(env!("CARGO_BIN_EXE_avocet"))
            .args(["build", "-o"])
            .arg(&bin)
            .arg(&file)
            .output()
            .unwrap();
        let (_, build_text) = backends::text(&out);
        assert!(out.status.success(), "build failed:\n{build_text}");
        let exec = Command::new(&bin).output().unwrap();
        let (_, exec_text) = backends::text(&exec);
        assert!(!exec.status.success(), "expected built trap:\n{exec_text}");
        assert!(exec_text.contains("E3012"), "{exec_text}");
        assert!(exec_text.contains(main_site), "{exec_text}");
        assert!(exec_text.contains("stdlib/std/par.avo:49:5"), "{exec_text}");

        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn aot_and_jit_report_std_preconditions_in_calling_workspace_module() {
    let dir = scratch("aot_workspace_location");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/math_ext.avo"),
        "use std.par\n\npub fn fail() {\n    let _ = par.dot_f64([1.0], [2.0, 3.0])\n}\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/main.avo"),
        "use math_ext\n\npub fn main() {\n    math_ext.fail()\n}\n\ntest \"location\" {\n    math_ext.fail()\n}\n",
    )
    .unwrap();
    let avocet = env!("CARGO_BIN_EXE_avocet");
    let manifest = dir.join("Avocet.toml");

    let test_out = Command::new(avocet)
        .args(["test", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    let (_, test_text) = backends::text(&test_out);
    assert!(!test_out.status.success(), "{test_text}");
    assert!(test_text.contains("E3012"), "{test_text}");
    assert!(test_text.contains("math_ext.avo:4:13"), "{test_text}");
    assert!(test_text.contains("stdlib/std/par.avo:49:5"), "{test_text}");

    let run_out = Command::new(avocet)
        .args(["run", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    let (_, run_text) = backends::text(&run_out);
    assert!(!run_out.status.success(), "{run_text}");
    assert!(run_text.contains("E3012"), "{run_text}");
    assert!(run_text.contains("math_ext.avo:4:13"), "{run_text}");
    assert!(run_text.contains("stdlib/std/par.avo:49:5"), "{run_text}");

    let bin = dir.join(if cfg!(windows) { "app.exe" } else { "app" });
    let build_out = Command::new(avocet)
        .args(["build", "--manifest-path"])
        .arg(&manifest)
        .args(["-o", bin.to_str().unwrap()])
        .output()
        .unwrap();
    let (_, build_text) = backends::text(&build_out);
    assert!(build_out.status.success(), "build failed:\n{build_text}");
    let exec_out = Command::new(&bin).output().unwrap();
    let (_, exec_text) = backends::text(&exec_out);
    assert!(!exec_out.status.success(), "{exec_text}");
    assert!(exec_text.contains("E3012"), "{exec_text}");
    assert!(exec_text.contains("math_ext.avo:4:13"), "{exec_text}");
    assert!(exec_text.contains("stdlib/std/par.avo:49:5"), "{exec_text}");

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn aot_and_jit_report_std_function_value_location() {
    let source = "use std.par\nfn unrelated() -> i64 { return 5 }\nfn apply(f: fn([f64], [f64]) -> f64) -> f64 {\n    let _ = unrelated()\n    return f([1.0], [2.0, 3.0])\n}\npub fn main() {\n    let _ = apply(par.dot_f64)\n}\ntest \"indirect\" {\n    let _ = apply(par.dot_f64)\n}\n";
    let (dir, file) = backends::case("aot_std_indirect_location", source);

    let (ok, test_text) = backends::avocet(&["test"], &file);
    assert!(!ok, "{test_text}");
    assert!(test_text.contains("E3012"), "{test_text}");
    assert!(test_text.contains("case.avo:11:19"), "{test_text}");
    assert!(test_text.contains("stdlib/std/par.avo:49:5"), "{test_text}");

    let (ok, run_text) = backends::avocet(&["run"], &file);
    assert!(!ok, "{run_text}");
    assert!(run_text.contains("E3012"), "{run_text}");
    assert!(run_text.contains("case.avo:8:19"), "{run_text}");
    assert!(run_text.contains("stdlib/std/par.avo:49:5"), "{run_text}");

    let bin = dir.join(if cfg!(windows) { "app.exe" } else { "app" });
    let build_out = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(["build", "-o"])
        .arg(&bin)
        .arg(&file)
        .output()
        .unwrap();
    let (_, build_text) = backends::text(&build_out);
    assert!(build_out.status.success(), "build failed:\n{build_text}");
    let exec_out = Command::new(&bin).output().unwrap();
    let (_, exec_text) = backends::text(&exec_out);
    assert!(!exec_out.status.success(), "{exec_text}");
    assert!(exec_text.contains("E3012"), "{exec_text}");
    assert!(exec_text.contains("case.avo:8:19"), "{exec_text}");
    assert!(exec_text.contains("stdlib/std/par.avo:49:5"), "{exec_text}");

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn llvm_release_reports_std_precondition_and_complex_call_sites() {
    // 1. Single-file `run --release` and `build --release`.
    let source = "use std.par\n\npub fn main() {\n    let _ = par.dot_f64([1.0], [2.0])\n    let _ = par.dot_f64([1.0, 2.0], [3.0])\n}\n";
    let (dir, file) = backends::case("llvm_release_std_location", source);
    let (ok, run_text) = backends::avocet(&["run", "--release"], &file);
    if run_text.contains("LLVM compiler unavailable")
        && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
    {
        fs::remove_dir_all(dir).unwrap();
        return;
    }
    assert!(!ok, "expected release run trap:\n{run_text}");
    assert!(run_text.contains("E3012"), "{run_text}");
    assert!(run_text.contains("case.avo:5:13"), "{run_text}");
    assert!(run_text.contains("stdlib/std/par.avo:49:5"), "{run_text}");

    let bin = dir.join(if cfg!(windows) { "rel.exe" } else { "rel" });
    let build_out = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(["build", "--release", "-o"])
        .arg(&bin)
        .arg(&file)
        .output()
        .unwrap();
    let (_, build_text) = backends::text(&build_out);
    assert!(
        build_out.status.success(),
        "release build failed:\n{build_text}"
    );
    let exec_out = Command::new(&bin).output().unwrap();
    let (_, exec_text) = backends::text(&exec_out);
    assert!(!exec_out.status.success(), "{exec_text}");
    assert!(exec_text.contains("E3012"), "{exec_text}");
    assert!(exec_text.contains("case.avo:5:13"), "{exec_text}");
    assert!(exec_text.contains("stdlib/std/par.avo:49:5"), "{exec_text}");
    fs::remove_dir_all(dir).unwrap();

    // 2. Function value indirect call in `--release`.
    let indirect = "use std.par\nfn apply(f: fn([f64], [f64]) -> f64) -> f64 {\n    return f([1.0], [2.0, 3.0])\n}\npub fn main() {\n    let _ = apply(par.dot_f64)\n}\n";
    let (dir, file) = backends::case("llvm_release_std_indirect", indirect);
    let (ok, run_text) = backends::avocet(&["run", "--release"], &file);
    assert!(!ok, "{run_text}");
    assert!(run_text.contains("E3012"), "{run_text}");
    assert!(run_text.contains("case.avo:6:19"), "{run_text}");
    assert!(run_text.contains("stdlib/std/par.avo:49:5"), "{run_text}");
    fs::remove_dir_all(dir).unwrap();

    // 3. Cross-module workspace call in `--release`.
    let dir = scratch("llvm_release_workspace_location");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/math_ext.avo"),
        "use std.par\n\npub fn fail() {\n    let _ = par.dot_f64([1.0], [2.0, 3.0])\n}\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/main.avo"),
        "use math_ext\n\npub fn main() {\n    math_ext.fail()\n}\n",
    )
    .unwrap();
    let run_out = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(["run", "--release", "--manifest-path"])
        .arg(dir.join("Avocet.toml"))
        .output()
        .unwrap();
    let (_, run_text) = backends::text(&run_out);
    assert!(!run_out.status.success(), "{run_text}");
    assert!(run_text.contains("E3012"), "{run_text}");
    assert!(run_text.contains("math_ext.avo:4:13"), "{run_text}");
    assert!(run_text.contains("stdlib/std/par.avo:49:5"), "{run_text}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn std_mime_from_extension_matches_across_all_backends_and_keeps_helper_private() {
    let source = r#"
use std.mime

pub fn main() {
    let pairs = [
        ("png", "image/png"),
        (".PNG", "image/png"),
        ("jpg", "image/jpeg"),
        (".JPG", "image/jpeg"),
        ("jpeg", "image/jpeg"),
        (".JpEg", "image/jpeg"),
        ("gif", "image/gif"),
        (".gif", "image/gif"),
        ("webp", "image/webp"),
        (".WEBP", "image/webp"),
        ("avif", "image/avif"),
        (".avif", "image/avif"),
        ("svg", "image/svg+xml"),
        (".SVG", "image/svg+xml"),
        ("ico", "image/vnd.microsoft.icon"),
        (".ico", "image/vnd.microsoft.icon"),
        ("bmp", "image/bmp"),
        (".BMP", "image/bmp"),
        ("tif", "image/tiff"),
        (".tif", "image/tiff"),
        ("tiff", "image/tiff"),
        (".TIFF", "image/tiff"),
        ("txt", "text/plain"),
        (".TXT", "text/plain"),
        ("html", "text/html"),
        (".html", "text/html"),
        ("htm", "text/html"),
        (".HTM", "text/html"),
        ("css", "text/css"),
        (".CSS", "text/css"),
        ("js", "text/javascript"),
        (".JS", "text/javascript"),
        ("mjs", "text/javascript"),
        (".mjs", "text/javascript"),
        ("json", "application/json"),
        (".JSON", "application/json"),
        ("pdf", "application/pdf"),
        (".pdf", "application/pdf"),
        ("wasm", "application/wasm"),
        (".WASM", "application/wasm"),
        ("zip", "application/zip"),
        (".zip", "application/zip")
    ]
    let mut i = 0
    while i < pairs.len {
        let (ext, expected) = pairs[i]
        let actual = mime.from_extension(ext) ?? "MISSING"
        assert actual == expected
        i += 1
    }
    let misses = ["", ".", "..", "..png", "a", "tar.gz", "unknown", "PNG ", " png", "İ", "한글", "image/png"]
    let mut j = 0
    while j < misses.len {
        assert mime.from_extension(misses[j]) == none
        j += 1
    }
    println("ok:{pairs.len}:{misses.len}")
}
"#;
    backends::check("std_mime_all_cases", source, "ok:42:12\n", None, true);

    // Private helper `lookup` must not be callable from user code.
    let (dir, file) = backends::case(
        "std_mime_private_helper",
        "use std.mime\npub fn main() {\n    let _ = mime.lookup(\"png\")\n}\n",
    );
    let (ok, text) = backends::avocet(&["check"], &file);
    assert!(!ok, "{text}");
    assert!(text.contains("E4002"), "{text}");
    fs::remove_dir_all(dir).unwrap();

    // Verify WASM heap stats show 0 live leaks across repeated mixed-case lookups.
    let (dir, file) = backends::case(
        "std_mime_wasm_heap",
        r#"
use std.mime
pub fn main() {
    let mut i = 0
    let mut count = 0
    while i < 200 {
        if mime.from_extension(".PNG") != none { count += 1 }
        if mime.from_extension("json") != none { count += 1 }
        if mime.from_extension("NOPE") == none { count += 1 }
        i += 1
    }
    println("{count}")
}
"#,
    );
    let wasm = dir.join("mime_heap.wasm");
    let build = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .env("AVOCET_WASM_HEAP_STATS", "1")
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&wasm)
        .arg(&file)
        .output()
        .unwrap();
    let (_, btext) = backends::text(&build);
    assert!(build.status.success(), "{btext}");
    match Command::new("wasmtime")
        .args(["run", "-C", "cache=n"])
        .arg(&wasm)
        .output()
    {
        Ok(out) => {
            assert!(out.status.success(), "{}", backends::text(&out).1);
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "600");
            let err = String::from_utf8_lossy(&out.stderr);
            let stats: Vec<u64> = err.lines().map(|l| l.parse().unwrap()).collect();
            let [alloc, free, _, live, _, _] = stats[..] else {
                panic!("{err}")
            };
            assert_eq!((free, live), (alloc, 0), "{err}");
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            assert!(std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none());
        }
        Err(err) => panic!("{err}"),
    }
    fs::remove_dir_all(dir).unwrap();
}
