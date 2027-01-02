//! Avocet Mid-Level Intermediate Representation (MIR) and MVS static safety checks
//! (`E2041` exclusive mutable access and `E2042` immutability violation).

pub mod aliasing;
pub mod async_lower;
pub mod call_site;
pub mod capture_table;
pub mod cfg;
mod cfg_builder;
mod cfg_locals;
pub mod codegen_support;
pub mod contracts;
mod control_flow;
pub mod cross_module;
mod dominators;
pub mod escape;
pub mod fbip;
pub mod ffi_safety;
pub mod incremental;
pub mod inline;
pub mod invariants;
pub mod kernel_safety;
mod large_functions;
mod liveness;
pub mod map_value;
mod merge_bounds;
pub mod mir;
pub mod monomorph;
mod mvs;
pub mod par_kernel;
pub mod perceus;
pub mod project_types;
pub mod promote;
pub mod release_plan;
pub mod scoped_storage;
mod task_outline;
pub mod uniqueness;
pub mod value_eq_glue;

use avocet_diag::{AiJsonReport, Diagnostic, ErrorCode, Severity, SourceFile, SpanRole};
use avocet_hir::HirProgram;

pub use aliasing::*;
pub use async_lower::{
    AsyncFrameField, AsyncState, AsyncStateMachine, SuspendPoint, TaskScopeSite,
    run_async_and_task_scope_pass, ty_contains_task_capability,
};
pub use avocet_hir::source_method_name;
pub use capture_table::capture_table;
pub use cfg::*;
pub use cfg_builder::duration_unit_nanos;
pub use contracts::{ClauseFn, MirContract};
pub use control_flow::{ControlFlow, ControlFlowCache};
pub use cross_module::{
    CrossModuleGenerics, GenericInstance, ImportedModes, MAX_GENERIC_ROUNDS, export_param_modes,
};
pub use dominators::Dominators;
pub use escape::{
    MAX_STACK_LIST_ELEMS, RELEASE_MAX_STACK_LIST_ELEMS, run_escape_analysis_pass,
    run_escape_analysis_pass_with_limit,
};
pub use fbip::run_fbip_and_elision_pass;
pub use ffi_safety::{run_ffi_safety_pass, visit_block_exprs, visit_block_stmts};
pub use incremental::{
    CheckedMirModule, FnMirFingerprint, FnMirLoc, MirIncrementalStats,
    compute_program_fingerprints, hash_mir_fn, lower_module_mir, mir_incremental_stats,
    reset_mir_incremental_stats,
};
pub use inline::{InliningStats, MAX_INLINE_EXPR_NODES, MAX_INLINE_STMTS, run_hot_inlining_pass};
pub use kernel_safety::{is_device_scalar, run_kernel_safety_pass};
pub use large_functions::LARGE_FUNCTION_INSTS;
pub use map_value::{MapValuePlan, MapValuePlanner, UnsupportedMapValue};
pub use mir::*;
pub use monomorph::monomorphize_program;
pub use par_kernel::{
    ImportedKernelFns, KernelFnRejection, KernelFnTemplate, export_kernel_fns, hir_uses_std_par,
};
pub use perceus::{needs_rc, run_perceus_pass};
pub use promote::{
    PromoteFieldStep, PromoteFnSpec, PromoteTypeKind, PromoteVariantStep, PromotedCapture,
    SpawnBoundaryPromotion, promote_fn_name_for_ty, run_atomic_promotion_pass,
};
pub use release_plan::{
    ReleaseClass, ReleaseId, ReleaseNode, ReleasePlan, ReleasePlanner, RuntimeRelease,
    StoredScopedValue, UnsupportedRelease, VariantBox, find_stored_scoped, is_scoped_capability,
    native_callable_value, scoped_capability_kind, stored_scoped_capability,
};
pub use scoped_storage::run_scoped_storage_pass;
pub use uniqueness::run_make_unique_pass;

/// Output of lowering typed HIR into MIR and verifying MVS memory safety rules.
#[derive(Clone, Debug)]
pub struct MirResult {
    pub program: MirProgram,
    pub diagnostics: Vec<Diagnostic>,
}

