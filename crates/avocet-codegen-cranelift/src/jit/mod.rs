//! Cranelift JIT test runner (`avocet test`).

mod far_module;
mod symbols;

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use avocet_diag::SourceFile;
use avocet_hir::Ty;
use avocet_mir::{MirFn, MirProgram, MirTest};
use cranelift_codegen::ir::{AbiParam, Type, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::FunctionBuilderContext;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Linkage, Module};

use crate::TestOutcome;
use crate::TestRunReport;
use crate::cfg::{
    compile_native_cfg_body, compile_native_cfg_fn, compile_user_fn, use_fbip_cfg_path,
};
use crate::meta::{NativeExport, ProgramMeta, index_by_name, target_type_name};
use crate::prepare::{eval_consts, prepare_program};
use crate::runtime::{TaskTrapScope, Trap, TrapTable, clear_trap_state, take_trap};
use crate::runtime_abi::{RtFuncs, declare_runtime_funcs};
use crate::strings::{StringPool, StringSource};
use crate::support::ffi::{FfiLinkOptions, declare_foreign_fns};
use crate::support::ownership::{self as jit_ownership, MapDescriptorCache};
use crate::support::project as jit_project;
use crate::value_ops::clif_val_ty;

use far_module::FarJitModule;
use symbols::{load_foreign_symbols, register_runtime_symbols};

