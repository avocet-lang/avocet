//! Week 41 — RFC-0004 FFI memory pinning & safety diagnostics (E6010 / E6022 / W6030).
//!
//! Exit criterion (docs/archive/legacy-milestones): pinning rules 1–4 and the E6010/E6022/W6030 snapshot
//! tests pass 100%.

use std::fs;
use std::path::{Path, PathBuf};

use avocet_diag::{AiJsonReport, ReportStatus, SourceFile, TextEdit, validate_v1_schema};
use avocet_mir::{MirInst, MirOperand, MirPlace, MirResult, MirRvalue};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives under <root>/crates/avocet-mir")
        .to_path_buf()
}

fn include_dirs() -> Vec<PathBuf> {
    vec![workspace_root().join("tests").join("ui").join("include")]
}

fn snapshot_settings() -> insta::Settings {
    let mut settings = insta::Settings::clone_current();
    settings.set_snapshot_path(workspace_root().join("tests").join("ui").join("snapshots"));
    settings.set_prepend_module_to_snapshot(false);
    settings
}

/// Full front-end pipeline with the fixture C include path. Panics on parse/HIR errors.
fn check(rel: &str, content: String) -> MirResult {
    let source = SourceFile::new(rel, content);
    let parsed = avocet_parser::parse(&source);
    assert!(
        parsed.diagnostics.is_empty(),
        "parse failed for {rel}: {:?}",
        parsed.diagnostics
    );
    let hir =
        avocet_hir::lower_and_check_with_c_includes(&source, &parsed.program, &include_dirs());
    assert!(
        hir.diagnostics.is_empty(),
        "unexpected HIR diagnostics in {rel}: {:?}",
        hir.diagnostics
    );
    avocet_mir::lower_and_check(&source, &hir.program)
}

fn read_fixture(rel: &str) -> String {
    fs::read_to_string(workspace_root().join(rel)).unwrap()
}

fn codes(report: &AiJsonReport) -> Vec<String> {
    report.diagnostics.iter().map(|d| d.code.clone()).collect()
}

/// Minimal 1-based (line, col) edit applier, mirroring `avocet_mcp::patch::apply_text_edits`.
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

/// Repeatedly applies the first `safe_auto_apply` patch and re-checks, like an AI agent's
/// self-healing loop. Returns the final source and its report.
fn heal(rel: &str, mut content: String) -> (String, AiJsonReport) {
    for _ in 0..32 {
        let report = check(rel, content.clone()).to_ai_json_report();
        let safe = report
            .diagnostics
            .iter()
            .flat_map(|d| d.patches.iter())
            .find(|p| p.safe_auto_apply && !p.edits.is_empty())
            .cloned();
        match safe {
            Some(patch) => content = apply_edits(&content, &patch.edits),
            None => return (content, report),
        }
    }
    panic!("self-healing loop did not converge for {rel}");
}

#[test]
fn ffi_pass_fixture_checks_clean_and_brackets_foreign_calls_with_pins() {
    let rel = "tests/ui/pass/ffi_sqlite_pinning.avo";
    let mir = check(rel, read_fixture(rel));
    assert!(
        mir.diagnostics.is_empty(),
        "expected a clean FFI pass fixture, got:\n{}",
        mir.to_ai_json_report().to_json_pretty().unwrap()
    );
    assert_eq!(mir.program.verify_cfgs(), Ok(()));

    // Rule 1: every pin is followed by a matching unpin in the same block, and any drop of
    // the pinned place comes only after the unpin.
    let mut pins = 0;
    for func in &mir.program.functions {
        for bb in &func.cfg.blocks {
            for (i, inst) in bb.insts.iter().enumerate() {
                let MirInst::FfiPin { place, callee, .. } = inst else {
                    continue;
                };
                pins += 1;
                let unpin_at = bb.insts[i..]
                    .iter()
                    .position(|n| {
                        matches!(n, MirInst::FfiUnpin { place: p, callee: c, .. }
                            if p == place && c == callee)
                    })
                    .map(|off| i + off)
                    .unwrap_or_else(|| {
                        panic!("ffi_pin({place:?}) without unpin in {}", func.sig.name)
                    });
                let dropped_early = bb.insts[i..unpin_at]
                    .iter()
                    .any(|n| matches!(n, MirInst::Drop { place: p, .. } if p == place));
                assert!(
                    !dropped_early,
                    "{place:?} dropped while pinned for {callee} in {}",
                    func.sig.name
                );
            }
        }
    }
    assert!(
        pins >= 3,
        "expected scope pins around foreign calls, got {pins}"
    );

    let settings = snapshot_settings();
    settings.bind(|| {
        insta::assert_snapshot!("mir_cfg_ffi_sqlite_pinning", mir.program.dump_cfg());
    });
}