impl MirResult {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }

    pub fn to_ai_json_report(&self) -> AiJsonReport {
        AiJsonReport::from_diagnostics(self.diagnostics.clone())
    }
}

/// Lowers typed HIR to MIR and runs MVS exclusive mutable access (`E2041`)
/// and immutability (`E2042`) checks.
pub fn lower_and_check(source: &SourceFile, hir: &HirProgram) -> MirResult {
    lower_with_imports(
        source,
        hir,
        &std::collections::HashMap::new(),
        false,
        &CrossModuleGenerics::default(),
        &ImportedKernelFns::new(),
        false,
    )
    .result
}

struct LoweredMir {
    result: MirResult,
    requests: Vec<GenericInstance>,
    e5010_kernels: std::collections::HashSet<avocet_diag::ByteSpan>,
    kernel_rejections: std::collections::HashMap<avocet_diag::ByteSpan, KernelFnRejection>,
}

fn lower_with_imports(
    source: &SourceFile,
    hir: &HirProgram,
    imported_modes: &ImportedModes,
    for_codegen: bool,
    generics: &CrossModuleGenerics,
    imported_kernels: &ImportedKernelFns,
    wasm: bool,
) -> LoweredMir {
    // Instances of this module's generics may use other modules' types.
    let with_foreign;
    let hir = if generics.instances.is_empty() {
        hir
    } else {
        let mut extended = hir.clone();
        generics.add_foreign_types(&mut extended.imported_structs, &mut extended.imported_enums);
        with_foreign = extended;
        &with_foreign
    };
    let mut builder = mvs::MirBuilder::new(source, hir, &generics.module);
    let mut program = builder.lower_and_verify(hir);
    generics.add_impl_fns(&mut program);
    inline::run_hot_inlining_pass(source, &mut program, true);
    async_lower::run_async_and_task_scope_pass(source, &mut program, &mut builder.diagnostics);
    ffi_safety::run_ffi_safety_pass(source, &program, &mut builder.diagnostics);
    scoped_storage::run_scoped_storage_pass(source, &program, &mut builder.diagnostics);
    let roots = cross_module::instance_roots(&program, generics);
    let generic_fns = scoped_storage::fn_names(&program);
    let mut endless = monomorphize_with_cfgs(source, &mut program, &roots);
    let e5010_kernels = kernel_safety::run_kernel_safety_pass_with_imports(
        source,
        &program,
        imported_kernels,
        &mut builder.diagnostics,
    );
    // A generic body can store a scope-bound type argument (RFC-0025 §4).
    scoped_storage::check_instances(source, &program, &generic_fns, &mut builder.diagnostics);
    for failure in &program.value_eq_errors {
        let op = if failure.op == avocet_parser::BinaryOp::Eq {
            "=="
        } else {
            "!="
        };
        builder.diagnostics.push(
            Diagnostic::builder(
                ErrorCode::E4001,
                format!(
                    "Equality operator '{op}' is not supported for concrete type '{}': {}.",
                    failure.operand_ty, failure.error
                ),
            )
            .with_span(source.diagnostic_span(
                failure.span,
                SpanRole::Primary,
                Some(failure.error.to_string()),
                true,
            ))
            .build(),
        );
    }
    // Expand non-recursive pure scalar user function calls inside `std.par` kernels in common
    // MIR so both native backends lower the exact same scalar kernel body.
    let kernel_expansion = par_kernel::expand_par_kernels_for_target(
        &mut program,
        imported_kernels,
        &e5010_kernels,
        wasm,
    );
    // Every plan is concrete now: generate the equality function of each compared type before
    // ownership analysis infers their borrowed parameters (DESIGN-FE-003).
    value_eq_glue::run_value_eq_glue_pass(source, &mut program);
    let (requests, endless_import) =
        cross_module::rewrite_imported_generic_calls(&mut program, generics);
    endless = endless.or(endless_import);
    if let Some(endless) = &endless {
        builder
            .diagnostics
            .push(endless_instances_diagnostic(source, endless));
    }
    if (!requests.is_empty() || kernel_expansion.changed) && !for_codegen {
        rebuild_cfgs(source, &mut program, false);
    }
    let call_site_imports = imported_modes
        .keys()
        .filter_map(|name| {
            name.strip_prefix(call_site::IMPORT_PREFIX)
                .map(str::to_owned)
        })
        .collect();
    if for_codegen {
        let value_targets = if generics.module.starts_with("std.") {
            call_site::required_functions(&program, &call_site_imports)
        } else {
            Default::default()
        };
        task_outline::outline_tasks(&mut program, &value_targets);
        rebuild_cfgs(source, &mut program, true);
    }
    call_site::propagate(&mut program, &generics.module, &call_site_imports);
    perceus::run_perceus_with_imports(&mut program, imported_modes);
    program.owned_imports = imported_modes
        .iter()
        .filter(|(_, modes)| modes.contains(&ParamOwnership::Owned))
        .map(|(name, _)| name.clone())
        .collect();
    fbip::run_fbip_with_imports(&mut program, imported_modes);
    promote::run_atomic_promotion_pass(&mut program);
    escape::run_escape_analysis_pass(&mut program);
    uniqueness::run_make_unique_pass(&mut program);
    fbip::run_string_append_pass(&mut program);
    LoweredMir {
        result: MirResult {
            program,
            diagnostics: builder.diagnostics,
        },
        requests,
        e5010_kernels,
        kernel_rejections: kernel_expansion.rejections,
    }
}