pub(crate) fn compile_and_run_tests(
    source: &SourceFile,
    raw_mir: &MirProgram,
    filter: Option<&str>,
    ffi: &FfiLinkOptions,
    show_stdout: bool,
) -> Result<TestRunReport, String> {
    let total_start = Instant::now();

    // Week 21: Monomorphize all generic function instantiations before Cranelift codegen.
    let mir = prepare_program(raw_mir);

    let mut flag_builder = settings::builder();
    flag_builder
        .set("use_colocated_libcalls", "false")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("is_pic", "false")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("opt_level", "speed")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("enable_llvm_abi_extensions", "true")
        .map_err(|e| format!("cranelift flag error: {e}"))?;

    let isa_builder =
        cranelift_native::builder().map_err(|e| format!("host ISA unavailable: {e}"))?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| format!("failed to build host ISA: {e}"))?;

    let mut jit_builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    register_runtime_symbols(&mut jit_builder);
    // Kept alive until the tests below have run: JIT code calls into these libraries.
    let _ffi_libs = load_foreign_symbols(&mut jit_builder, &mir, ffi)?;

    let mut module = FarJitModule(JITModule::new(jit_builder));
    let ptr_ty = module.target_config().pointer_type();
    let rt_funcs = declare_runtime_funcs(&mut module, false, false, show_stdout)?;
    let foreign_fns = declare_foreign_fns(&mut module, &mir, ptr_ty)?;

    // Check that it is possible to evaluate the top-level compile-time constants
    eval_consts(&mir)?;

    // Build struct & enum lookup tables
    let mut struct_by_name = HashMap::new();
    for (i, s) in mir.structs.iter().enumerate() {
        struct_by_name.insert(s.name.clone(), i);
    }
    let mut enum_by_name = HashMap::new();
    for (i, e) in mir.enums.iter().enumerate() {
        enum_by_name.insert(e.name.clone(), i);
    }

    // Declare all concrete (non-generic) user functions
    let mut fn_ids: Vec<Option<FuncId>> = Vec::with_capacity(mir.functions.len());
    for f in &mir.functions {
        if !f.sig.generic_params.is_empty() {
            fn_ids.push(None);
            continue;
        }
        let mut sig = module.make_signature();
        for p in &f.sig.params {
            let param_ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
            sig.params.push(AbiParam::new(param_ty));
        }
        sig.returns
            .push(AbiParam::new(clif_val_ty(&f.sig.return_type)));
        let symbol = format!("avocet_fn_{}_{}", f.sig.id.0, f.sig.name);
        let id = module
            .declare_function(&symbol, Linkage::Local, &sig)
            .map_err(|e| format!("failed to declare function '{}': {e}", f.sig.name))?;
        fn_ids.push(Some(id));
    }

    // Declare all concrete impl methods
    let mut methods: HashMap<(String, String), (FuncId, Ty, bool)> = HashMap::new();
    let mut method_entries: Vec<(FuncId, &MirFn)> = Vec::new();
    for (imp_idx, imp) in mir.impls.iter().enumerate() {
        if !imp.generic_params.is_empty() {
            continue;
        }
        let tname = target_type_name(&imp.target_type);
        for (m_idx, m) in imp.methods.iter().enumerate() {
            if !m.sig.generic_params.is_empty() {
                continue;
            }
            let mut sig = module.make_signature();
            for p in &m.sig.params {
                let param_ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
                sig.params.push(AbiParam::new(param_ty));
            }
            sig.returns
                .push(AbiParam::new(clif_val_ty(&m.sig.return_type)));
            let symbol = format!(
                "avocet_impl_{imp_idx}_{m_idx}_{}_{}",
                tname.replace('.', "_"),
                m.sig.name
            );
            let id = module
                .declare_function(&symbol, Linkage::Local, &sig)
                .map_err(|e| format!("failed to declare method '{tname}.{}': {e}", m.sig.name))?;
            let is_mut_self = m.sig.params.first().is_some_and(|p| p.is_self && p.is_mut);
            methods.insert(
                (tname.clone(), m.sig.name.clone()),
                (id, m.sig.return_type.clone(), is_mut_self),
            );
            method_entries.push((id, m));
        }
    }

    let mut meta = ProgramMeta {
        gpu_sites: HashMap::new(),
        structs: &mir.structs,
        struct_by_name,
        enums: &mir.enums,
        enum_by_name,
        methods,
        imported_fns: std::borrow::Cow::Owned(HashMap::new()),
        fn_ids,
        foreign_fns,
        owned_cfg_fns: HashSet::new(),
        cfg_callees: HashMap::new(),
        owned_params: Vec::new(),
        owned_method_params: HashMap::new(),
        imported_native: std::borrow::Cow::Owned(HashMap::new()),
        owned_imports: &mir.owned_imports,
        call_site_callees: HashSet::new(),
        release_planner: avocet_mir::ReleasePlanner::from_defs(&mir.structs, &mir.enums),
    };
    meta.select_owned_cfg(&mir.functions, &mir.impls);
    meta.set_call_site_callees(&mir);

    // Select matching tests
    let selected_tests: Vec<(usize, &MirTest)> = mir
        .tests
        .iter()
        .enumerate()
        .filter(|(_, t)| filter.is_none_or(|f| t.name.contains(f)))
        .collect();

    let mut test_func_ids: Vec<(String, FuncId)> = Vec::with_capacity(selected_tests.len());
    for (idx, test) in &selected_tests {
        let mut sig = module.make_signature();
        sig.returns.push(AbiParam::new(types::I64));
        let symbol = format!("avocet_test_{idx}");
        let id = module
            .declare_function(&symbol, Linkage::Local, &sig)
            .map_err(|e| format!("failed to declare test '{}': {e}", test.name))?;
        test_func_ids.push((test.name.clone(), id));
    }

    let mut traps = TrapTable::default();
    traps.register_mir_call_sites(0, &mir.call_sites);
    let mut string_pool = StringPool::default();
    let mut map_descriptors = MapDescriptorCache::default();
    let mut builder_ctx = FunctionBuilderContext::new();
    let mut ctx = module.make_context();

    // Compile all concrete user functions (using native FBIP CFG codegen when reuse_sites > 0!)
    for (idx, f) in mir.functions.iter().enumerate() {
        let Some(func_id) = meta.fn_ids[idx] else {
            continue;
        };
        if use_fbip_cfg_path(f) {
            compile_native_cfg_fn(
                &mut module,
                &mut ctx,
                &mut builder_ctx,
                func_id,
                f,
                &meta,
                &rt_funcs,
                &mut traps,
                StringSource::Jit(&mut string_pool),
                &mut map_descriptors,
                ptr_ty,
            )?;
        } else {
            compile_user_fn(
                &mut module,
                &mut ctx,
                &mut builder_ctx,
                func_id,
                f,
                &meta,
                &rt_funcs,
                &mut traps,
                StringSource::Jit(&mut string_pool),
                &mut map_descriptors,
                ptr_ty,
            )?;
        }
    }

    // Compile all impl methods
    for (func_id, m) in method_entries {
        compile_user_fn(
            &mut module,
            &mut ctx,
            &mut builder_ctx,
            func_id,
            m,
            &meta,
            &rt_funcs,
            &mut traps,
            StringSource::Jit(&mut string_pool),
            &mut map_descriptors,
            ptr_ty,
        )?;
    }

    // Compile selected tests
    let mut native_tests = Vec::with_capacity(test_func_ids.len());
    for ((_, test), (_, func_id)) in selected_tests.iter().zip(test_func_ids.iter()) {
        let native = compile_test_fn(
            &mut module,
            &mut ctx,
            &mut builder_ctx,
            *func_id,
            test,
            &meta,
            &rt_funcs,
            &mut traps,
            &mut string_pool,
            &mut map_descriptors,
            ptr_ty,
        )
        .map_err(|err| {
            builder_ctx = FunctionBuilderContext::new();
            test_compile_failure(source, test, &err)
        });
        native_tests.push(native);
    }

    module
        .finalize_definitions()
        .map_err(|e| format!("failed to finalize JIT definitions: {e}"))?;

    let compile_ms = total_start.elapsed().as_secs_f64() * 1000.0;

    // Execute every selected test natively (keeping `string_pool` alive throughout execution!)
    let _args = ProgramArgs::set(source.name());
    let mut outcomes = Vec::with_capacity(test_func_ids.len());
    let codes = test_func_ids
        .iter()
        .zip(&native_tests)
        .map(|((name, func_id), native)| {
            let native = *native.as_ref().ok()?;
            // `func_id` was declared with signature `() -> I64` and finalized by `module`.
            Some(CompiledTest {
                name,
                code: module.get_finalized_function(*func_id) as usize,
                native,
            })
        })
        .collect();
    let runs = execute_tests(codes)?;
    for (((name, _), native), run) in test_func_ids.into_iter().zip(native_tests).zip(runs) {
        // A test that did not compile fails alone; the others still run (LANG-10).
        let run = match native {
            Ok(_) => run.expect("a compiled test runs"),
            Err(diagnostic) => {
                outcomes.push(TestOutcome {
                    name,
                    passed: false,
                    duration_ms: 0.0,
                    diagnostic: Some(diagnostic),
                });
                continue;
            }
        };
        let diagnostic = run.trap.map(|trap| traps.to_diagnostic(source, trap));
        outcomes.push(TestOutcome {
            name,
            passed: diagnostic.is_none(),
            duration_ms: run.duration_ms,
            diagnostic,
        });
    }

    // Keep string pool alive until all JIT test calls complete.
    drop(string_pool);
    // Every test has returned and its allocation scope reclaimed its objects, so no code
    // pointer from this module is used again.
    #[allow(unsafe_code)]
    unsafe {
        module.0.free_memory()
    };

    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
    Ok(TestRunReport {
        outcomes,
        compile_ms,
        total_ms,
    })
}

