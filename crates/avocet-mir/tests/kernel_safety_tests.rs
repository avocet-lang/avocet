//! Week 44 — RFC-0003 §4.3 GPU kernel safety (`E5010: dynamic_rc_in_kernel`).
//!
//! Exit criterion (docs/archive/legacy-milestones): the `E5010` AI-JSON snapshot passes, and the `scale_add`
//! kernel (which the MLIR backend lowers to PTX and SPIR-V) checks clean.

use std::fs;
use std::path::{Path, PathBuf};

use avocet_diag::{AiJsonReport, ReportStatus, SourceFile, TextEdit, validate_v1_schema};
use avocet_mir::MirResult;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives under <root>/crates/avocet-mir")
        .to_path_buf()
}

fn check(rel: &str, content: String) -> MirResult {
    let source = SourceFile::new(rel, content);
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    avocet_mir::lower_and_check(&source, &hir.program)
}

fn read(rel: &str) -> String {
    fs::read_to_string(workspace_root().join(rel)).unwrap()
}

fn apply_edits(content: &str, edits: &[TextEdit]) -> String {
    let mut line_starts = vec![0usize];
    for (i, b) in content.bytes().enumerate() {
        if b == b'\n' {
            line_starts.push(i + 1);
        }
    }
    let offset = |line: usize, col: usize| line_starts[line - 1] + col - 1;
    let mut byte_edits: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|e| {
            (
                offset(e.line_start, e.col_start),
                offset(e.line_end, e.col_end),
                e.replacement.as_str(),
            )
        })
        .collect();
    byte_edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut out = content.to_string();
    for (s, e, r) in byte_edits {
        out.replace_range(s..e, r);
    }
    out
}

fn messages(report: &AiJsonReport) -> Vec<String> {
    report
        .diagnostics
        .iter()
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect()
}

#[test]
fn device_safe_kernels_check_clean() {
    for rel in [
        "examples/gpu/scale_add.avo",
        "tests/ui/pass/gpu_kernels.avo",
        "tests/benchmarks/simd/scale_add.avo",
        "tests/benchmarks/simd/dot_reduce.avo",
    ] {
        let mir = check(rel, read(rel));
        assert!(
            mir.diagnostics.is_empty(),
            "{rel}:\n{}",
            mir.to_ai_json_report().to_json_pretty().unwrap()
        );
    }
}

#[test]
fn e5010_ai_json_snapshot() {
    let rel = "tests/ui/fail_gpu/err_kernel_dynamic_rc.avo";
    let report = check(rel, read(rel)).to_ai_json_report();
    assert_eq!(report.status, ReportStatus::Error);
    assert!(
        report.diagnostics.iter().all(|d| d.code == "E5010"),
        "{:?}",
        messages(&report)
    );
    let msgs = messages(&report);
    let has = |text: &str| msgs.iter().any(|m| m.contains(text));
    assert!(has("heap string (string interpolation)"), "{msgs:?}");
    assert!(
        has("reads 'g.scale' through captured heap value 'g'"),
        "{msgs:?}"
    );
    assert!(
        has("reads 'g.bias' through captured heap value 'g'"),
        "{msgs:?}"
    );
    assert!(
        has("captures heap value 'table' of type '[i64]'"),
        "{msgs:?}"
    );
    assert!(has("calls 'print'"), "{msgs:?}");
    assert!(
        has("calls 'boxed_square', which is not device-safe"),
        "{msgs:?}"
    );
    assert!(
        has("calls 'describe', which is not device-safe"),
        "{msgs:?}"
    );
    assert!(has("parameter 'w' has non-numeric type 'str'"), "{msgs:?}");
    assert_eq!(report.diagnostics.len(), 8, "{msgs:?}");

    for d in &report.diagnostics {
        assert!(!d.patches.is_empty(), "every E5010 carries a patch");
        assert!(d.spans.len() >= 2, "primary + kernel spans");
    }
    // The transitive diagnostic points into the offending callee.
    let boxed = report
        .diagnostics
        .iter()
        .find(|d| d.message.contains("boxed_square"))
        .unwrap();
    assert_eq!(boxed.spans.len(), 3);

    let json = report.to_json_value().unwrap();
    assert_eq!(validate_v1_schema(&json), Ok(()));
    let mut settings = insta::Settings::clone_current();
    settings.set_snapshot_path(workspace_root().join("tests").join("ui").join("snapshots"));
    settings.set_prepend_module_to_snapshot(false);
    settings.bind(|| insta::assert_json_snapshot!("mir_err_kernel_dynamic_rc", report));
}