/// Specializes generic calls, then rebuilds every CFG body from its tree body so callers name
/// the specializations and each specialization is analysed with its concrete types.
/// Programs without generic calls are left untouched, and so is one that needs endless instances,
/// which returns the call that does.
fn monomorphize_with_cfgs(
    source: &SourceFile,
    program: &mut MirProgram,
    roots: &[cross_module::InstanceRoot],
) -> Option<monomorph::EndlessInstances> {
    let count =
        |p: &MirProgram| p.functions.len() + p.impls.iter().map(|i| i.methods.len()).sum::<usize>();
    let before = count(program);
    let (mono, endless) = monomorph::monomorphize_with_roots(program, roots);
    if endless.is_some() || count(&mono) == before {
        return endless;
    }
    *program = mono;
    rebuild_cfgs(source, program, false);
    None
}

/// `E4031`: a generic function reaches itself with an ever larger type.
fn endless_instances_diagnostic(
    source: &SourceFile,
    endless: &monomorph::EndlessInstances,
) -> Diagnostic {
    let function = &endless.function;
    Diagnostic::builder(
        ErrorCode::E4031,
        format!(
            "Generic function '{function}' needs endless instances: its type argument grows with each call."
        ),
    )
    .with_span(source.diagnostic_span(
        endless.span,
        SpanRole::Primary,
        Some(format!(
            "this call of '{function}' uses a larger type each time the generic function is compiled"
        )),
        true,
    ))
    .build()
}

fn rebuild_cfgs(source: &SourceFile, program: &mut MirProgram, native_tasks: bool) {
    let fn_sigs: Vec<avocet_hir::FnSig> = program.functions.iter().map(|f| f.sig.clone()).collect();
    let mut ctx = cfg_builder::CfgLoweringContext::new(
        source,
        &fn_sigs,
        &program.structs,
        &program.enums,
        (&program.imported_structs, &program.imported_enums),
        &program.invariant_fns,
    );
    ctx.native_tasks = native_tasks;
    for f in &mut program.functions {
        let name = f.cfg.name.clone();
        f.cfg = ctx.build_fn_cfg(name, &f.sig, &f.locals, &f.contracts, &f.body);
    }
    for imp in &mut program.impls {
        for m in &mut imp.methods {
            let name = m.cfg.name.clone();
            m.cfg = ctx.build_fn_cfg(name, &m.sig, &m.locals, &m.contracts, &m.body);
        }
    }
    for t in &mut program.tests {
        t.cfg = ctx.build_test_cfg(&t.name, &t.locals, &t.body);
    }
}