/// The diagnostic of a test whose body code generation rejected: `E4017` at the test.
fn test_compile_failure(source: &SourceFile, test: &MirTest, err: &str) -> avocet_diag::Diagnostic {
    // A body the native ownership path rejected names what it rejected (FN-4).
    if jit_ownership::rejection(&test.cfg).is_some() {
        let mut diagnostic = jit_project::unsupported_body(source, &test.cfg, test.span);
        diagnostic.message = diagnostic.message.replace("in this body", "in this test");
        return diagnostic;
    }
    avocet_diag::Diagnostic::builder(
        avocet_diag::ErrorCode::E4017,
        format!("Native code generation does not support this test yet: {err}."),
    )
    .with_span(source.diagnostic_span(
        test.span,
        avocet_diag::SpanRole::Primary,
        Some("this test was not compiled; the other tests still run".to_string()),
        true,
    ))
    .build()
}

/// While alive, `std.env.args()` in JIT-run code reports `[program]`: a test sees its source
/// file as the program rather than the `avocet` command line that runs it.
struct ProgramArgs;

impl ProgramArgs {
    fn set(program: &str) -> Self {
        avocet_rt::sys::set_program_args(Some(vec![program.to_string()]));
        ProgramArgs
    }
}

impl Drop for ProgramArgs {
    fn drop(&mut self) {
        avocet_rt::sys::set_program_args(None);
    }
}

/// A test in the finalized JIT module.
struct CompiledTest<'a> {
    name: &'a str,
    /// The address of its `extern "C" fn() -> i64`.
    code: usize,
    native: bool,
}

struct TestRun {
    duration_ms: f64,
    trap: Option<Trap>,
}

/// Runs the tests that compiled one after another. They can run on another thread than the
/// caller, so a [`TestRun`] holds all that a report needs; no state of the thread outlives it.
fn execute_tests(tests: Vec<Option<CompiledTest<'_>>>) -> Result<Vec<Option<TestRun>>, String> {
    let run = |test: CompiledTest<'_>| {
        #[allow(unsafe_code)]
        let test_fn: extern "C" fn() -> i64 = unsafe {
            // SAFETY: the caller keeps the finalized module with this function alive.
            std::mem::transmute(test.code)
        };
        clear_trap_state();
        avocet_rt::prepare_map_counters_for_jit_test();
        let jit_scope = avocet_rt::JitAllocScope::enter();
        let run_start = Instant::now();
        let _ = test_fn();
        let duration_ms = run_start.elapsed().as_secs_f64() * 1000.0;
        avocet_rt::dump_map_counters_if_requested(Some(test.name));
        let audit = jit_scope.reclaim_and_finish();
        let trap = take_trap();
        check_jit_audit(test.name, &audit, trap.is_some(), test.native)?;
        Ok(TestRun { duration_ms, trap })
    };
    let _task_traps = TaskTrapScope::enter();
    avocet_diag::stack::with_program_stack(|| {
        tests
            .into_iter()
            .map(|test| test.map(run).transpose())
            .collect()
    })
}