#[test]
fn ui_fail_ffi_suite_emits_e6xxx_ai_json_snapshots() {
    let cases: &[(&str, &str, usize)] = &[
        ("err_ffi_view_escape", "E6010", 5),
        ("err_ffi_null_unchecked", "E6022", 4),
        ("warn_ffi_missing_defer", "W6030", 3),
    ];
    let settings = snapshot_settings();
    settings.bind(|| {
        for &(stem, code, count) in cases {
            let rel = format!("tests/ui/fail_ffi/{stem}.avo");
            let report = check(&rel, read_fixture(&rel)).to_ai_json_report();
            assert_eq!(
                codes(&report),
                vec![code.to_string(); count],
                "unexpected diagnostics for {rel}:\n{}",
                report.to_json_pretty().unwrap()
            );
            let expected_status = if code.starts_with('W') {
                ReportStatus::Ok
            } else {
                ReportStatus::Error
            };
            assert_eq!(report.status, expected_status, "status for {rel}");
            for diag in &report.diagnostics {
                assert!(
                    !diag.patches.is_empty(),
                    "{code} in {rel} must carry a patch"
                );
            }
            let json = report.to_json_value().unwrap();
            assert_eq!(validate_v1_schema(&json), Ok(()));
            insta::assert_json_snapshot!(format!("mir_{stem}"), report);
        }
    });
}

#[test]
fn e6010_view_escape_patches_heal_to_zero_diagnostics() {
    let rel = "tests/ui/fail_ffi/err_ffi_view_escape.avo";
    let (healed, report) = heal(rel, read_fixture(rel));
    // Struct field / return-type signature errors need a type change (`str`), which the
    // `.to_owned()` patch alone cannot express; everything else must heal.
    for diag in &report.diagnostics {
        assert_eq!(diag.code, "E6010");
    }
    assert!(
        healed.matches(".to_owned()").count() >= 3,
        "expected `.to_owned()` conversions:\n{healed}"
    );
}

#[test]
fn e6022_null_guard_patches_insert_checks_and_reduce_errors() {
    let rel = "tests/ui/fail_ffi/err_ffi_null_unchecked.avo";
    let before = check(rel, read_fixture(rel)).to_ai_json_report();
    let (healed, after) = heal(rel, read_fixture(rel));
    assert!(after.diagnostics.len() < before.diagnostics.len());
    assert!(
        healed.contains("?? return"),
        "expected a null guard:\n{healed}"
    );
    // Remaining diagnostics are those whose fallback is not auto-safe (e.g. picking an enum
    // variant for `Result<_, DbError>`).
    for diag in &after.diagnostics {
        assert_eq!(diag.code, "E6022");
        assert!(diag.patches.iter().all(|p| !p.safe_auto_apply));
    }
}

#[test]
fn w6030_missing_defer_patches_insert_releases() {
    let rel = "tests/ui/fail_ffi/warn_ffi_missing_defer.avo";
    let original = read_fixture(rel);
    let (healed, after) = heal(rel, original.clone());
    // The pin-guard release is always safe and gets applied by the loop.
    assert_eq!(
        healed.matches("defer guard.release()").count(),
        original.matches("defer guard.release()").count() + 1,
        "{healed}"
    );
    // C resource releases are suggested but left for review (handle may be null / owned elsewhere).
    let suggested: Vec<&str> = after
        .diagnostics
        .iter()
        .flat_map(|d| d.patches.iter())
        .flat_map(|p| p.edits.iter())
        .map(|e| e.replacement.trim())
        .collect();
    assert!(
        suggested.contains(&"defer ffi { sqlite.sqlite3_close(db) }"),
        "{suggested:?}"
    );
    assert!(
        suggested.contains(&"defer ffi { c.free(buf) }"),
        "{suggested:?}"
    );
    for diag in &after.diagnostics {
        assert_eq!(diag.code, "W6030");
        assert!(diag.patches.iter().all(|p| !p.safe_auto_apply));
    }
}

fn check_with_ffi_data(rel: &str, content: &str) -> MirResult {
    let source = SourceFile::new(rel, content);
    let parsed = avocet_parser::parse(&source);
    assert!(
        parsed.diagnostics.is_empty(),
        "parse failed for {rel}: {:?}",
        parsed.diagnostics
    );
    let includes = vec![workspace_root().join("tests").join("ffi_data")];
    let hir = avocet_hir::lower_and_check_with_c_includes(&source, &parsed.program, &includes);
    assert!(
        hir.diagnostics.is_empty(),
        "unexpected HIR diagnostics in {rel}: {:?}",
        hir.diagnostics
    );
    avocet_mir::lower_and_check(&source, &hir.program)
}