#[test]
fn e5010_hoist_patches_heal_captured_struct_reads() {
    let rel = "tests/ui/fail_gpu/err_kernel_dynamic_rc.avo";
    let mut content = read(rel);
    let before = check(rel, content.clone()).to_ai_json_report();
    for _ in 0..8 {
        let report = check(rel, content.clone()).to_ai_json_report();
        let Some(patch) = report
            .diagnostics
            .iter()
            .flat_map(|d| d.patches.iter())
            .find(|p| p.safe_auto_apply)
            .cloned()
        else {
            break;
        };
        assert_eq!(patch.strategy, "hoist_scalar_capture");
        content = apply_edits(&content, &patch.edits);
    }
    let after = check(rel, content.clone()).to_ai_json_report();
    assert_eq!(after.diagnostics.len(), before.diagnostics.len() - 2);
    assert!(
        content.contains(
            "    let g_scale = g.scale\n    let g_bias = g.bias\n    return std.par.map(xs, |x| x * g_scale + g_bias)"
        ) || content.contains(
            "    let g_bias = g.bias\n    let g_scale = g.scale\n    return std.par.map(xs, |x| x * g_scale + g_bias)"
        ),
        "{content}"
    );
    assert!(after.diagnostics.iter().all(|d| !d.message.contains("'g'")));
}

#[test]
fn e5010_reports_every_kind_once_per_kernel() {
    let src = r#"
pub fn twice(xs: [f64], ys: [f64]) -> [f64] {
    return std.par.map(xs, |x| x + ys[0] + ys[1])
}

pub fn nested(xs: [f64]) -> [f64] {
    return std.par.map(xs, |x| std.par.reduce(xs, x, |a, b| a + b))
}

pub fn boxed(xs: [i64]) -> [i64?] {
    return std.par.map(xs, |x| Some(x))
}
"#;
    let report = check("inline.avo", src.to_string()).to_ai_json_report();
    let msgs = messages(&report);
    assert_eq!(
        msgs.iter().filter(|m| m.contains("'ys'")).count(),
        1,
        "{msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| m.contains("nested parallel work")),
        "{msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| m.contains("boxes a value into 'i64?'")),
        "{msgs:?}"
    );
}

/// Hotfix 13s: the type arguments of a call decide, and each kernel is reported once.
#[test]
fn generic_functions_are_checked_with_their_type_arguments() {
    let functions = "fn ident<T>(x: T) -> T { return x }
fn wrap<T>(x: T) -> i64 {
    let xs = [x]
    return xs.len
}
fn rec<T>(x: T, n: i64) -> T { return if n > 0 { rec(x, n - 1) } else { x } }
fn copy<T>(xs: [T]) -> [T] { return std.par.map(xs, |x| ident(x)) }
";
    for (body, expected) in [
        (
            "fn f(xs: [i64]) -> [i64] { return copy(std.par.map(xs, ident<i64>)) }",
            None,
        ),
        (
            "fn f(xs: [str], ys: [[i64]]) -> [str] {\n    let copied = copy(ys)\n    return copy(xs)\n}",
            Some("Parallel kernel parameter 'x' has non-numeric type"),
        ),
        (
            "fn f(xs: [str]) -> [str] { return std.par.map(xs, ident<str>) }",
            Some(
                "Parallel kernel calls 'ident', which is not device-safe: parameter 'x' has heap type 'str'",
            ),
        ),
        (
            "fn f(xs: [i64]) -> [i64] { return std.par.map(xs, |x| wrap(x)) }",
            Some("Parallel kernel calls 'wrap', which is not device-safe: '[i64]' allocated"),
        ),
        (
            "fn f(xs: [i64]) -> [i64] { return std.par.map(xs, |x| rec(x, 1)) }",
            Some("Parallel kernel calls 'rec', which is not device-safe"),
        ),
        (
            "fn f<T>(xs: [i64], t: T) -> [i64] { return std.par.map(xs, |x| \"a\".len + x) }",
            Some("Parallel kernel allocates a heap string"),
        ),
    ] {
        let found =
            messages(&check("generic.avo", format!("{functions}{body}\n")).to_ai_json_report());
        let kernels: Vec<&String> = found.iter().filter(|m| m.starts_with("E5010")).collect();
        match expected {
            None => assert!(kernels.is_empty(), "{body}: {found:?}"),
            Some(text) => assert!(
                kernels.first().is_some_and(|m| m.contains(text)),
                "{body}: {found:?}"
            ),
        }
        assert!(kernels.len() <= 2, "{body}: {found:?}");
    }
}