/// A test whose body is emitted natively releases every value it allocates: it calls only
/// native, FBIP, scalar-only and `std.par` kernel functions, none of which leaks. Any
/// allocation reclaimed at teardown is then a leak, so the strict gate is the default for it.
/// A tree-MIR test body counts no references by design and is checked only on request.
/// `AVOCET_STRICT_ALLOC_AUDIT=1` applies the gate to every test and `=0` to none.
///
/// A trapped test unwinds without running its remaining `drop`s, so the values it still held
/// are reclaimed at teardown by design; the strict gate only applies to tests that finished.
fn check_jit_audit(
    name: &str,
    audit: &avocet_rt::AuditReport,
    trapped: bool,
    native: bool,
) -> Result<(), String> {
    let requested = std::env::var_os("AVOCET_STRICT_ALLOC_AUDIT");
    let strict = strict_alloc_gate(
        requested.as_ref().and_then(|value| value.to_str()),
        trapped,
        native,
    );
    if audit.double_free_attempts > 0
        || audit.layout_mismatches > 0
        || (strict && audit.reclaimed_on_teardown > 0)
    {
        return Err(format!(
            "avocet-rt memory audit failed in test '{name}': double_free={}, layout_mismatch={}, reclaimed_on_teardown={}",
            audit.double_free_attempts, audit.layout_mismatches, audit.reclaimed_on_teardown,
        ));
    }
    Ok(())
}

/// Whether a finished test must reclaim nothing at teardown (see `check_jit_audit`).
fn strict_alloc_gate(requested: Option<&str>, trapped: bool, native: bool) -> bool {
    !trapped
        && match requested {
            Some("1") => true,
            Some("0") => false,
            _ => native,
        }
}