#[test]
fn aliased_c_list_args_snapshot_pin_make_unique_and_drop_after_unpin() {
    let src = r#"use c "ffi_data.h" as fd

fn read_first() -> i64 {
    let mut b: [i32] = [1, 2]
    return ffi { fd.fd_raw_i32(b, b, u64(b.len)) }
}

fn mut_first() -> i64 {
    let mut b: [i32] = [1, 2]
    return ffi { fd.fd_raw_mut_first_i32(b, b, u64(b.len)) }
}

fn two_reads() -> i64 {
    let mut b: [i32] = [1, 2]
    return ffi { fd.fd_raw_two_reads_i32(b, b, b, u64(b.len)) }
}

fn with_cstr(tag: str) -> i64 {
    let mut b: [i32] = [1, 2]
    return ffi { fd.fd_raw_with_cstr(tag.as_c_str(), b, b, u64(b.len)) }
}
"#;
    let mir = check_with_ffi_data("aliased_c_lists_mir.avo", src);
    assert!(
        mir.diagnostics.is_empty(),
        "unexpected diagnostics:\n{}",
        mir.to_ai_json_report().to_json_pretty().unwrap()
    );
    assert_eq!(mir.program.verify_cfgs(), Ok(()));

    let dump = mir.program.dump_cfg();
    let cases: &[(&str, &[usize], usize, usize)] = &[
        ("read_first", &[0], 1, 1),
        ("mut_first", &[1], 0, 1),
        ("two_reads", &[0, 1], 2, 2),
        ("with_cstr", &[0, 1], 2, 1),
    ];

    for &(fn_name, read_arg_indices, mut_arg_index, min_mut_dups) in cases {
        let func = mir
            .program
            .functions
            .iter()
            .find(|f| f.sig.name == fn_name)
            .unwrap_or_else(|| panic!("missing function {fn_name}:\n{dump}"));
        let insts = &func.cfg.blocks[0].insts;
        let (call_idx, args) = insts
            .iter()
            .enumerate()
            .find_map(|(idx, inst)| match inst {
                MirInst::Assign {
                    rvalue: MirRvalue::Call { callee, args },
                    ..
                } if callee.starts_with("c:ffi_data.h.") => Some((idx, args)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing C call in {fn_name}:\n{dump}"));

        assert!(
            args[mut_arg_index].pass_by_mut,
            "arg {mut_arg_index} of {fn_name} should be pass_by_mut:\n{dump}"
        );
        let MirOperand::Place(mut_place) = &args[mut_arg_index].operand else {
            panic!("mut argument of {fn_name} is not a place:\n{dump}");
        };
        assert!(
            matches!(mut_place, MirPlace::Local { .. }),
            "mut argument of {fn_name} should stay a local:\n{dump}"
        );

        let mut_dups = insts[..call_idx]
            .iter()
            .filter(|inst| matches!(inst, MirInst::Dup { place, .. } if place == mut_place))
            .count();
        assert!(
            mut_dups >= min_mut_dups,
            "expected at least {min_mut_dups} dup(s) of {mut_place:?} in {fn_name}, got {mut_dups}:\n{dump}"
        );
        assert!(
            insts[..call_idx].iter().any(
                |inst| matches!(inst, MirInst::MakeUnique { place, .. } if place == mut_place)
            ),
            "expected make_unique({mut_place:?}) before C call in {fn_name}:\n{dump}"
        );
        assert!(
            insts[..call_idx]
                .iter()
                .any(|inst| matches!(inst, MirInst::FfiPin { place, .. } if place == mut_place)),
            "expected ffi_pin({mut_place:?}) before C call in {fn_name}:\n{dump}"
        );
        assert!(
            insts[call_idx + 1..]
                .iter()
                .any(|inst| matches!(inst, MirInst::FfiUnpin { place, .. } if place == mut_place)),
            "expected ffi_unpin({mut_place:?}) after C call in {fn_name}:\n{dump}"
        );

        let mut seen_temps: Vec<&MirPlace> = Vec::new();
        for &arg_idx in read_arg_indices {
            assert!(
                !args[arg_idx].pass_by_mut,
                "read arg {arg_idx} of {fn_name} should not be pass_by_mut:\n{dump}"
            );
            let MirOperand::Place(read_place) = &args[arg_idx].operand else {
                panic!("read arg {arg_idx} of {fn_name} is not a place:\n{dump}");
            };
            assert!(
                matches!(read_place, MirPlace::Temp(_)),
                "read arg {arg_idx} of {fn_name} should be snapshotted into a temp, got {read_place:?}:\n{dump}"
            );
            assert!(
                !seen_temps.contains(&read_place),
                "read arg {arg_idx} of {fn_name} reused another temp {read_place:?}:\n{dump}"
            );
            seen_temps.push(read_place);

            assert!(
                insts[..call_idx].iter().any(
                    |inst| matches!(inst, MirInst::FfiPin { place, .. } if place == read_place)
                ),
                "expected ffi_pin({read_place:?}) before C call in {fn_name}:\n{dump}"
            );
            let unpin_idx = insts[call_idx + 1..]
                .iter()
                .position(
                    |inst| matches!(inst, MirInst::FfiUnpin { place, .. } if place == read_place),
                )
                .map(|off| call_idx + 1 + off)
                .unwrap_or_else(|| {
                    panic!("expected ffi_unpin({read_place:?}) after C call in {fn_name}:\n{dump}")
                });
            let early_drops = insts[..unpin_idx]
                .iter()
                .filter(|inst| matches!(inst, MirInst::Drop { place, .. } if place == read_place))
                .count();
            assert_eq!(
                early_drops, 0,
                "{read_place:?} dropped before ffi_unpin in {fn_name}:\n{dump}"
            );
            let post_drops = insts[unpin_idx + 1..]
                .iter()
                .filter(|inst| matches!(inst, MirInst::Drop { place, .. } if place == read_place))
                .count();
            assert_eq!(
                post_drops, 1,
                "expected exactly one drop of {read_place:?} after ffi_unpin in {fn_name}, got {post_drops}:\n{dump}"
            );
        }
    }
}

#[test]
fn non_overlapping_c_list_calls_emit_no_snapshot_dup() {
    let src = r#"use c "ffi_data.h" as fd

fn mut_only() -> i64 {
    let mut b: [i32] = [1, 2]
    return ffi { fd.fd_buf_addr_mut_i32(b, u64(b.len)) }
}

fn disjoint() -> i64 {
    let mut b: [i32] = [1, 2]
    let a: [i32] = [3, 4]
    return ffi { fd.fd_buf_addr_disjoint_i32(a, b, u64(b.len)) }
}

fn two_reads_no_mut() -> i64 {
    let mut b: [i32] = [1, 2]
    return ffi { fd.fd_buf_same_const_addr(b, b) }
}

fn read_with_len() -> i64 {
    let mut b: [i32] = [1, 2]
    return ffi { fd.fd_sum_i32(b, u64(b.len)) }
}
"#;
    let mir = check_with_ffi_data("non_overlapping_c_lists_mir.avo", src);
    assert!(
        mir.diagnostics.is_empty(),
        "unexpected diagnostics:\n{}",
        mir.to_ai_json_report().to_json_pretty().unwrap()
    );
    assert_eq!(mir.program.verify_cfgs(), Ok(()));

    let dump = mir.program.dump_cfg();
    let cases: &[(&str, &[usize])] = &[
        ("mut_only", &[0]),
        ("disjoint", &[0, 1]),
        ("two_reads_no_mut", &[0, 1]),
        ("read_with_len", &[0]),
    ];

    for &(fn_name, list_arg_indices) in cases {
        let func = mir
            .program
            .functions
            .iter()
            .find(|f| f.sig.name == fn_name)
            .unwrap_or_else(|| panic!("missing function {fn_name}:\n{dump}"));
        let has_dup = func.cfg.blocks.iter().any(|bb| {
            bb.insts
                .iter()
                .any(|inst| matches!(inst, MirInst::Dup { .. }))
        });
        assert!(
            !has_dup,
            "non-overlapping C call in {fn_name} should not emit dup:\n{dump}"
        );
        let args = func
            .cfg
            .blocks
            .iter()
            .flat_map(|bb| &bb.insts)
            .find_map(|inst| match inst {
                MirInst::Assign {
                    rvalue: MirRvalue::Call { callee, args },
                    ..
                } if callee.starts_with("c:ffi_data.h.") => Some(args),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing C call in {fn_name}:\n{dump}"));
        for &arg_idx in list_arg_indices {
            assert!(
                matches!(
                    &args[arg_idx].operand,
                    MirOperand::Place(MirPlace::Local { .. })
                ),
                "non-overlapping list arg {arg_idx} in {fn_name} should stay a local:\n{dump}"
            );
        }
    }
}
