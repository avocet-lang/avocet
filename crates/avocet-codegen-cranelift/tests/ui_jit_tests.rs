use std::fs;
use std::path::{Path, PathBuf};

use avocet_diag::{ReportStatus, SourceFile, validate_v1_schema};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives under <root>/crates/avocet-codegen-cranelift")
        .to_path_buf()
}

fn run_file(rel: &str) -> avocet_codegen_cranelift::TestRunReport {
    run_file_filtered(rel, None)
}

fn run_file_filtered(rel: &str, filter: Option<&str>) -> avocet_codegen_cranelift::TestRunReport {
    let path = workspace_root().join(rel);
    let content = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let source = SourceFile::new(rel, content);

    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "parse errors in {rel}");
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "HIR errors in {rel}");
    let mir = avocet_mir::lower_and_check(&source, &hir.program);
    assert!(mir.diagnostics.is_empty(), "MIR errors in {rel}");

    avocet_codegen_cranelift::run_tests(&source, &mir.program, filter)
        .unwrap_or_else(|e| panic!("JIT error in {rel}: {e}"))
}

#[test]
fn utf8_iteration_allocates_only_required_string_values() {
    for (test, expected) in [
        ("byte comparison allocations", 0),
        ("streamed str allocations", 4),
        ("stored list allocations", 5),
    ] {
        let before = avocet_rt::alloc_stats();
        let report = run_file_filtered("tests/llvm_values/strings_utf8_for.avo", Some(test));
        let after = avocet_rt::alloc_stats();
        assert_eq!(report.passed_count(), 1, "{}", report.format_human());
        assert!(report.all_passed(), "{}", report.format_human());
        assert_eq!(after.alloc_count - before.alloc_count, expected, "{test}");
        assert_eq!(after.live_objects, before.live_objects, "{test}");
    }
}

/// Runs one inline test and returns its `(allocated, freed, copied on write)` object counts.
fn object_counts(file: &str, test: &str) -> (u64, u64, u64) {
    let before = avocet_rt::alloc_stats();
    let report = run_file_filtered(file, Some(test));
    let after = avocet_rt::alloc_stats();
    assert_eq!(report.passed_count(), 1, "{}", report.format_human());
    assert!(report.all_passed(), "{}", report.format_human());
    assert_eq!(after.live_objects, before.live_objects, "{test}");
    (
        after.alloc_count - before.alloc_count,
        after.free_count - before.free_count,
        after.cow_allocs - before.cow_allocs,
    )
}

/// A dot product written with `zip_map` and `reduce` runs without the list of products.
#[test]
fn a_fused_dot_product_allocates_only_its_input() {
    for test in ["inputs from a caller", "inputs that end with the product"] {
        let counts = object_counts("tests/ui/pass/fused_dot_allocations.avo", test);
        assert_eq!(counts, (1, 1, 0), "{test}");
    }
}

/// RFC-0019: comparing values without several recursive fields allocates, frees and copies
/// nothing, so the counts do not depend on the number of comparisons.
#[test]
fn structural_comparisons_do_not_allocate() {
    for (file, once, many) in [
        (
            "tests/llvm_values/value_eq_payload_reads.avo",
            "one round of comparisons",
            "many rounds of comparisons",
        ),
        (
            "tests/llvm_values/value_eq_composites.avo",
            "one round of composites",
            "many rounds of composites",
        ),
        (
            "tests/llvm_values/value_eq_maps.avo",
            "one round of maps",
            "many rounds of maps",
        ),
        (
            "tests/llvm_values/value_eq_identities.avo",
            "one round of handles",
            "many rounds of handles",
        ),
        (
            "tests/llvm_values/value_eq_evaluation.avo",
            "one round of variables",
            "many rounds of variables",
        ),
    ] {
        let once = object_counts(file, once);
        assert!(once.0 > 0, "the compared values are allocated");
        assert_eq!(once, object_counts(file, many), "{file}");
    }
}

/// RFC-0019: the left operand of `xs != grow(xs)` keeps its value by reference. It costs what
/// binding it to a variable first costs: the one copy `grow` makes of a shared list.
#[test]
fn operand_snapshots_add_no_allocation_or_copy() {
    let file = "tests/llvm_values/value_eq_evaluation.avo";
    let by_hand = object_counts(file, "snapshots written by hand");
    assert!(by_hand.0 >= 20, "a list and its copy in each of 10 rounds");
    assert_eq!(by_hand, object_counts(file, "snapshots of operands"));
}

const COMPOSITES: &str = "tests/llvm_values/value_eq_composites.avo";

/// DESIGN-FE-003: comparing Records with several recursive fields allocates one work stack
/// object whatever the size of the values, and never copies it.
#[test]
fn recursive_comparisons_allocate_one_work_stack() {
    for depth in [1, 10] {
        let base = object_counts(COMPOSITES, &format!("tree of depth {depth} never compared"));
        let compared = object_counts(
            COMPOSITES,
            &format!("tree of depth {depth} compared 100 times"),
        );
        assert_eq!(
            compared,
            (base.0 + 100, base.1 + 100, base.2),
            "depth {depth}"
        );
    }
}