/// Compiles a multi-module/multi-package Avocet project in a single Cranelift `JITModule`
/// and runs all matching inline `test` blocks across all modules with cross-module calls resolved.
pub(crate) fn compile_and_run_project_tests(
    modules: &[(String, &SourceFile, &MirProgram)],
    filter: Option<&str>,
    ffi: &FfiLinkOptions,
    show_stdout: bool,
) -> Result<TestRunReport, String> {
    if modules.len() == 1 {
        let (_, src, mir) = &modules[0];
        return compile_and_run_tests(src, mir, filter, ffi, show_stdout);
    }

    let total_start = Instant::now();
    let mono_mirs: Vec<MirProgram> = modules
        .iter()
        .map(|(_, _, raw)| prepare_program(raw))
        .collect();

    let mut flag_builder = settings::builder();
    flag_builder
        .set("use_colocated_libcalls", "false")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("is_pic", "false")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("opt_level", "speed")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("enable_llvm_abi_extensions", "true")
        .map_err(|e| format!("cranelift flag error: {e}"))?;

    let isa_builder =
        cranelift_native::builder().map_err(|e| format!("host ISA unavailable: {e}"))?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| format!("failed to build host ISA: {e}"))?;

    let mut jit_builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    register_runtime_symbols(&mut jit_builder);
    let mut _ffi_libs = Vec::with_capacity(modules.len());
    for (_, _, m) in modules {
        _ffi_libs.push(load_foreign_symbols(&mut jit_builder, m, ffi)?);
    }

    let mut jit_mod = FarJitModule(JITModule::new(jit_builder));
    let ptr_ty = jit_mod.target_config().pointer_type();
    let rt_funcs = declare_runtime_funcs(&mut jit_mod, false, false, show_stdout)?;

    struct DeclaredModule<'a> {
        mod_name: &'a str,
        fn_ids: Vec<Option<FuncId>>,
        methods: HashMap<(String, String), (FuncId, Ty, bool)>,
        method_entries: Vec<(FuncId, &'a MirFn)>,
        selected_tests: Vec<(String, FuncId, &'a MirTest)>,
    }

    let mut all_exported_fns: HashMap<(String, String), FuncId> = HashMap::new();
    // Every concrete impl method by `(module, impl, method)` index, for importers.
    let mut all_method_ids: HashMap<(usize, usize, usize), FuncId> = HashMap::new();
    // Each module sees the records, constants and methods of the others under qualified names.
    let project: Vec<(&str, &MirProgram)> = modules
        .iter()
        .zip(mono_mirs.iter())
        .map(|((name, _, _), mir)| (name.as_str(), mir))
        .collect();
    let mut declared_modules: Vec<DeclaredModule<'_>> = Vec::with_capacity(modules.len());

    // Pass 1: Declare all functions, impl methods, and tests across every module.
    for (m_idx, ((mod_name, _, _), mir)) in modules.iter().zip(mono_mirs.iter()).enumerate() {
        let safe_mod = mod_name.replace(['.', '-'], "_");
        eval_consts(mir)?;

        let mut fn_ids: Vec<Option<FuncId>> = Vec::with_capacity(mir.functions.len());
        for f in &mir.functions {
            if !f.sig.generic_params.is_empty() {
                fn_ids.push(None);
                continue;
            }
            let mut sig = jit_mod.make_signature();
            for p in &f.sig.params {
                let param_ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
                sig.params.push(AbiParam::new(param_ty));
            }
            sig.returns
                .push(AbiParam::new(clif_val_ty(&f.sig.return_type)));
            let symbol = format!("avocet_jit_m{m_idx}_{safe_mod}_fn_{}", f.sig.name);
            let id = jit_mod
                .declare_function(&symbol, Linkage::Local, &sig)
                .map_err(|e| {
                    format!(
                        "failed to declare project function '{mod_name}.{}': {e}",
                        f.sig.name
                    )
                })?;
            all_exported_fns.insert((mod_name.clone(), f.sig.name.clone()), id);
            fn_ids.push(Some(id));
        }

        let mut methods: HashMap<(String, String), (FuncId, Ty, bool)> = HashMap::new();
        let mut method_entries: Vec<(FuncId, &MirFn)> = Vec::new();
        for (imp_idx, imp) in mir.impls.iter().enumerate() {
            if !imp.generic_params.is_empty() {
                continue;
            }
            let tname = target_type_name(&imp.target_type);
            for (meth_idx, m) in imp.methods.iter().enumerate() {
                if !m.sig.generic_params.is_empty() {
                    continue;
                }
                let mut sig = jit_mod.make_signature();
                for p in &m.sig.params {
                    let param_ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
                    sig.params.push(AbiParam::new(param_ty));
                }
                sig.returns
                    .push(AbiParam::new(clif_val_ty(&m.sig.return_type)));
                let symbol = format!(
                    "avocet_jit_m{m_idx}_{safe_mod}_impl_{imp_idx}_{meth_idx}_{}_{}",
                    tname.replace(['.', '-'], "_"),
                    m.sig.name
                );
                let id = jit_mod
                    .declare_function(&symbol, Linkage::Local, &sig)
                    .map_err(|e| {
                        format!(
                            "failed to declare project method '{mod_name}::{tname}.{}': {e}",
                            m.sig.name
                        )
                    })?;
                let is_mut_self = m.sig.params.first().is_some_and(|p| p.is_self && p.is_mut);
                methods.insert(
                    (tname.clone(), m.sig.name.clone()),
                    (id, m.sig.return_type.clone(), is_mut_self),
                );
                all_method_ids.insert((m_idx, imp_idx, meth_idx), id);
                method_entries.push((id, m));
            }
        }

        let mut selected_tests: Vec<(String, FuncId, &MirTest)> = Vec::new();
        for (t_idx, test) in mir.tests.iter().enumerate() {
            let display_name = format!("{mod_name}::{}", test.name);
            if filter.is_some_and(|f| !display_name.contains(f) && !test.name.contains(f)) {
                continue;
            }
            let mut sig = jit_mod.make_signature();
            sig.returns.push(AbiParam::new(types::I64));
            let symbol = format!("avocet_jit_m{m_idx}_test_{t_idx}");
            let id = jit_mod
                .declare_function(&symbol, Linkage::Local, &sig)
                .map_err(|e| format!("failed to declare test '{display_name}': {e}"))?;
            selected_tests.push((display_name, id, test));
        }

        declared_modules.push(DeclaredModule {
            mod_name: mod_name.as_str(),
            fn_ids,
            methods,
            method_entries,
            selected_tests,
        });
    }

    let mut traps =
        TrapTable::for_project(modules.iter().map(|(name, _, _)| name.clone()).collect());
    for (m_idx, mir) in mono_mirs.iter().enumerate() {
        traps.register_mir_call_sites(m_idx, &mir.call_sites);
    }
    let mut string_pool = StringPool::default();
    let mut builder_ctx = FunctionBuilderContext::new();
    let mut ctx = jit_mod.make_context();
    let mut test_func_ids: Vec<(String, FuncId)> = Vec::new();
    let mut native_tests: Vec<Result<bool, avocet_diag::Diagnostic>> = Vec::new();
    let project_types: Vec<_> = (0..project.len())
        .map(|i| jit_project::project_types(i, &project))
        .collect();
    // Every module sees the native exports of every other one, also of modules compiled after
    // it: an instance a dependency compiles for its caller's type calls the caller's methods
    // back (`lib.first_name$app_2eUser` calls `app.User::name`). Selection only grows with
    // more native imports, so it is repeated until no module's exports change.
    let mut native_exports: HashMap<String, NativeExport> = HashMap::new();
    for _ in 0..=project.len() {
        let mut next = HashMap::new();
        for (m_idx, (decl, mir)) in declared_modules.iter().zip(mono_mirs.iter()).enumerate() {
            let (structs, enums) = &project_types[m_idx];
            let mut meta = ProgramMeta {
                gpu_sites: HashMap::new(),
                structs,
                struct_by_name: index_by_name(structs.iter().map(|s| s.name.as_str())),
                enums,
                enum_by_name: index_by_name(enums.iter().map(|e| e.name.as_str())),
                methods: decl.methods.clone(),
                imported_fns: std::borrow::Cow::Borrowed(&all_exported_fns),
                fn_ids: decl.fn_ids.clone(),
                foreign_fns: declare_foreign_fns(&mut jit_mod, mir, ptr_ty)?,
                owned_cfg_fns: HashSet::new(),
                cfg_callees: HashMap::new(),
                owned_params: Vec::new(),
                owned_method_params: HashMap::new(),
                imported_native: std::borrow::Cow::Borrowed(&native_exports),
                owned_imports: &mir.owned_imports,
                call_site_callees: HashSet::new(),
                release_planner: avocet_mir::ReleasePlanner::from_defs(structs, enums),
            };
            jit_project::add_foreign_methods(
                &jit_project::foreign_methods(m_idx, &project),
                |f| {
                    all_method_ids
                        .get(&(f.module, f.imp_idx, f.meth_idx))
                        .copied()
                },
                &mut meta.methods,
                &mut meta.owned_method_params,
            );
            meta.select_owned_cfg(&mir.functions, &mir.impls);
            next.extend(meta.native_exports(decl.mod_name, mir));
        }
        let stable = next.len() == native_exports.len()
            && next.keys().all(|k| native_exports.contains_key(k));
        native_exports = next;
        if stable {
            break;
        }
    }

    // Pass 2: Compile every module's functions, impl methods, and selected tests.
    for (m_idx, (decl, mir)) in declared_modules
        .into_iter()
        .zip(mono_mirs.iter())
        .enumerate()
    {
        traps.set_current_module(m_idx);
        let (structs, enums) = &project_types[m_idx];
        let mut meta = ProgramMeta {
            gpu_sites: HashMap::new(),
            structs,
            struct_by_name: index_by_name(structs.iter().map(|s| s.name.as_str())),
            enums,
            enum_by_name: index_by_name(enums.iter().map(|e| e.name.as_str())),
            methods: decl.methods,
            imported_fns: std::borrow::Cow::Borrowed(&all_exported_fns),
            fn_ids: decl.fn_ids,
            foreign_fns: declare_foreign_fns(&mut jit_mod, mir, ptr_ty)?,
            owned_cfg_fns: HashSet::new(),
            cfg_callees: HashMap::new(),
            owned_params: Vec::new(),
            owned_method_params: HashMap::new(),
            imported_native: std::borrow::Cow::Borrowed(&native_exports),
            owned_imports: &mir.owned_imports,
            call_site_callees: HashSet::new(),
            release_planner: avocet_mir::ReleasePlanner::from_defs(structs, enums),
        };
        jit_project::add_foreign_methods(
            &jit_project::foreign_methods(m_idx, &project),
            |f| {
                all_method_ids
                    .get(&(f.module, f.imp_idx, f.meth_idx))
                    .copied()
            },
            &mut meta.methods,
            &mut meta.owned_method_params,
        );
        meta.select_owned_cfg(&mir.functions, &mir.impls);
        meta.set_call_site_callees(mir);
        let mut map_descriptors = MapDescriptorCache::default();

        for (idx, f) in mir.functions.iter().enumerate() {
            let Some(func_id) = meta.fn_ids[idx] else {
                continue;
            };
            compile_user_fn(
                &mut jit_mod,
                &mut ctx,
                &mut builder_ctx,
                func_id,
                f,
                &meta,
                &rt_funcs,
                &mut traps,
                StringSource::Jit(&mut string_pool),
                &mut map_descriptors,
                ptr_ty,
            )?;
        }

        for (func_id, m) in decl.method_entries {
            compile_user_fn(
                &mut jit_mod,
                &mut ctx,
                &mut builder_ctx,
                func_id,
                m,
                &meta,
                &rt_funcs,
                &mut traps,
                StringSource::Jit(&mut string_pool),
                &mut map_descriptors,
                ptr_ty,
            )?;
        }

        for (display_name, func_id, test) in decl.selected_tests {
            let native = compile_test_fn(
                &mut jit_mod,
                &mut ctx,
                &mut builder_ctx,
                func_id,
                test,
                &meta,
                &rt_funcs,
                &mut traps,
                &mut string_pool,
                &mut map_descriptors,
                ptr_ty,
            )
            .map_err(|err| {
                builder_ctx = FunctionBuilderContext::new();
                test_compile_failure(modules[m_idx].1, test, &err)
            });
            test_func_ids.push((display_name, func_id));
            native_tests.push(native);
        }
    }

    jit_mod
        .finalize_definitions()
        .map_err(|e| format!("failed to finalize multi-module JIT definitions: {e}"))?;

    let compile_ms = total_start.elapsed().as_secs_f64() * 1000.0;
    let sources: Vec<&SourceFile> = modules.iter().map(|(_, s, _)| *s).collect();
    // Modules arrive dependencies first: the entry module is the program.
    let _args = ProgramArgs::set(sources.last().map_or("", |s| s.name()));

    let mut outcomes = Vec::with_capacity(test_func_ids.len());
    let codes = test_func_ids
        .iter()
        .zip(&native_tests)
        .map(|((name, func_id), native)| {
            let native = *native.as_ref().ok()?;
            // `func_id` was declared with signature `() -> I64` and finalized by `jit_mod`.
            Some(CompiledTest {
                name,
                code: jit_mod.get_finalized_function(*func_id) as usize,
                native,
            })
        })
        .collect();
    let runs = execute_tests(codes)?;
    for (((name, _), native), run) in test_func_ids.into_iter().zip(native_tests).zip(runs) {
        // A test that did not compile fails alone; the others still run (LANG-10).
        let run = match native {
            Ok(_) => run.expect("a compiled test runs"),
            Err(diagnostic) => {
                outcomes.push(TestOutcome {
                    name,
                    passed: false,
                    duration_ms: 0.0,
                    diagnostic: Some(diagnostic),
                });
                continue;
            }
        };
        let diagnostic = run
            .trap
            .map(|trap| traps.to_diagnostic_multi(&sources, trap));
        outcomes.push(TestOutcome {
            name,
            passed: diagnostic.is_none(),
            duration_ms: run.duration_ms,
            diagnostic,
        });
    }

    drop(string_pool);
    // Every test has returned and its allocation scope reclaimed its objects.
    #[allow(unsafe_code)]
    unsafe {
        jit_mod.0.free_memory()
    };

    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
    Ok(TestRunReport {
        outcomes,
        compile_ms,
        total_ms,
    })
}