/// [`lower_and_check`] plus `E4017` (`not_yet_compiled`) for constructs that type-check but that
/// code generation does not implement yet (map literals, closure and function values).
///
/// Front ends that go on to run or build the program (`avocet check`/`test`/`run`/`build`, MCP,
/// LSP) use this, so a program they accept also compiles. Analyses of check-only programs keep
/// using [`lower_and_check`].
pub fn lower_and_check_for_codegen(source: &SourceFile, hir: &HirProgram) -> MirResult {
    lower_module_for_codegen(source, hir, &std::collections::HashMap::new())
}

/// Lowers and checks a single module for the WASM target.
pub fn lower_and_check_for_wasm(source: &SourceFile, hir: &HirProgram) -> MirResult {
    lower_module_with_generics_and_kernels_for_target(
        source,
        hir,
        &ImportedModes::new(),
        &CrossModuleGenerics::default(),
        &ImportedKernelFns::new(),
        true,
    )
    .0
}

/// Lowers a module after its dependencies have inferred the argument modes of their exports.
pub fn lower_module_for_codegen(
    source: &SourceFile,
    hir: &HirProgram,
    imported_modes: &ImportedModes,
) -> MirResult {
    lower_module_with_generics(source, hir, imported_modes, &CrossModuleGenerics::default()).0
}

/// [`lower_and_check_for_codegen`] with exported kernel function summaries from dependency
/// modules (used by MCP/LSP incremental checking).
pub fn lower_and_check_with_kernels(
    source: &SourceFile,
    hir: &HirProgram,
    imported_kernels: &ImportedKernelFns,
) -> MirResult {
    lower_module_with_generics_and_kernels(
        source,
        hir,
        &std::collections::HashMap::new(),
        &CrossModuleGenerics::default(),
        imported_kernels,
    )
    .0
}

/// [`lower_module_for_codegen`] for a module of a multi-module program: calls to other modules'
/// generic functions name concrete instances, returned for the driver to request from their
/// modules, and `generics.instances` of this module's own generics are exported.
pub fn lower_module_with_generics(
    source: &SourceFile,
    hir: &HirProgram,
    imported_modes: &ImportedModes,
    generics: &CrossModuleGenerics,
) -> (MirResult, Vec<GenericInstance>) {
    lower_module_with_generics_and_kernels(
        source,
        hir,
        imported_modes,
        generics,
        &ImportedKernelFns::new(),
    )
}

/// [`lower_module_with_generics`] with exported kernel function summaries from dependency
/// modules for `std.par` kernel expansion and validation.
pub fn lower_module_with_generics_and_kernels(
    source: &SourceFile,
    hir: &HirProgram,
    imported_modes: &ImportedModes,
    generics: &CrossModuleGenerics,
    imported_kernels: &ImportedKernelFns,
) -> (MirResult, Vec<GenericInstance>) {
    lower_module_with_generics_and_kernels_for_target(
        source,
        hir,
        imported_modes,
        generics,
        imported_kernels,
        false,
    )
}

/// Lowers a module for native or WASM code generation.
pub fn lower_module_with_generics_and_kernels_for_target(
    source: &SourceFile,
    hir: &HirProgram,
    imported_modes: &ImportedModes,
    generics: &CrossModuleGenerics,
    imported_kernels: &ImportedKernelFns,
    wasm: bool,
) -> (MirResult, Vec<GenericInstance>) {
    let mut lowered = lower_with_imports(
        source,
        hir,
        imported_modes,
        true,
        generics,
        imported_kernels,
        wasm,
    );
    codegen_support::run_codegen_support_pass_with_kernels(
        source,
        &lowered.result.program,
        &lowered.e5010_kernels,
        &lowered.kernel_rejections,
        &mut lowered.result.diagnostics,
    );
    large_functions::run_large_function_pass(
        source,
        &lowered.result.program,
        &mut lowered.result.diagnostics,
    );
    (lowered.result, lowered.requests)
}

#[cfg(test)]
mod tests {
    use super::*;
    use avocet_diag::SpanRole;