/// RFC-0019: a List comparison checks the lengths, then the elements in index order up to the
/// first difference. Each compared `Tree` element allocates one work stack, which counts them.
#[test]
fn list_comparisons_end_at_the_first_difference() {
    for (test, base, elements) in [
        (
            "lists of different lengths",
            "lists built with different lengths",
            0,
        ),
        (
            "lists that differ first",
            "lists built with equal lengths",
            1,
        ),
        (
            "lists that differ in the middle",
            "lists built with equal lengths",
            50,
        ),
        (
            "lists that differ last",
            "lists built with equal lengths",
            100,
        ),
        ("equal lists", "lists built with equal lengths", 100),
    ] {
        let base = object_counts(COMPOSITES, base);
        let compared = object_counts(COMPOSITES, test);
        assert_eq!(compared.0 - base.0, elements, "{test}");
        assert_eq!(compared.2, base.2, "{test}");
    }
}

/// RFC-0019: a Map comparison checks the sizes, then looks each key up and compares only values
/// found in both, up to the first difference. Each compared `Tree` value allocates one work
/// stack, which counts them.
#[test]
fn map_comparisons_end_at_the_first_difference() {
    let maps = "tests/llvm_values/value_eq_maps.avo";
    for (test, base, values) in [
        ("equal maps", "maps built with 100 values", 100),
        ("maps of different sizes", "maps built with 101 values", 0),
        ("maps without a common key", "maps built with 100 values", 0),
        (
            "maps without an equal value",
            "maps built with 100 values",
            1,
        ),
    ] {
        let base = object_counts(maps, base);
        let compared = object_counts(maps, test);
        assert_eq!(compared.0 - base.0, values, "{test}");
        assert_eq!(compared.2, base.2, "{test}");
    }
}

#[test]
fn direct_range_and_list_iteration_have_no_per_item_allocations() {
    for (test, expected_allocations) in [
        ("direct range iteration does not allocate per item", 0),
        ("direct list iteration does not allocate per item", 0),
        ("identity map iteration preserves values", 0),
    ] {
        let file = if test == "identity map iteration preserves values" {
            "tests/llvm_values/iteration_identity_adapter.avo"
        } else {
            "tests/llvm_values/iteration_allocations.avo"
        };
        let before = avocet_rt::alloc_stats();
        let report = run_file_filtered(file, Some(test));
        let after = avocet_rt::alloc_stats();
        assert_eq!(report.passed_count(), 1, "{}", report.format_human());
        assert!(report.all_passed(), "{}", report.format_human());
        assert_eq!(
            after.alloc_count - before.alloc_count,
            expected_allocations,
            "{test}"
        );
        assert_eq!(after.live_objects, before.live_objects, "{test}");
    }
}

#[test]
fn jit_executes_all_passing_inline_test_files() {
    let pass_files = [
        "tests/ui/pass/bank_ok.avo",
        "tests/ui/pass/fn_mut_params.avo",
        "tests/ui/pass/if_else_chain.avo",
        "tests/ui/pass/test_and_assert.avo",
        "tests/ui/pass/while_loop.avo",
        "tests/ui/pass/unicode_and_comments.avo",
        "tests/ui/pass/jit_recursion_and_short_circuit.avo",
        "tests/ui/pass/const_global_and_local.avo",
        "tests/ui/pass/float_f64_arithmetic.avo",
        "tests/ui/pass/float_f32_arithmetic.avo",
        "tests/ui/pass/explicit_numeric_casts.avo",
        "tests/ui/pass/float_temperature_contract.avo",
        "tests/ui/pass/const_with_casts.avo",
        "tests/ui/pass/jit_temperature_and_generics.avo",
        "tests/ui/pass/jit_node_fbip_native.avo",
        "tests/ui/pass/jit_load_config_native.avo",
        "tests/ui/pass/std_core_collections.avo",
        "tests/ui/pass/std_arena_graph.avo",
        "tests/ui/pass/std_fs_path_time.avo",
        "tests/ui/pass/remediation_r1_runtime.avo",
        "tests/ui/pass/mvs_value_independence.avo",
        "tests/ui/pass/remediation_r2_cow.avo",
        "tests/ui/pass/remediation_r3_lang.avo",
        "tests/ui/pass/remediation_r3_generic_struct.avo",
    ];

    for rel in pass_files {
        let report = run_file(rel);
        assert!(
            report.passed_count() >= 1,
            "expected at least one passing test in {rel}"
        );
        assert!(
            report.all_passed(),
            "expected all tests to pass in {rel}:\n{}",
            report.format_human()
        );
        let ai_json = report.to_ai_json_report();
        assert_eq!(ai_json.status, ReportStatus::Ok);
        let value = ai_json.to_json_value().unwrap();
        assert_eq!(validate_v1_schema(&value), Ok(()));
    }
}