/// Compiles one inline `test` on the native ownership CFG path and returns `Ok(true)`.
#[allow(clippy::too_many_arguments)]
fn compile_test_fn(
    module: &mut FarJitModule,
    ctx: &mut cranelift_codegen::Context,
    builder_ctx: &mut FunctionBuilderContext,
    func_id: FuncId,
    test: &MirTest,
    meta: &ProgramMeta<'_>,
    rt_funcs: &RtFuncs,
    traps: &mut TrapTable,
    string_pool: &mut StringPool,
    map_descriptors: &mut MapDescriptorCache,
    ptr_ty: Type,
) -> Result<bool, String> {
    if !jit_ownership::use_owned_cfg_test(&test.cfg, meta) {
        return Err(match jit_ownership::rejection(&test.cfg) {
            Some(rejection) => format!("{} is not supported yet", rejection.what),
            None => format!("test '{}' is not supported yet", test.name),
        });
    }
    compile_native_cfg_body(
        module,
        ctx,
        builder_ctx,
        func_id,
        &test.cfg,
        Some(&test.body),
        None,
        meta,
        rt_funcs,
        traps,
        StringSource::Jit(string_pool),
        map_descriptors,
        ptr_ty,
        false,
    )?;
    Ok(true)
}

#[cfg(test)]
mod strict_gate_tests {
    use super::strict_alloc_gate;

