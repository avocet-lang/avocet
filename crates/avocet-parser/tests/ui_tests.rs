use std::fs;
use std::path::{Path, PathBuf};

use avocet_diag::{ReportStatus, SourceFile, validate_v1_schema};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives under <root>/crates/avocet-parser")
        .to_path_buf()
}

fn collect_avo_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", dir.display()))
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            if path.extension().and_then(|s| s.to_str()) == Some("avo") {
                Some(path)
            } else {
                None
            }
        })
        .collect();
    files.sort();
    files
}

#[test]
fn ui_pass_suite_parses_at_least_20_files_without_errors() {
    let pass_dir = workspace_root().join("tests").join("ui").join("pass");
    let files = collect_avo_files(&pass_dir);
    assert!(
        files.len() >= 20,
        "Week 1 exit criteria requires at least 20 valid UI test files, found {}",
        files.len()
    );

    let mut saw_bank_ok = false;

    for path in &files {
        let file_name = path.file_name().unwrap().to_string_lossy().to_string();
        if file_name == "bank_ok.avo" {
            saw_bank_ok = true;
        }
        let content = fs::read_to_string(path).unwrap();
        let rel_path = format!("tests/ui/pass/{file_name}");
        let source = SourceFile::new(&rel_path, content);
        let parsed = avocet_parser::parse(&source);

        assert!(
            parsed.diagnostics.is_empty(),
            "expected zero diagnostics for {rel_path}, got:\n{}",
            parsed.to_ai_json_report().to_json_pretty().unwrap()
        );
        assert!(
            !parsed.program.items.is_empty(),
            "expected at least one AST item in {rel_path}"
        );

        let report = parsed.to_ai_json_report();
        assert_eq!(report.status, ReportStatus::Ok);
        let json = report.to_json_value().unwrap();
        assert_eq!(
            validate_v1_schema(&json),
            Ok(()),
            "AI-JSON v1.0 schema violation for {rel_path}"
        );
    }

    assert!(saw_bank_ok, "tests/ui/pass/bank_ok.avo must exist");

    // Verify Release 3 (Week 22) exit criteria: at least 200 total UI test `.avo` files.
    let ui_root = workspace_root().join("tests").join("ui");
    let total_ui_files: usize = [
        "pass",
        "modules",
        "fail_syntax",
        "fail_hir",
        "fail_mir",
        "fail_runtime",
    ]
    .iter()
    .map(|sub| collect_avo_files(&ui_root.join(sub)).len())
    .sum();
    assert!(
        total_ui_files >= 200,
        "Release 3 exit criteria requires >= 200 UI test files, found {total_ui_files}"
    );
}

#[test]
fn ui_fail_syntax_suite_emits_e1xxx_ai_json_snapshots() {
    let fail_dir = workspace_root()
        .join("tests")
        .join("ui")
        .join("fail_syntax");
    let files = collect_avo_files(&fail_dir);
    assert!(
        files.len() >= 30,
        "Week 10 exit criteria requires at least 30 broken syntax-error UI test files, found {}",
        files.len()
    );

    let mut settings = insta::Settings::clone_current();
    settings.set_snapshot_path(workspace_root().join("tests").join("ui").join("snapshots"));
    settings.set_prepend_module_to_snapshot(false);

    settings.bind(|| {
        for path in &files {
            let stem = path.file_stem().unwrap().to_string_lossy().to_string();
            let file_name = path.file_name().unwrap().to_string_lossy().to_string();
            let content = fs::read_to_string(path).unwrap();
            let rel_path = format!("tests/ui/fail_syntax/{file_name}");
            let source = SourceFile::new(&rel_path, content);

            let parsed = avocet_parser::parse(&source);
            let report = parsed.to_ai_json_report();

            assert_eq!(
                report.status,
                ReportStatus::Error,
                "expected syntax error(s) in {rel_path}"
            );
            assert!(
                !report.diagnostics.is_empty(),
                "expected non-empty diagnostics in {rel_path}"
            );
            for diag in &report.diagnostics {
                assert!(
                    diag.code.starts_with("E1"),
                    "expected E1xxx diagnostic code in {rel_path}, got {}",
                    diag.code
                );
            }

            let json = report.to_json_value().unwrap();
            assert_eq!(
                validate_v1_schema(&json),
                Ok(()),
                "AI-JSON v1.0 schema violation for {rel_path}"
            );

            insta::assert_json_snapshot!(stem, report);
        }
    });
}

/// The formatted form of `code`, which must parse without errors.
fn formatted(code: &str) -> String {
    let source = SourceFile::new("closing.avo", code);
    let parsed = avocet_parser::parse(&source);
    assert!(
        parsed.diagnostics.is_empty(),
        "{code}: {:?}",
        parsed.diagnostics
    );
    avocet_parser::format_program(&parsed.program)
}

#[test]
fn joined_closing_tokens_parse_like_separated_ones() {
    for (joined, separated) in [
        ("fn f(x: A<B<i64>>) {}", "fn f(x: A<B<i64> >) {}"),
        ("fn f(x: A<B<C<i64>>>) {}", "fn f(x: A<B<C<i64> > >) {}"),
        ("fn f(x: A<i64, B<i64>>) {}", "fn f(x: A<i64, B<i64> >) {}"),
        ("fn f() -> A<B<i64>> {}", "fn f() -> A<B<i64> > {}"),
        (
            "struct S {\n    x: A<B<i64>>\n}",
            "struct S {\n    x: A<B<i64> >\n}",
        ),
        (
            "fn f() {\n    let x: A<i64>= y\n}",
            "fn f() {\n    let x: A<i64> = y\n}",
        ),
        (
            "fn f() {\n    let x: A<B<i64>>= y\n}",
            "fn f() {\n    let x: A<B<i64> > = y\n}",
        ),
        (
            "fn f() {\n    g<A<i64>>(1)\n}",
            "fn f() {\n    g<A<i64> >(1)\n}",
        ),
        (
            "fn f() {\n    let h = g<A<i64>>\n}",
            "fn f() {\n    let h = g<A<i64> >\n}",
        ),
        (
            "fn f() {\n    let x = A<B<i64>> { v: 1 }\n}",
            "fn f() {\n    let x = A<B<i64> > { v: 1 }\n}",
        ),
    ] {
        assert_eq!(formatted(joined), formatted(separated), "{joined}");
    }
}

#[test]
fn a_shift_after_a_comparison_does_not_close_type_arguments() {
    for (code, kept) in [
        ("fn f() {\n    let x = a < b >> c\n}", "a < b >> c"),
        (
            "fn f() {\n    g(a < b, c < d >> (e + 1))\n}",
            // The formatter drops the redundant parentheses.
            "g(a < b, c < d >> e + 1)",
        ),
        ("fn f() {\n    x >>= 2\n}", "x >>= 2"),
    ] {
        let out = formatted(code);
        assert!(out.contains(kept), "{out}");
    }
}

#[test]
fn an_unmatched_joined_closing_token_is_reported_at_its_own_half() {
    let source = SourceFile::new("closing.avo", "fn f(x: A<i64>>) {}");
    let parsed = avocet_parser::parse(&source);
    let first = &parsed.diagnostics[0];
    assert_eq!(first.code, "E1020", "{:?}", parsed.diagnostics);
    assert_eq!(first.spans[0].col_start, 15, "{first:?}");
}