    #[test]
    fn detects_e2041_aliasing_with_primary_conflict_and_clone_patch() {
        let src = SourceFile::new(
            "bank_alias.avo",
            r#"pub fn transfer(from: mut i64, to: mut i64, amount: i64) -> i64
    requires amount > 0
    requires from >= amount
{
    from -= amount
    to += amount
    return to
}

test "aliasing" {
    let mut acc = 1000
    let _r = transfer(acc, acc, 300)
}
"#,
        );
        let parsed = avocet_parser::parse(&src);
        assert!(parsed.diagnostics.is_empty());
        let hir = avocet_hir::lower_and_check(&src, &parsed.program);
        assert!(hir.diagnostics.is_empty());

        let mir = lower_and_check(&src, &hir.program);
        assert_eq!(mir.diagnostics.len(), 1);
        let diag = &mir.diagnostics[0];
        assert_eq!(diag.code, "E2041");
        assert_eq!(diag.category, "aliasing_violation");
        assert_eq!(diag.spans.len(), 2);
        assert_eq!(diag.spans[0].role, SpanRole::Primary);
        assert_eq!(diag.spans[1].role, SpanRole::Conflict);
        assert_eq!(diag.context_symbols.len(), 1);
        assert_eq!(diag.context_symbols[0].name, "transfer");
        assert_eq!(diag.patches.len(), 2);
        assert_eq!(diag.patches[1].strategy, "clone_value");
        assert_eq!(diag.patches[1].edits[0].replacement, "acc.clone()");
    }

    #[test]
    fn a_cfg_name_identifies_one_binding() {
        let src = SourceFile::new(
            "shadow.avo",
            r#"pub fn f(x: i64) -> i64 {
    let mut xs = [x]
    let _t0 = xs.len
    if _t0 > 0 {
        let x = 1
        let mut xs = [x, x]
        xs.push(x)
    }
    xs.push(2)
    return xs.len
}
"#,
        );
        let parsed = avocet_parser::parse(&src);
        let hir = avocet_hir::lower_and_check(&src, &parsed.program);
        assert!(hir.diagnostics.is_empty());
        let mir = lower_and_check(&src, &hir.program);
        let cfg = &mir.program.functions[0].cfg;
        let names: Vec<&str> = cfg.locals.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["x", "xs", "_t0#2", "x#3", "xs#4"]);
        let insts = cfg.blocks.iter().flat_map(|bb| &bb.insts);
        let text: String = insts.map(|inst| format!("{inst}\n")).collect();
        assert!(text.contains("xs#4.push("), "{text}");
        assert!(text.contains(" xs.push("), "{text}");
        assert_eq!(
            source_callee("rows#4[i#12].items.push"),
            "rows[i].items.push"
        );
        assert_eq!(source_callee("xs.push"), "xs.push");
        assert_eq!(source_callee(".lib--Named-label"), ".label");
    }

    #[test]
    fn expands_user_functions_and_rejects_recursion_in_par_kernels() {
        let ok_src = SourceFile::new(
            "par_expand.avo",
            r#"use std.par

fn piecewise(x: f64) -> f64 {
    let t = x * 2.0
    if t < 0.0 {
        return 0.0
    }
    return t.clamp(0.0, 5.0)
}

pub fn run(xs: [f64]) -> [f64] {
    let t = 1.0
    return par.map(xs, |x| piecewise(x) + t)
}
"#,
        );
        let parsed = avocet_parser::parse(&ok_src);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let hir = avocet_hir::lower_and_check(&ok_src, &parsed.program);
        assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
        let mir = lower_and_check_for_codegen(&ok_src, &hir.program);
        assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);

        let rec_src = SourceFile::new(
            "par_rec.avo",
            r#"use std.par

fn fact(n: i64) -> i64 {
    if n <= 1 { return 1 }
    return n * fact(n - 1)
}

pub fn run(xs: [i64]) -> [i64] {
    return par.map(xs, |x| fact(x))
}
"#,
        );
        let parsed = avocet_parser::parse(&rec_src);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let hir = avocet_hir::lower_and_check(&rec_src, &parsed.program);
        assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
        let mir = lower_and_check_for_codegen(&rec_src, &hir.program);
        assert!(
            mir.diagnostics.iter().any(|d| d.code == "E5010"),
            "{:?}",
            mir.diagnostics
        );
    }
}