    #[test]
    fn native_tests_are_strict_by_default() {
        assert!(strict_alloc_gate(None, false, true));
        assert!(!strict_alloc_gate(None, false, false));
        assert!(!strict_alloc_gate(None, true, true));
    }

    #[test]
    fn the_environment_overrides_the_default() {
        assert!(strict_alloc_gate(Some("1"), false, false));
        assert!(!strict_alloc_gate(Some("0"), false, true));
        assert!(!strict_alloc_gate(Some("1"), true, false));
    }
}

#[cfg(test)]
mod call_site_jit_tests {
    use avocet_diag::{SourceFile, SpanRole};

    use crate::run_project_tests;

    #[test]
    fn jit_reports_nested_requires_ensures_and_internal_trap_via_hidden_call_site() {
        let std_src = SourceFile::new(
            "stdlib/std/example.avo",
            "fn inner(x: i64) -> i64\n    requires x > 0\n{\n    return x\n}\n\npub fn outer_req(x: i64) -> i64 {\n    return inner(x)\n}\n\npub fn bad_ensures(x: i64) -> i64\n    ensures result > 0\n{\n    return x\n}\n\npub fn add_overflow(x: i64) -> i64 {\n    return x + 1\n}\n",
        );
        let user_src = SourceFile::new(
            "main.avo",
            "use example\n\nfn user_req(x: i64) -> i64\n    requires x > 0\n{\n    return x\n}\n\ntest \"nested std requires\" {\n    let _ = example.outer_req(0)\n}\n\ntest \"std ensures\" {\n    let _ = example.bad_ensures(0)\n}\n\ntest \"std overflow\" {\n    let _ = example.add_overflow(9223372036854775807)\n}\n\ntest \"user requires unchanged\" {\n    let _ = user_req(0)\n}\n",
        );

        let std_parsed = avocet_parser::parse(&std_src);
        assert!(
            std_parsed.diagnostics.is_empty(),
            "{:?}",
            std_parsed.diagnostics
        );
        let user_parsed = avocet_parser::parse(&user_src);
        assert!(
            user_parsed.diagnostics.is_empty(),
            "{:?}",
            user_parsed.diagnostics
        );

        let project_hir = avocet_hir::lower_project(&[
            ("example".to_string(), &std_src, &std_parsed.program),
            ("main".to_string(), &user_src, &user_parsed.program),
        ]);
        assert!(
            project_hir.diagnostics.is_empty(),
            "{:?}",
            project_hir.diagnostics
        );

        let std_generics = avocet_mir::CrossModuleGenerics::for_module("std.example");
        let (std_mir, _) = avocet_mir::lower_module_with_generics(
            &std_src,
            &project_hir.modules["example"],
            &avocet_mir::ImportedModes::new(),
            &std_generics,
        );
        assert!(std_mir.diagnostics.is_empty(), "{:?}", std_mir.diagnostics);
        let mut std_program = std_mir.program;

        let imported_modes = avocet_mir::export_param_modes("example", &std_program);
        let user_mir = avocet_mir::lower_module_for_codegen(
            &user_src,
            &project_hir.modules["main"],
            &imported_modes,
        );
        assert!(
            user_mir.diagnostics.is_empty(),
            "{:?}",
            user_mir.diagnostics
        );
        let mut user_program = user_mir.program;

        avocet_mir::call_site::assign_module_number(&mut std_program, 1);
        avocet_mir::call_site::assign_module_number(&mut user_program, 2);
        avocet_mir::call_site::verify_project(&[
            ("example", &std_program),
            ("main", &user_program),
        ])
        .expect("call-site ABI matches");

        let report = run_project_tests(
            &[
                ("example".to_string(), &std_src, &std_program),
                ("main".to_string(), &user_src, &user_program),
            ],
            None,
        )
        .expect("JIT project test run");

        let by_name = |needle: &str| {
            report
                .outcomes
                .iter()
                .find(|o| o.name.ends_with(needle))
                .expect(needle)
                .diagnostic
                .as_ref()
                .expect("expected diagnostic")
        };

        // 1. Nested std -> std requires: primary = user call site (line 10), secondary = std contract.
        let nested = by_name("nested std requires");
        assert_eq!(nested.code, "E3012", "{nested:?}");
        assert_eq!(nested.spans[0].role, SpanRole::Primary);
        assert_eq!(
            (&*nested.spans[0].file, nested.spans[0].line),
            ("main.avo", 10)
        );
        assert_eq!(nested.spans[1].role, SpanRole::Secondary);
        assert_eq!(
            (&*nested.spans[1].file, nested.spans[1].line),
            ("stdlib/std/example.avo", 2)
        );

        // 2. std ensures: keeps std primary (line 12) and adds user call site (line 14) as secondary.
        let ensures = by_name("std ensures");
        assert_eq!(ensures.code, "E3013", "{ensures:?}");
        assert_eq!(ensures.spans[0].role, SpanRole::Primary);
        assert_eq!(
            (&*ensures.spans[0].file, ensures.spans[0].line),
            ("stdlib/std/example.avo", 12)
        );
        let ensures_caller = ensures.spans.last().unwrap();
        assert_eq!(ensures_caller.role, SpanRole::Secondary);
        assert_eq!(
            (&*ensures_caller.file, ensures_caller.line),
            ("main.avo", 14)
        );

        // 3. std internal overflow: keeps std primary (line 18) and adds user call site (line 18) as secondary.
        let overflow = by_name("std overflow");
        assert_eq!(overflow.code, "E3021", "{overflow:?}");
        assert_eq!(overflow.spans[0].role, SpanRole::Primary);
        assert_eq!(
            (&*overflow.spans[0].file, overflow.spans[0].line),
            ("stdlib/std/example.avo", 18)
        );
        assert_eq!(overflow.spans[1].role, SpanRole::Secondary);
        assert_eq!(
            (&*overflow.spans[1].file, overflow.spans[1].line),
            ("main.avo", 18)
        );

        // 4. User-only requires keeps legacy behavior unchanged.
        let user = by_name("user requires unchanged");
        assert_eq!(user.code, "E3012", "{user:?}");
        assert_eq!(user.spans[0].role, SpanRole::Primary);
        assert_eq!((&*user.spans[0].file, user.spans[0].line), ("main.avo", 22));
        assert_eq!(user.spans[1].role, SpanRole::Secondary);
        assert_eq!((&*user.spans[1].file, user.spans[1].line), ("main.avo", 4));
    }
}