#[test]
fn jit_bank_contract_emits_e3012_snapshot() {
    let report = run_file("tests/ui/pass/bank_contract.avo");
    assert!(!report.all_passed());
    assert_eq!(report.failed_count(), 1);

    let ai_json = report.to_ai_json_report();
    assert_eq!(ai_json.status, ReportStatus::Error);
    assert_eq!(ai_json.diagnostics.len(), 1);
    assert_eq!(ai_json.diagnostics[0].code, "E3012");

    let value = ai_json.to_json_value().unwrap();
    assert_eq!(validate_v1_schema(&value), Ok(()));

    let mut settings = insta::Settings::clone_current();
    settings.set_snapshot_path(workspace_root().join("tests").join("ui").join("snapshots"));
    settings.set_prepend_module_to_snapshot(false);
    settings.bind(|| {
        insta::assert_json_snapshot!("jit_bank_contract", ai_json);
    });
}

#[test]
fn jit_runtime_contract_and_assert_failure_snapshots() {
    let fail_dir = workspace_root()
        .join("tests")
        .join("ui")
        .join("fail_runtime");
    let mut files: Vec<PathBuf> = fs::read_dir(&fail_dir)
        .unwrap()
        .filter_map(|e| {
            let p = e.ok()?.path();
            (p.extension().and_then(|s| s.to_str()) == Some("avo")).then_some(p)
        })
        .collect();
    files.sort();
    assert!(files.len() >= 3);

    let mut settings = insta::Settings::clone_current();
    settings.set_snapshot_path(workspace_root().join("tests").join("ui").join("snapshots"));
    settings.set_prepend_module_to_snapshot(false);

    settings.bind(|| {
        for path in &files {
            let stem = path.file_stem().unwrap().to_string_lossy().to_string();
            let file_name = path.file_name().unwrap().to_string_lossy().to_string();
            let rel = format!("tests/ui/fail_runtime/{file_name}");

            let report = run_file(&rel);
            assert!(!report.all_passed(), "expected failure in {rel}");
            let ai_json = report.to_ai_json_report();
            assert_eq!(ai_json.status, ReportStatus::Error);
            for diag in &ai_json.diagnostics {
                assert!(
                    diag.code.starts_with("E3"),
                    "expected E3xxx runtime diagnostic in {rel}, got {}",
                    diag.code
                );
            }
            let value = ai_json.to_json_value().unwrap();
            assert_eq!(validate_v1_schema(&value), Ok(()));

            insta::assert_json_snapshot!(format!("jit_{stem}"), ai_json);
        }
    });
}

#[test]
fn jit_node_fbip_hits_real_perceus_reuse_fast_path() {
    let before = avocet_rt::alloc_stats().reuse_hits;
    let report = run_file("tests/ui/pass/jit_node_fbip_native.avo");
    assert!(
        report.all_passed(),
        "expected jit_node_fbip_native.avo to pass:\n{}",
        report.format_human()
    );
    let after = avocet_rt::alloc_stats().reuse_hits;
    assert!(
        after >= before + 2,
        "expected >= 2 real Perceus FBIP reuse_hits from two increment_head calls (before={before}, after={after})"
    );
}

#[test]
fn jit_executes_all_alpha3_end_to_end_ui_files_with_zero_leaks() {
    let pass_dir = workspace_root().join("tests").join("ui").join("pass");
    let mut alpha3_files: Vec<PathBuf> = fs::read_dir(&pass_dir)
        .unwrap()
        .filter_map(|e| {
            let p = e.ok()?.path();
            let name = p.file_name()?.to_str()?;
            (name.starts_with("alpha3_") && name.ends_with(".avo")).then_some(p)
        })
        .collect();
    alpha3_files.sort();
    assert!(
        alpha3_files.len() >= 80,
        "expected >= 80 alpha3_*.avo JIT UI files, found {}",
        alpha3_files.len()
    );

    let outer = avocet_rt::AuditScope::enter();
    for path in &alpha3_files {
        let file_name = path.file_name().unwrap().to_string_lossy().to_string();
        let rel = format!("tests/ui/pass/{file_name}");
        let report = run_file(&rel);
        assert!(
            report.passed_count() >= 1,
            "expected at least one passing inline test in {rel}"
        );
        assert!(
            report.all_passed(),
            "expected all inline tests to pass in {rel}:\n{}",
            report.format_human()
        );
    }
    let audit = outer.finish();
    assert!(
        audit.is_clean(),
        "expected 0 leaked objects and 0 memory audit violations across all {} alpha3 JIT tests: {audit:?}",
        alpha3_files.len()
    );
}
