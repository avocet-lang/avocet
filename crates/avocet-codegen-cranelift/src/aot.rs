//! Cranelift `cranelift-object` AOT object file (`.o` / `.obj`) compiler (Week 23).
//!
//! Reuses 100% of the monomorphization, Perceus FBIP CFG, contract, and expression lowering
//! pipeline from `jit.rs` while emitting relocatable native machine code and `.rodata` string
//! sections ready for static linking against `avocet-rt`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Instant;

use avocet_hir::{HirExpr, HirExprKind, HirPattern, HirPatternKind, Ty};
use avocet_mir::kernel_safety::kernel_arg_index;
use avocet_mir::{
    MirBlock, MirCallee, MirExpr, MirExprKind, MirFn, MirInst, MirOperand, MirProgram, MirRvalue,
    MirStmt, MirStringPart, MirTerminator,
};
use cranelift_codegen::ir::{AbiParam, InstBuilder, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{DataDescription, DataId, FuncId, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};

use crate::cfg::{
    compile_fbip_unique_leaf_fn, compile_native_cfg_fn, compile_user_fn, is_leaf_fbip_candidate,
    use_fbip_cfg_path,
};
use crate::meta::{NativeExport, ProgramMeta, index_by_name, target_type_name};
use crate::prepare::{eval_consts, is_native_builtin_import, prepare_program};
use crate::runtime::TrapTable;
use crate::runtime_abi::declare_runtime_funcs;
use crate::strings::{StringSource, static_string_data};
use crate::support::ffi::declare_foreign_fns;
use crate::support::ownership::{MapDescriptorCache, cfg_place_ty_with};
use crate::support::{contracts as jit_contracts, json as jit_json, project as jit_project};
use crate::value_ops::clif_val_ty;
use avocet_hir::const_eval::ConstVal;

/// Separates entry checks from a unique-owner FBIP leaf. The wrapper checks the original
/// preconditions before the leaf can overwrite the first argument.
fn contracted_fbip_body(f: &MirFn, mir: &MirProgram) -> Option<MirFn> {
    if f.contracts.is_empty() || f.cfg.rc_stats().reuse_sites != 1 {
        return None;
    }
    let name = target_type_name(&f.sig.params.first()?.ty);
    let def = mir.structs.iter().find(|s| s.name == name)?;
    if def.fields.iter().any(|f| avocet_mir::needs_rc(&f.ty)) {
        return None;
    }
    jit_contracts::without_requires(f)
        .filter(|body| use_fbip_cfg_path(body) && is_leaf_fbip_candidate(body))
}

/// Options controlling native `.o` / `.obj` emission via `cranelift-object`.
#[derive(Clone, Debug)]
pub struct ObjectOptions {
    /// Object module name embedded in symbol metadata.
    pub module_name: String,
    /// Require a `fn main()` entry point and emit exported `avocet_user_main() -> i64`.
    pub require_main: bool,
    /// Also emit C-ABI `main() -> i32` calling `avocet_user_main()` (for direct `cc` linking).
    pub emit_c_main: bool,
    /// Optional explicit Cranelift target triple for cross-compilation (e.g.
    /// `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin`, `riscv64gc-unknown-linux-gnu`,
    /// `x86_64-unknown-linux-gnu`). Uses the host ISA when `None`.
    pub target_triple: Option<String>,
    /// A mixed Release build (Week 93): the symbols (`avocet_fn_<id>_<name>`) of the functions
    /// an LLVM object defines. They are imported instead of compiled, and every other function
    /// is exported so that object can call it. Empty for a Cranelift-only object.
    pub llvm_symbols: HashSet<String>,
    /// The module's pack in the persistent Cranelift function cache (DESIGN-CG-007), or `None`
    /// to compile every function.
    pub function_cache: Option<std::path::PathBuf>,
}

impl Default for ObjectOptions {
    fn default() -> Self {
        Self {
            module_name: "avocet_aot".to_string(),
            require_main: true,
            emit_c_main: false,
            target_triple: None,
            llvm_symbols: HashSet::new(),
            function_cache: None,
        }
    }
}

fn build_target_isa(
    target_triple: Option<&str>,
    mut flag_builder: settings::Builder,
) -> Result<std::sync::Arc<dyn cranelift_codegen::isa::TargetIsa>, String> {
    flag_builder
        .set("enable_llvm_abi_extensions", "true")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    let flags = settings::Flags::new(flag_builder);
    match target_triple {
        Some(triple) => {
            let isa_builder = cranelift_codegen::isa::lookup_by_name(triple)
                .map_err(|e| format!("Cranelift target ISA '{triple}' unavailable: {e}"))?;
            isa_builder
                .finish(flags)
                .map_err(|e| format!("failed to configure target ISA '{triple}': {e}"))
        }
        None => {
            let isa_builder =
                cranelift_native::builder().map_err(|e| format!("host ISA unavailable: {e}"))?;
            isa_builder
                .finish(flags)
                .map_err(|e| format!("failed to build host ISA: {e}"))
        }
    }
}

/// Emitted native relocatable object file (`.o` / `.obj`) produced by `cranelift-object`.
#[derive(Clone, Debug)]
pub struct AotObjectArtifact {
    pub bytes: Vec<u8>,
    pub has_main: bool,
    pub compile_ms: f64,
    /// The module's functions that native bodies of dependent modules may call
    /// (see `ProgramMeta::native_exports`).
    pub native_exports: HashMap<String, NativeExport>,
    /// How the function cache served this object's functions; `None` without a cache.
    pub cache_use: Option<crate::object_cache::CacheUse>,
}

type ImportedFnSigs = HashMap<(String, String), (Vec<(Ty, bool)>, Ty)>;

/// Compiles `raw_mir` into a native relocatable object file (`.o` on Unix, `.obj` on Windows).
pub(crate) fn compile_to_object(
    raw_mir: &MirProgram,
    opts: &ObjectOptions,
    fat: Option<&avocet_hal::FatBinary>,
) -> Result<AotObjectArtifact, String> {
    let start = Instant::now();
    let mir = prepare_program(raw_mir);

    let mut flag_builder = settings::builder();
    flag_builder
        .set("use_colocated_libcalls", "false")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("is_pic", "true")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("opt_level", "speed")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("preserve_frame_pointers", "false")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("enable_llvm_abi_extensions", "true")
        .map_err(|e| format!("cranelift flag error: {e}"))?;

    let isa = build_target_isa(opts.target_triple.as_deref(), flag_builder)?;

    let obj_builder = ObjectBuilder::new(
        isa,
        opts.module_name.clone(),
        cranelift_module::default_libcall_names(),
    )
    .map_err(|e| format!("failed to create Cranelift ObjectBuilder: {e}"))?;

    let mut module = ObjectModule::new(obj_builder);
    let ptr_ty = module.target_config().pointer_type();
    let rt_funcs = declare_runtime_funcs(&mut module, true, fat.is_some(), false)?;

    let const_values = eval_consts(&mir)?;

    // Pre-collect and emit every UTF-8 string literal into `.rodata` DataIds.
    let string_data_ids = emit_rodata_strings(&mut module, &mir, &mir.structs, &const_values)?;

    // Build struct & enum lookup tables.
    let mut struct_by_name = HashMap::new();
    for (i, s) in mir.structs.iter().enumerate() {
        struct_by_name.insert(s.name.clone(), i);
    }
    let mut enum_by_name = HashMap::new();
    for (i, e) in mir.enums.iter().enumerate() {
        enum_by_name.insert(e.name.clone(), i);
    }

    // Declare all concrete (non-generic) user functions (plus zero-frame `$unique` leaf
    // specializations for pure FBIP updaters called with statically proven unique owners).
    let mut fn_ids: Vec<Option<FuncId>> = Vec::with_capacity(mir.functions.len());
    let mut unique_fbip_fns: HashMap<usize, FuncId> = HashMap::new();
    let mut contracted_fbip = HashMap::new();
    let mut main_fn_entry: Option<(FuncId, &MirFn)> = None;
    let mut llvm_fns: HashSet<usize> = HashSet::new();
    for (f_idx, f) in mir.functions.iter().enumerate() {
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
        let from_llvm = opts.llvm_symbols.contains(&symbol);
        let linkage = if from_llvm {
            Linkage::Import
        } else if opts.llvm_symbols.is_empty() {
            Linkage::Local
        } else {
            Linkage::Export
        };
        let id = module
            .declare_function(&symbol, linkage, &sig)
            .map_err(|e| format!("failed to declare AOT function '{}': {e}", f.sig.name))?;
        if from_llvm {
            llvm_fns.insert(f_idx);
        }
        let contracted_body = contracted_fbip_body(f, &mir);
        if !from_llvm
            && f.sig.name != "main"
            && (contracted_body.is_some() || use_fbip_cfg_path(f) && is_leaf_fbip_candidate(f))
        {
            let uniq_sym = format!("avocet_fn_{}_{}_unique", f.sig.id.0, f.sig.name);
            let uniq_id = module
                .declare_function(&uniq_sym, Linkage::Local, &sig)
                .map_err(|e| {
                    format!("failed to declare AOT unique FBIP fn '{}': {e}", f.sig.name)
                })?;
            unique_fbip_fns.insert(f_idx, uniq_id);
            if let Some(body) = contracted_body {
                let body_id = module
                    .declare_anonymous_function(&sig)
                    .map_err(|e| e.to_string())?;
                contracted_fbip.insert(f_idx, (body_id, body));
            }
        }
        if f.sig.name == "main" {
            if !f.sig.params.is_empty() {
                return Err("'fn main()' must not take parameters in AOT build".to_string());
            }
            main_fn_entry = Some((id, f));
        }
        fn_ids.push(Some(id));
    }

    if opts.require_main && main_fn_entry.is_none() {
        return Err(
            "cannot build executable: no 'fn main()' entry point found (use --emit-obj for library objects)"
                .to_string(),
        );
    }

    // Declare all concrete impl methods.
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
            // A mixed Release build imports the methods LLVM defines and exports the others.
            let from_llvm = opts.llvm_symbols.contains(&symbol);
            let linkage = if from_llvm {
                Linkage::Import
            } else if opts.llvm_symbols.is_empty() {
                Linkage::Local
            } else {
                Linkage::Export
            };
            let id = module
                .declare_function(&symbol, linkage, &sig)
                .map_err(|e| {
                    format!("failed to declare AOT method '{tname}.{}': {e}", m.sig.name)
                })?;
            let is_mut_self = m.sig.params.first().is_some_and(|p| p.is_self && p.is_mut);
            methods.insert(
                (tname.clone(), m.sig.name.clone()),
                (id, m.sig.return_type.clone(), is_mut_self),
            );
            if !from_llvm {
                method_entries.push((id, m));
            }
        }
    }

    let mut meta = ProgramMeta {
        gpu_sites: gpu_sites(fat, None),
        structs: &mir.structs,
        struct_by_name,
        enums: &mir.enums,
        enum_by_name,
        methods,
        imported_fns: std::borrow::Cow::Owned(HashMap::new()),
        fn_ids,
        foreign_fns: declare_foreign_fns(&mut module, &mir, ptr_ty)?,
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

    let mut builder_ctx = FunctionBuilderContext::new();
    let mut ctx = module.make_context();
    let mut map_descriptors = MapDescriptorCache::default();

    // Compile all concrete user functions (using native FBIP CFG codegen when reuse_sites > 0).
    for (idx, f) in mir.functions.iter().enumerate() {
        let Some(func_id) = meta.fn_ids[idx] else {
            continue;
        };
        if llvm_fns.contains(&idx) {
            continue;
        }
        if let Some(&uniq_id) = unique_fbip_fns.get(&idx) {
            let (leaf_id, leaf) = contracted_fbip
                .get(&idx)
                .map_or((uniq_id, f), |(id, body)| (*id, body));
            compile_fbip_unique_leaf_fn(
                &mut module,
                &mut ctx,
                &mut builder_ctx,
                leaf_id,
                leaf,
                &meta,
                &rt_funcs,
                &mut TrapTable::default(),
                &string_data_ids,
                ptr_ty,
            )?;
            if leaf_id != uniq_id {
                jit_contracts::compile_requires_wrapper(
                    &mut module,
                    &mut ctx,
                    &mut builder_ctx,
                    uniq_id,
                    f,
                    leaf_id,
                    &meta,
                    &rt_funcs,
                    &mut TrapTable::default(),
                    true,
                    ptr_ty,
                )?;
            }
        }
        if use_fbip_cfg_path(f) {
            compile_native_cfg_fn(
                &mut module,
                &mut ctx,
                &mut builder_ctx,
                func_id,
                f,
                &meta,
                &rt_funcs,
                &mut TrapTable::default(),
                StringSource::Aot(&string_data_ids),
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
                &mut TrapTable::default(),
                StringSource::Aot(&string_data_ids),
                &mut map_descriptors,
                ptr_ty,
            )?;
        }
    }

    // Compile all concrete impl methods.
    for (func_id, m) in method_entries {
        compile_user_fn(
            &mut module,
            &mut ctx,
            &mut builder_ctx,
            func_id,
            m,
            &meta,
            &rt_funcs,
            &mut TrapTable::default(),
            StringSource::Aot(&string_data_ids),
            &mut map_descriptors,
            ptr_ty,
        )?;
    }

    // Emit exported `avocet_user_main() -> i64` (and optional C `main() -> i32`) when `fn main` exists.
    let hal_data = emit_hal_sections(&mut module, fat)?;
    let call_site_table = emit_call_site_table(&mut module, [&mir])?;
    let has_main = main_fn_entry.is_some();
    if let Some((main_fid, main_fn)) = main_fn_entry {
        let user_main_id = emit_user_main_wrapper(
            &mut module,
            &mut ctx,
            &mut builder_ctx,
            main_fid,
            &main_fn.sig.return_type,
            hal_data,
            call_site_table,
        )?;
        if opts.emit_c_main {
            emit_c_main_wrapper(&mut module, &mut ctx, &mut builder_ctx, user_main_id)?;
        }
    }

    let product = module.finish();
    let bytes = product
        .emit()
        .map_err(|e| format!("failed to emit native object file: {e}"))?;

    let compile_ms = start.elapsed().as_secs_f64() * 1000.0;
    Ok(AotObjectArtifact {
        bytes,
        has_main,
        compile_ms,
        native_exports: HashMap::new(),
        cache_use: None,
    })
}

fn safe_symbol_segment(name: &str) -> String {
    name.replace(['.', '-'], "_")
}

fn module_symbol_segment(name: &str) -> String {
    use std::fmt::Write as _;
    let mut encoded = String::with_capacity(name.len() * 2);
    for byte in name.bytes() {
        let _ = write!(encoded, "{byte:02x}");
    }
    encoded
}

/// Compiles one module of a multi-package/multi-module project into a native `.o`/`.obj` file.
///
/// Exports every concrete function under `avocet_mod_<mod>_fn_<name>`, imports cross-module
/// calls (`MirCallee::ImportedFunction`) under the matching symbol convention, and emits
/// `avocet_user_main` (plus optional C `main`) only when `is_entry` is `true`.
/// `imported_native` holds the native exports of the modules compiled before this one.
/// `project` lists every module of the program, this one included: their records, constants
/// and impl methods are reachable under qualified names (`module.Type`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_module_object(
    module_name: &str,
    raw_mir: &MirProgram,
    project: &[(String, &MirProgram)],
    is_entry: bool,
    opts: &ObjectOptions,
    fat: Option<&avocet_hal::FatBinary>,
    imported_native: &HashMap<String, NativeExport>,
) -> Result<AotObjectArtifact, String> {
    let start = Instant::now();
    let raw_project: Vec<(&str, &MirProgram)> =
        project.iter().map(|(n, m)| (n.as_str(), *m)).collect();
    let mir = prepare_program(raw_mir);
    let own = raw_project
        .iter()
        .position(|(n, _)| *n == module_name)
        .ok_or_else(|| format!("module '{module_name}' is not part of its project"))?;
    // This module's prepared program in place of its raw one.
    let view: Vec<(&str, &MirProgram)> = raw_project
        .iter()
        .enumerate()
        .map(|(i, &(n, m))| (n, if i == own { &mir } else { m }))
        .collect();
    let (project_structs, project_enums) = jit_project::project_types(own, &view);
    let foreign = jit_project::foreign_methods(own, &raw_project);

    let mut flag_builder = settings::builder();
    flag_builder
        .set("use_colocated_libcalls", "false")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("is_pic", "true")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("opt_level", "speed")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("preserve_frame_pointers", "false")
        .map_err(|e| format!("cranelift flag error: {e}"))?;

    let isa = build_target_isa(opts.target_triple.as_deref(), flag_builder)?;

    let safe_mod = module_symbol_segment(module_name);
    let obj_builder = ObjectBuilder::new(
        isa,
        format!("{}_{safe_mod}", opts.module_name),
        cranelift_module::default_libcall_names(),
    )
    .map_err(|e| format!("failed to create Cranelift ObjectBuilder: {e}"))?;

    let mut module = crate::object_cache::CachedObjectModule::new(
        ObjectModule::new(obj_builder),
        opts.function_cache.clone(),
    );
    let ptr_ty = module.target_config().pointer_type();
    let rt_funcs = declare_runtime_funcs(&mut module, true, fat.is_some(), false)?;
    let const_values = eval_consts(&mir)?;
    let string_data_ids = emit_rodata_strings(&mut module, &mir, &project_structs, &const_values)?;

    let struct_by_name = index_by_name(project_structs.iter().map(|s| s.name.as_str()));
    let enum_by_name = index_by_name(project_enums.iter().map(|e| e.name.as_str()));

    // Export all concrete functions so sibling/dependent modules can link against them.
    let mut fn_ids: Vec<Option<FuncId>> = Vec::with_capacity(mir.functions.len());
    let mut main_fn_entry: Option<(FuncId, &MirFn)> = None;
    let mut self_exported: HashMap<String, FuncId> = HashMap::new();
    let mut llvm_fns: HashSet<usize> = HashSet::new();
    for (f_idx, f) in mir.functions.iter().enumerate() {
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
        let symbol = format!("avocet_mod_{safe_mod}_fn_{}", f.sig.name);
        // A mixed Release build (Week 94) imports the functions the module's LLVM object defines.
        let from_llvm = opts.llvm_symbols.contains(&symbol);
        let linkage = if from_llvm {
            Linkage::Import
        } else {
            Linkage::Export
        };
        let id = module
            .declare_function(&symbol, linkage, &sig)
            .map_err(|e| {
                format!(
                    "failed to declare AOT module fn '{module_name}.{}': {e}",
                    f.sig.name
                )
            })?;
        if from_llvm {
            llvm_fns.insert(f_idx);
        }
        self_exported.insert(f.sig.name.clone(), id);
        if is_entry && f.sig.name == "main" {
            if !f.sig.params.is_empty() {
                return Err("'fn main()' must not take parameters in AOT build".to_string());
            }
            main_fn_entry = Some((id, f));
        }
        fn_ids.push(Some(id));
    }

    if is_entry && opts.require_main && main_fn_entry.is_none() {
        return Err(format!(
            "cannot build executable for package '{module_name}': no 'fn main()' entry point found"
        ));
    }

    // Declare all concrete impl methods locally with module-scoped symbols.
    let mut methods: HashMap<(String, String), (FuncId, Ty, bool)> = HashMap::new();
    let mut llvm_methods: HashSet<FuncId> = HashSet::new();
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
                "avocet_mod_{safe_mod}_impl_{imp_idx}_{m_idx}_{}_{}",
                safe_symbol_segment(&tname),
                m.sig.name
            );
            // Exported: modules that use this module's types call its methods. A mixed Release
            // build imports the methods the module's LLVM object defines.
            let from_llvm = opts.llvm_symbols.contains(&symbol);
            let linkage = if from_llvm {
                Linkage::Import
            } else {
                Linkage::Export
            };
            let id = module
                .declare_function(&symbol, linkage, &sig)
                .map_err(|e| {
                    format!(
                        "failed to declare AOT method '{module_name}::{tname}.{}': {e}",
                        m.sig.name
                    )
                })?;
            let is_mut_self = m.sig.params.first().is_some_and(|p| p.is_self && p.is_mut);
            methods.insert(
                (tname.clone(), m.sig.name.clone()),
                (id, m.sig.return_type.clone(), is_mut_self),
            );
            if from_llvm {
                llvm_methods.insert(id);
            }
            method_entries.push((id, m));
        }
    }

    // Collect and import all cross-module calls across all functions and impl methods.
    let mut imported_sigs: ImportedFnSigs = HashMap::new();
    for f in &mir.functions {
        if f.sig.generic_params.is_empty() {
            collect_imported_calls(
                f,
                &project_structs,
                &mir.call_site_imports,
                &mut imported_sigs,
            );
        }
    }
    for (_, m) in &method_entries {
        collect_imported_calls(
            m,
            &project_structs,
            &mir.call_site_imports,
            &mut imported_sigs,
        );
    }

    let mut imported_fns: HashMap<(String, String), FuncId> = HashMap::new();
    // In name order, so the object's symbols do not depend on hash order.
    let mut imported_sigs: Vec<_> = imported_sigs.into_iter().collect();
    imported_sigs.sort_by(|a, b| a.0.cmp(&b.0));
    for ((dep_mod, dep_fn), (params, ret_ty)) in imported_sigs {
        if dep_mod == module_name
            && let Some(&fid) = self_exported.get(&dep_fn)
        {
            imported_fns.insert((dep_mod, dep_fn), fid);
            continue;
        }
        let mut sig = module.make_signature();
        for (pty, is_mut) in params {
            let ct = if is_mut { ptr_ty } else { clif_val_ty(&pty) };
            sig.params.push(AbiParam::new(ct));
        }
        sig.returns.push(AbiParam::new(clif_val_ty(&ret_ty)));
        let sym = format!("avocet_mod_{}_fn_{dep_fn}", module_symbol_segment(&dep_mod));
        let fid = module
            .declare_function(&sym, Linkage::Import, &sig)
            .map_err(|e| format!("failed to import cross-module fn '{dep_mod}.{dep_fn}': {e}"))?;
        imported_fns.insert((dep_mod, dep_fn), fid);
    }

    // Methods of other modules' types, under the symbols their modules export.
    let mut owned_method_params = HashMap::new();
    let mut foreign_ids = HashMap::new();
    for f in &foreign {
        let mut sig = module.make_signature();
        for p in &f.method.sig.params {
            let param_ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
            sig.params.push(AbiParam::new(param_ty));
        }
        sig.returns
            .push(AbiParam::new(clif_val_ty(&f.method.sig.return_type)));
        let symbol = format!(
            "avocet_mod_{}_impl_{}_{}_{}_{}",
            module_symbol_segment(raw_project[f.module].0),
            f.imp_idx,
            f.meth_idx,
            safe_symbol_segment(&f.own_type_name),
            f.method.sig.name
        );
        let id = module
            .declare_function(&symbol, Linkage::Import, &sig)
            .map_err(|e| format!("failed to import method '{}::{}': {e}", f.key.0, f.key.1))?;
        foreign_ids.insert((f.module, f.imp_idx, f.meth_idx), id);
    }
    jit_project::add_foreign_methods(
        &foreign,
        |f| foreign_ids.get(&(f.module, f.imp_idx, f.meth_idx)).copied(),
        &mut methods,
        &mut owned_method_params,
    );

    let mut meta = ProgramMeta {
        gpu_sites: gpu_sites(fat, Some(module_name)),
        structs: &project_structs,
        struct_by_name,
        enums: &project_enums,
        enum_by_name,
        methods,
        imported_fns: std::borrow::Cow::Owned(imported_fns),
        fn_ids,
        foreign_fns: declare_foreign_fns(&mut module, &mir, ptr_ty)?,
        owned_cfg_fns: HashSet::new(),
        cfg_callees: HashMap::new(),
        owned_params: Vec::new(),
        owned_method_params,
        imported_native: std::borrow::Cow::Borrowed(imported_native),
        owned_imports: &mir.owned_imports,
        call_site_callees: HashSet::new(),
        release_planner: avocet_mir::ReleasePlanner::from_defs(&project_structs, &project_enums),
    };
    meta.select_owned_cfg(&mir.functions, &mir.impls);
    let native_exports = meta.native_exports(module_name, &mir);

    let mut builder_ctx = FunctionBuilderContext::new();
    let mut ctx = module.make_context();
    let mut map_descriptors = MapDescriptorCache::default();

    // Each function numbers its own trap sites from 0: an AOT trap reports only its kind and
    // number, and a function's code then does not change when another function gains or loses
    // a trap site, which the function cache relies on (DESIGN-CG-007).
    for (idx, f) in mir.functions.iter().enumerate() {
        let Some(func_id) = meta.fn_ids[idx] else {
            continue;
        };
        if llvm_fns.contains(&idx) {
            continue;
        }
        let mut fn_imports = HashMap::new();
        collect_imported_calls(f, &project_structs, &mir.call_site_imports, &mut fn_imports);
        // An FBIP body calls only imports that follow the native calling convention.
        let imports_native = fn_imports
            .keys()
            .all(|(m, n)| meta.can_call_native_import(&format!("{m}.{n}")));
        if use_fbip_cfg_path(f) && imports_native {
            compile_native_cfg_fn(
                &mut module,
                &mut ctx,
                &mut builder_ctx,
                func_id,
                f,
                &meta,
                &rt_funcs,
                &mut TrapTable::default(),
                StringSource::Aot(&string_data_ids),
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
                &mut TrapTable::default(),
                StringSource::Aot(&string_data_ids),
                &mut map_descriptors,
                ptr_ty,
            )?;
        }
    }

    for (func_id, m) in method_entries {
        if llvm_methods.contains(&func_id) {
            continue;
        }
        compile_user_fn(
            &mut module,
            &mut ctx,
            &mut builder_ctx,
            func_id,
            m,
            &meta,
            &rt_funcs,
            &mut TrapTable::default(),
            StringSource::Aot(&string_data_ids),
            &mut map_descriptors,
            ptr_ty,
        )?;
    }

    let hal_data = emit_hal_sections(&mut module, if is_entry { fat } else { None })?;
    let call_site_table = if is_entry {
        emit_call_site_table(&mut module, project.iter().map(|(_, m)| *m))?
    } else {
        None
    };
    let has_main = main_fn_entry.is_some();
    if let Some((main_fid, main_fn)) = main_fn_entry {
        let user_main_id = emit_user_main_wrapper(
            &mut module,
            &mut ctx,
            &mut builder_ctx,
            main_fid,
            &main_fn.sig.return_type,
            hal_data,
            call_site_table,
        )?;
        if opts.emit_c_main {
            emit_c_main_wrapper(&mut module, &mut ctx, &mut builder_ctx, user_main_id)?;
        }
    }

    let (module, cache_use) = module.finish();
    let product = module.finish();
    let bytes = product
        .emit()
        .map_err(|e| format!("failed to emit native object for '{module_name}': {e}"))?;

    let compile_ms = start.elapsed().as_secs_f64() * 1000.0;
    Ok(AotObjectArtifact {
        bytes,
        has_main,
        compile_ms,
        native_exports,
        cache_use,
    })
}

/// Compiles a **single** concrete function or `impl` method from `raw_mir` into a standalone
/// relocatable native `.o`/`.obj` unit (declaring sibling module functions as `Linkage::Import`).
///
/// Used by [`crate::IncrementalProject`] for function-level selective recompilation so editing
/// one function body in a 10,000-line project recompiles only that single function.
pub(crate) fn compile_single_unit_object(
    raw_mir: &MirProgram,
    module_name: &str,
    loc: avocet_mir::FnMirLoc,
) -> Result<Vec<u8>, String> {
    let mir = prepare_program(raw_mir);

    let mut flag_builder = settings::builder();
    flag_builder
        .set("use_colocated_libcalls", "false")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("is_pic", "true")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("opt_level", "speed")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("preserve_frame_pointers", "false")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("enable_llvm_abi_extensions", "true")
        .map_err(|e| format!("cranelift flag error: {e}"))?;

    let isa_builder =
        cranelift_native::builder().map_err(|e| format!("host ISA unavailable: {e}"))?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| format!("failed to build host ISA: {e}"))?;

    let unit_name = match loc {
        avocet_mir::FnMirLoc::Function(idx) => {
            let fname = mir
                .functions
                .get(idx)
                .map_or("unknown", |f| f.sig.name.as_str());
            format!("{module_name}__{fname}")
        }
        avocet_mir::FnMirLoc::ImplMethod {
            impl_idx,
            method_idx,
        } => format!("{module_name}__impl_{impl_idx}_{method_idx}"),
    };

    let obj_builder = ObjectBuilder::new(isa, unit_name, cranelift_module::default_libcall_names())
        .map_err(|e| format!("failed to create Cranelift ObjectBuilder: {e}"))?;

    let mut module = ObjectModule::new(obj_builder);
    let ptr_ty = module.target_config().pointer_type();
    let rt_funcs = declare_runtime_funcs(&mut module, true, false, false)?;
    let const_values = eval_consts(&mir)?;

    // Collect strings ONLY for the single target function/method + consts/struct defaults.
    let target_fn: &MirFn = match loc {
        avocet_mir::FnMirLoc::Function(idx) => mir
            .functions
            .get(idx)
            .ok_or_else(|| format!("function index {idx} out of bounds"))?,
        avocet_mir::FnMirLoc::ImplMethod {
            impl_idx,
            method_idx,
        } => mir
            .impls
            .get(impl_idx)
            .and_then(|imp| imp.methods.get(method_idx))
            .ok_or_else(|| format!("impl method ({impl_idx}, {method_idx}) out of bounds"))?,
    };
    let string_data_ids = emit_rodata_strings_for_fn(&mut module, target_fn, &mir, &const_values)?;

    let mut struct_by_name = HashMap::new();
    for (i, s) in mir.structs.iter().enumerate() {
        struct_by_name.insert(s.name.clone(), i);
    }
    let mut enum_by_name = HashMap::new();
    for (i, e) in mir.enums.iter().enumerate() {
        enum_by_name.insert(e.name.clone(), i);
    }

    let safe_mod = module_symbol_segment(module_name);
    let mut fn_ids: Vec<Option<FuncId>> = Vec::with_capacity(mir.functions.len());
    let mut target_func_id: Option<FuncId> = None;
    for (idx, f) in mir.functions.iter().enumerate() {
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
        let is_target = matches!(loc, avocet_mir::FnMirLoc::Function(i) if i == idx);
        let linkage = if is_target {
            Linkage::Export
        } else {
            Linkage::Import
        };
        let symbol = format!("avocet_mod_{safe_mod}_fn_{}", f.sig.name);
        let id = module
            .declare_function(&symbol, linkage, &sig)
            .map_err(|e| format!("failed to declare incremental fn '{}': {e}", f.sig.name))?;
        if is_target {
            target_func_id = Some(id);
        }
        fn_ids.push(Some(id));
    }

    let mut methods: HashMap<(String, String), (FuncId, Ty, bool)> = HashMap::new();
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
            let is_target = matches!(
                loc,
                avocet_mir::FnMirLoc::ImplMethod {
                    impl_idx: i,
                    method_idx: j
                } if i == imp_idx && j == m_idx
            );
            let linkage = if is_target {
                Linkage::Export
            } else {
                Linkage::Import
            };
            let symbol = format!(
                "avocet_{safe_mod}_impl_{imp_idx}_{m_idx}_{}_{}",
                tname.replace('.', "_"),
                m.sig.name
            );
            let id = module
                .declare_function(&symbol, linkage, &sig)
                .map_err(|e| {
                    format!(
                        "failed to declare incremental method '{tname}.{}': {e}",
                        m.sig.name
                    )
                })?;
            if is_target {
                target_func_id = Some(id);
            }
            let is_mut_self = m.sig.params.first().is_some_and(|p| p.is_self && p.is_mut);
            methods.insert(
                (tname.clone(), m.sig.name.clone()),
                (id, m.sig.return_type.clone(), is_mut_self),
            );
        }
    }

    let target_fid = target_func_id.ok_or_else(|| {
        "target function for incremental compilation was generic or missing".to_string()
    })?;

    let mut imported_sigs: ImportedFnSigs = HashMap::new();
    collect_imported_calls(
        target_fn,
        &mir.structs,
        &mir.call_site_imports,
        &mut imported_sigs,
    );
    let mut imported_fns: HashMap<(String, String), FuncId> = HashMap::new();
    let mut imported_native: HashMap<String, NativeExport> = HashMap::new();
    let mut imported_sigs: Vec<_> = imported_sigs.into_iter().collect();
    imported_sigs.sort_by(|a, b| a.0.cmp(&b.0));
    for ((dep_mod, dep_fn), (params, ret_ty)) in imported_sigs {
        let mut sig = module.make_signature();
        let param_len = params.len();
        for (pty, is_mut) in params {
            let ct = if is_mut { ptr_ty } else { clif_val_ty(&pty) };
            sig.params.push(AbiParam::new(ct));
        }
        sig.returns.push(AbiParam::new(clif_val_ty(&ret_ty)));
        let sym = format!("avocet_mod_{}_fn_{dep_fn}", module_symbol_segment(&dep_mod));
        let fid = module
            .declare_function(&sym, Linkage::Import, &sig)
            .map_err(|e| format!("failed to import cross-module fn '{dep_mod}.{dep_fn}': {e}"))?;
        let key = format!("{dep_mod}.{dep_fn}");
        imported_native.insert(
            key,
            NativeExport {
                return_type: ret_ty,
                owned_params: vec![false; param_len],
            },
        );
        imported_fns.insert((dep_mod, dep_fn), fid);
    }

    let mut meta = ProgramMeta {
        gpu_sites: HashMap::new(),
        structs: &mir.structs,
        struct_by_name,
        enums: &mir.enums,
        enum_by_name,
        methods,
        imported_fns: std::borrow::Cow::Owned(imported_fns),
        fn_ids,
        foreign_fns: declare_foreign_fns(&mut module, &mir, ptr_ty)?,
        owned_cfg_fns: HashSet::new(),
        cfg_callees: HashMap::new(),
        owned_params: Vec::new(),
        owned_method_params: HashMap::new(),
        imported_native: std::borrow::Cow::Owned(imported_native),
        owned_imports: &mir.owned_imports,
        call_site_callees: HashSet::new(),
        release_planner: avocet_mir::ReleasePlanner::from_defs(&mir.structs, &mir.enums),
    };
    meta.select_owned_cfg(&mir.functions, &mir.impls);

    let mut builder_ctx = FunctionBuilderContext::new();
    let mut ctx = module.make_context();
    let mut map_descriptors = MapDescriptorCache::default();

    if use_fbip_cfg_path(target_fn) {
        compile_native_cfg_fn(
            &mut module,
            &mut ctx,
            &mut builder_ctx,
            target_fid,
            target_fn,
            &meta,
            &rt_funcs,
            &mut TrapTable::default(),
            StringSource::Aot(&string_data_ids),
            &mut map_descriptors,
            ptr_ty,
        )?;
    } else {
        compile_user_fn(
            &mut module,
            &mut ctx,
            &mut builder_ctx,
            target_fid,
            target_fn,
            &meta,
            &rt_funcs,
            &mut TrapTable::default(),
            StringSource::Aot(&string_data_ids),
            &mut map_descriptors,
            ptr_ty,
        )?;
    }

    let product = module.finish();
    product
        .emit()
        .map_err(|e| format!("failed to emit incremental function object: {e}"))
}

fn emit_rodata_strings_for_fn(
    module: &mut impl Module,
    target_fn: &MirFn,
    mir: &MirProgram,
    const_values: &HashMap<String, ConstVal>,
) -> Result<HashMap<String, DataId>, String> {
    let mut all_strings = BTreeSet::new();
    all_strings.insert(String::new());
    for val in const_values.values() {
        if let ConstVal::Str(s) = val {
            all_strings.insert(s.clone());
        }
    }
    for s in &mir.structs {
        for f in &s.fields {
            if let Some(def) = &f.default {
                collect_hir_strings(def, &mut all_strings);
            }
        }
    }
    collect_fn_strings(target_fn, &mut all_strings);
    collect_json_layouts(target_fn, &mir.structs, &mut all_strings)?;

    let mut out = HashMap::with_capacity(all_strings.len());
    for (idx, s) in all_strings.into_iter().enumerate() {
        let sym = format!("avocet_rostr_{idx}");
        let data_id = module
            .declare_data(&sym, Linkage::Local, false, false)
            .map_err(|e| format!("failed to declare rodata string '{sym}': {e}"))?;
        let mut desc = DataDescription::new();
        desc.set_align(8);
        desc.define(static_string_data(&s));
        module
            .define_data(data_id, &desc)
            .map_err(|e| format!("failed to define rodata string '{sym}': {e}"))?;
        out.insert(s, data_id);
    }
    Ok(out)
}

type HalSections = [Option<(DataId, usize)>; 4];

fn gpu_sites<'a>(
    fat: Option<&'a avocet_hal::FatBinary>,
    module: Option<&str>,
) -> HashMap<avocet_diag::ByteSpan, (usize, &'a [usize])> {
    fat.into_iter()
        .flat_map(|fat| fat.sites.iter().enumerate())
        .filter_map(|(id, site)| {
            (site.start < site.end && module.is_none_or(|name| name == site.module)).then_some((
                avocet_diag::ByteSpan::new(site.start, site.end),
                (id, site.captures.as_slice()),
            ))
        })
        .collect()
}

fn emit_hal_sections(
    module: &mut impl Module,
    fat: Option<&avocet_hal::FatBinary>,
) -> Result<Option<HalSections>, String> {
    let Some(fat) = fat else { return Ok(None) };
    let format = module.isa().triple().binary_format.to_string();
    let (segment, names) = match format.as_str() {
        "coff" => ("", avocet_hal::PE_SECTIONS),
        "macho" => ("__TEXT", avocet_hal::MACHO_SECTIONS),
        _ => ("", avocet_hal::ELF_SECTIONS),
    };
    let mut sections = [None; 4];
    for (index, (name, bytes)) in names.into_iter().zip(fat.sections()).enumerate() {
        if bytes.is_empty() {
            continue;
        }
        let id = module
            .declare_data(
                &format!("avocet_hal_section_{index}"),
                Linkage::Local,
                false,
                false,
            )
            .map_err(|err| format!("declare HAL section {name}: {err}"))?;
        let mut desc = DataDescription::new();
        desc.define(bytes.into());
        desc.set_align(4);
        desc.set_segment_section(segment, name);
        module
            .define_data(id, &desc)
            .map_err(|err| format!("define HAL section {name}: {err}"))?;
        sections[index] = Some((id, bytes.len()));
    }
    Ok(Some(sections))
}

/// Emits the read-only `CallSiteEntry` table for all `MirProgram.call_sites` in the entry
/// object. Data objects bypass the Cranelift function cache, so line numbers are always fresh
/// from the current sources even when every function hits the cache.
fn emit_call_site_table<'a>(
    module: &mut impl Module,
    programs: impl IntoIterator<Item = &'a MirProgram>,
) -> Result<Option<(DataId, usize)>, String> {
    let mut rows: Vec<(u32, u32, u32, String)> = Vec::new();
    for prog in programs {
        if prog.call_sites.is_empty() {
            continue;
        }
        let source = prog.source();
        let file = source.and_then(|s| s.file_name()).unwrap_or("").to_string();
        for site in &prog.call_sites {
            if site.id == 0 {
                continue;
            }
            let (line, col) = source.map_or((0, 0), |s| s.site(site.span));
            rows.push((site.id, line, col, file.clone()));
        }
    }
    if rows.is_empty() {
        return Ok(None);
    }
    rows.sort_by_key(|(id, _, _, _)| *id);
    rows.dedup_by_key(|(id, _, _, _)| *id);

    let mut file_ids: std::collections::BTreeMap<String, DataId> =
        std::collections::BTreeMap::new();
    for (_, _, _, file) in &rows {
        if file.is_empty() || file_ids.contains_key(file) {
            continue;
        }
        let mut desc = DataDescription::new();
        desc.define(file.as_bytes().to_vec().into_boxed_slice());
        desc.set_align(1);
        let id = module
            .declare_anonymous_data(false, false)
            .map_err(|e| format!("failed to declare call-site file name: {e}"))?;
        module
            .define_data(id, &desc)
            .map_err(|e| format!("failed to define call-site file name: {e}"))?;
        file_ids.insert(file.clone(), id);
    }

    let endian = module.isa().endianness();
    let ptr_bytes = usize::from(module.target_config().pointer_bytes());
    let entry_size = 16 + ptr_bytes;
    let mut bytes = Vec::with_capacity(rows.len() * entry_size);
    let mut relocs: Vec<(u32, DataId)> = Vec::new();
    let push_u32 = |buf: &mut Vec<u8>, v: u32| match endian {
        cranelift_codegen::ir::Endianness::Little => buf.extend_from_slice(&v.to_le_bytes()),
        cranelift_codegen::ir::Endianness::Big => buf.extend_from_slice(&v.to_be_bytes()),
    };

    for (index, (id, line, col, file)) in rows.iter().enumerate() {
        push_u32(&mut bytes, *id);
        push_u32(&mut bytes, *line);
        push_u32(&mut bytes, *col);
        push_u32(&mut bytes, u32::try_from(file.len()).unwrap_or(0));
        if let Some(&file_id) = file_ids.get(file) {
            let offset = u32::try_from(index * entry_size + 16)
                .map_err(|_| "call-site table exceeds 4 GiB")?;
            relocs.push((offset, file_id));
        }
        bytes.resize(bytes.len() + ptr_bytes, 0);
    }

    let mut desc = DataDescription::new();
    desc.define(bytes.into_boxed_slice());
    desc.set_align(ptr_bytes as u64);
    for (offset, file_id) in relocs {
        let gv = module.declare_data_in_data(file_id, &mut desc);
        desc.write_data_addr(offset, gv, 0);
    }
    let table_id = module
        .declare_anonymous_data(false, false)
        .map_err(|e| format!("failed to declare call-site table: {e}"))?;
    module
        .define_data(table_id, &desc)
        .map_err(|e| format!("failed to define call-site table: {e}"))?;
    Ok(Some((table_id, rows.len())))
}

fn emit_user_main_wrapper(
    module: &mut impl Module,
    ctx: &mut cranelift_codegen::Context,
    builder_ctx: &mut FunctionBuilderContext,
    user_main_fid: FuncId,
    ret_ty: &Ty,
    hal_data: Option<HalSections>,
    call_site_table: Option<(DataId, usize)>,
) -> Result<FuncId, String> {
    let mut sig = module.make_signature();
    sig.returns.push(AbiParam::new(types::I64));
    let wrapper_id = module
        .declare_function("avocet_user_main", Linkage::Export, &sig)
        .map_err(|e| format!("failed to declare avocet_user_main: {e}"))?;

    ctx.clear();
    ctx.func.signature = sig;
    let target_ref = module.declare_func_in_func(user_main_fid, &mut ctx.func);
    {
        let mut builder = FunctionBuilder::new(&mut ctx.func, builder_ctx);
        let entry = builder.create_block();
        builder.switch_to_block(entry);
        if let Some((table_id, count)) = call_site_table {
            let ptr_ty = module.target_config().pointer_type();
            let mut init_sig = module.make_signature();
            init_sig.params.push(AbiParam::new(ptr_ty));
            init_sig.params.push(AbiParam::new(ptr_ty));
            let init = module
                .declare_function("avocet_aot_set_call_site_table", Linkage::Import, &init_sig)
                .map_err(|err| format!("declare call-site table init: {err}"))?;
            let init = module.declare_func_in_func(init, builder.func);
            let data = module.declare_data_in_func(table_id, builder.func);
            let ptr = builder.ins().global_value(ptr_ty, data);
            let len = builder.ins().iconst(ptr_ty, count as i64);
            builder.ins().call(init, &[ptr, len]);
        }
        if let Some(sections) = hal_data {
            let ptr_ty = module.target_config().pointer_type();
            let mut init_sig = module.make_signature();
            init_sig.params.extend([AbiParam::new(ptr_ty); 8]);
            let init = module
                .declare_function("avocet_aot_hal_init", Linkage::Import, &init_sig)
                .map_err(|err| format!("declare HAL initialization: {err}"))?;
            let init = module.declare_func_in_func(init, builder.func);
            let mut args = Vec::with_capacity(8);
            for section in sections {
                let (ptr, size) = match section {
                    Some((id, size)) => {
                        let data = module.declare_data_in_func(id, builder.func);
                        (builder.ins().global_value(ptr_ty, data), size as i64)
                    }
                    None => (builder.ins().iconst(ptr_ty, 0), 0),
                };
                args.push(ptr);
                args.push(builder.ins().iconst(ptr_ty, size));
            }
            builder.ins().call(init, &args);
        }
        let call = builder.ins().call(target_ref, &[]);
        let exit_code = match ret_ty {
            Ty::I64 | Ty::I32 | Ty::I16 | Ty::I8 | Ty::U64 | Ty::U32 | Ty::U16 | Ty::U8 => {
                builder.inst_results(call)[0]
            }
            _ => builder.ins().iconst(types::I64, 0),
        };
        builder.ins().return_(&[exit_code]);
        builder.seal_all_blocks();
        builder.finalize();
    }
    module
        .define_function(wrapper_id, ctx)
        .map_err(|e| format!("failed to define avocet_user_main: {e}"))?;
    Ok(wrapper_id)
}

fn emit_c_main_wrapper(
    module: &mut impl Module,
    ctx: &mut cranelift_codegen::Context,
    builder_ctx: &mut FunctionBuilderContext,
    user_main_wrapper: FuncId,
) -> Result<(), String> {
    let mut sig = module.make_signature();
    sig.returns.push(AbiParam::new(types::I32));
    let c_main_id = module
        .declare_function("main", Linkage::Export, &sig)
        .map_err(|e| format!("failed to declare C main: {e}"))?;

    ctx.clear();
    ctx.func.signature = sig;
    let target_ref = module.declare_func_in_func(user_main_wrapper, &mut ctx.func);
    {
        let mut builder = FunctionBuilder::new(&mut ctx.func, builder_ctx);
        let entry = builder.create_block();
        builder.switch_to_block(entry);
        let call = builder.ins().call(target_ref, &[]);
        let code64 = builder.inst_results(call)[0];
        let code32 = builder.ins().ireduce(types::I32, code64);
        builder.ins().return_(&[code32]);
        builder.seal_all_blocks();
        builder.finalize();
    }
    module
        .define_function(c_main_id, ctx)
        .map_err(|e| format!("failed to define C main: {e}"))
}

fn emit_rodata_strings(
    module: &mut impl Module,
    mir: &MirProgram,
    structs: &[avocet_hir::HirStruct],
    const_values: &HashMap<String, ConstVal>,
) -> Result<HashMap<String, DataId>, String> {
    let mut all_strings = BTreeSet::new();
    // Always include empty string (used as accumulator in `StringInterp`).
    all_strings.insert(String::new());

    for val in const_values.values() {
        if let ConstVal::Str(s) = val {
            all_strings.insert(s.clone());
        }
    }
    for s in structs {
        for f in &s.fields {
            if let Some(def) = &f.default {
                collect_hir_strings(def, &mut all_strings);
            }
        }
    }
    for f in &mir.functions {
        collect_fn_strings(f, &mut all_strings);
        collect_json_layouts(f, structs, &mut all_strings)?;
    }
    for imp in &mir.impls {
        for m in &imp.methods {
            collect_fn_strings(m, &mut all_strings);
            collect_json_layouts(m, structs, &mut all_strings)?;
        }
    }

    let mut out = HashMap::with_capacity(all_strings.len());
    for (idx, s) in all_strings.into_iter().enumerate() {
        let sym = format!("avocet_rostr_{idx}");
        let data_id = module
            .declare_data(&sym, Linkage::Local, false, false)
            .map_err(|e| format!("failed to declare rodata string '{sym}': {e}"))?;
        let mut desc = DataDescription::new();
        desc.set_align(8);
        desc.define(static_string_data(&s));
        module
            .define_data(data_id, &desc)
            .map_err(|e| format!("failed to define rodata string '{sym}': {e}"))?;
        out.insert(s, data_id);
    }
    Ok(out)
}

fn collect_json_layouts(
    f: &MirFn,
    structs: &[avocet_hir::HirStruct],
    out: &mut BTreeSet<String>,
) -> Result<(), String> {
    if f.sig.generic_params.is_empty() {
        for inst in f.cfg.blocks.iter().flat_map(|block| &block.insts) {
            if let MirInst::Assign {
                rvalue: MirRvalue::Call { callee, .. },
                ..
            }
            | MirInst::Eval {
                rvalue: MirRvalue::Call { callee, .. },
                ..
            } = inst
                && let Some(schema) = jit_json::descriptor(callee, structs)?
            {
                out.insert(schema);
            }
        }
    }
    Ok(())
}

fn collect_rvalue_strings(rvalue: &MirRvalue, out: &mut BTreeSet<String>) {
    match rvalue {
        MirRvalue::Use(op)
        | MirRvalue::Unary { operand: op, .. }
        | MirRvalue::NumericConvert { operand: op, .. }
        | MirRvalue::FloatUnary { operand: op, .. }
        | MirRvalue::UnwrapTry(op)
        | MirRvalue::PropagateTry(op)
        | MirRvalue::VariantTag(op)
        | MirRvalue::VariantField { operand: op, .. }
        | MirRvalue::IterNext(op) => collect_op_strings(op, out),
        MirRvalue::Binary { left, right, .. }
        | MirRvalue::FloatMinMax { left, right, .. }
        | MirRvalue::Shift { left, right, .. }
        | MirRvalue::StrAppendOwned { left, right } => {
            collect_op_strings(left, out);
            collect_op_strings(right, out);
        }
        MirRvalue::Call { args, .. } => {
            for arg in args {
                collect_op_strings(&arg.operand, out);
            }
        }
        MirRvalue::StructInit { fields, .. }
        | MirRvalue::StackStructInit { fields, .. }
        | MirRvalue::AllocAt { fields, .. } => {
            for (_, op) in fields {
                collect_op_strings(op, out);
            }
        }
        MirRvalue::ListInit(ops)
        | MirRvalue::StackListInit(ops)
        | MirRvalue::TupleInit(ops)
        | MirRvalue::StringInterp { parts: ops, .. } => {
            for op in ops {
                collect_op_strings(op, out);
            }
        }
        MirRvalue::MapInit(entries) => {
            for (k, v) in entries {
                collect_op_strings(k, out);
                collect_op_strings(v, out);
            }
        }
        MirRvalue::Lambda { .. } | MirRvalue::AsyncSpawn(_) | MirRvalue::DropReuse { .. } => {}
    }
}

fn collect_fn_strings(f: &MirFn, out: &mut BTreeSet<String>) {
    collect_block_strings(&f.body, out);
    for bb in &f.cfg.blocks {
        for inst in &bb.insts {
            match inst {
                MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } => {
                    collect_rvalue_strings(rvalue, out);
                }
                MirInst::CompoundAssign { operand, .. } => collect_op_strings(operand, out),
                MirInst::ContractCheck {
                    operand: Some(op), ..
                } => collect_op_strings(op, out),
                _ => {}
            }
        }
        if let MirTerminator::Return { value: Some(op) } = &bb.terminator {
            collect_op_strings(op, out);
        }
    }
}

fn collect_op_strings(op: &MirOperand, out: &mut BTreeSet<String>) {
    if let MirOperand::ConstStr(s) = op {
        out.insert(s.clone());
    }
}

fn collect_block_strings(block: &MirBlock, out: &mut BTreeSet<String>) {
    for stmt in &block.stmts {
        match stmt {
            MirStmt::Let { value, .. } => collect_expr_strings(value, out),
            MirStmt::Assign { target, value, .. } => {
                collect_expr_strings(target, out);
                collect_expr_strings(value, out);
            }
            MirStmt::Expr(e) => collect_expr_strings(e, out),
            MirStmt::Defer { body, .. } => collect_expr_strings(body, out),
            MirStmt::Return { value, .. } => {
                if let Some(v) = value {
                    collect_expr_strings(v, out);
                }
            }
            MirStmt::While {
                condition, body, ..
            } => {
                collect_expr_strings(condition, out);
                collect_block_strings(body, out);
            }
            MirStmt::For {
                pattern,
                plan,
                body,
                ..
            } => {
                collect_pattern_strings(pattern, out);
                plan.visit_exprs(|expr| collect_expr_strings(expr, out));
                collect_block_strings(body, out);
            }
            MirStmt::Assert { condition, .. } => collect_expr_strings(condition, out),
            MirStmt::Const(c) => collect_hir_strings(&c.value, out),
        }
    }
    if let Some(tail) = &block.tail_expr {
        collect_expr_strings(tail, out);
    }
}

fn collect_expr_strings(expr: &MirExpr, out: &mut BTreeSet<String>) {
    match &expr.kind {
        MirExprKind::StringLit(s) => {
            out.insert(s.clone());
        }
        MirExprKind::StringInterp(parts) => {
            for part in parts {
                match part {
                    MirStringPart::Literal(s) => {
                        out.insert(s.clone());
                    }
                    MirStringPart::Expr { expr, .. } => collect_expr_strings(expr, out),
                }
            }
        }
        MirExprKind::Unary { operand, .. } | MirExprKind::Try(operand) => {
            collect_expr_strings(operand, out);
        }
        MirExprKind::Binary { left, right, .. } => {
            collect_expr_strings(left, out);
            collect_expr_strings(right, out);
        }
        MirExprKind::Call { callee, args } => {
            match callee {
                MirCallee::Method { receiver, .. }
                | MirCallee::BuiltinFloatUnary(_, receiver)
                | MirCallee::BuiltinFloatMinMax { receiver, .. } => {
                    collect_expr_strings(receiver, out)
                }
                MirCallee::Dynamic(inner) => collect_expr_strings(inner, out),
                // RFC-0004 §3: Python calls pass the module and attribute path as strings.
                MirCallee::ImportedFunction { module, name } => {
                    if let Some(py_module) = module.strip_prefix(avocet_ffi::PY_MODULE_PREFIX) {
                        out.insert(py_module.to_string());
                        out.insert(name.trim_start_matches('.').to_string());
                    } else if module == avocet_ffi::PY_BUILTIN_MODULE && name == "eval" {
                        out.insert("builtins".to_string());
                        out.insert("eval".to_string());
                    }
                }
                _ => {}
            }
            for a in args {
                collect_expr_strings(&a.expr, out);
            }
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_expr_strings(condition, out);
            collect_block_strings(then_branch, out);
            if let Some(eb) = else_branch {
                collect_expr_strings(eb, out);
            }
        }
        MirExprKind::Block(b) | MirExprKind::AsyncBlock(b) => collect_block_strings(b, out),
        MirExprKind::StructLit { fields, .. } => {
            for f in fields {
                collect_expr_strings(&f.value, out);
            }
        }
        MirExprKind::Field { base, .. } => collect_expr_strings(base, out),
        MirExprKind::ListLit(elems) | MirExprKind::TupleLit(elems) => {
            for e in elems {
                collect_expr_strings(e, out);
            }
        }
        MirExprKind::MapLit(entries) => {
            for entry in entries {
                collect_expr_strings(&entry.key, out);
                collect_expr_strings(&entry.value, out);
            }
        }
        MirExprKind::Index { base, index } => {
            collect_expr_strings(base, out);
            collect_expr_strings(index, out);
        }
        MirExprKind::Match { scrutinee, arms } => {
            collect_expr_strings(scrutinee, out);
            for arm in arms {
                collect_pattern_strings(&arm.pattern, out);
                if let Some(g) = &arm.guard {
                    collect_expr_strings(g, out);
                }
                collect_expr_strings(&arm.body, out);
            }
        }
        MirExprKind::Lambda { body, .. } => collect_expr_strings(body, out),
        _ => {}
    }
}

fn collect_pattern_strings(pat: &HirPattern, out: &mut BTreeSet<String>) {
    match &pat.kind {
        HirPatternKind::StringLit(s) => {
            out.insert(s.clone());
        }
        HirPatternKind::Tuple(ps) | HirPatternKind::EnumVariant { args: ps, .. } => {
            for p in ps {
                collect_pattern_strings(p, out);
            }
        }
        HirPatternKind::StructVariant { fields, .. } => {
            for (_, p) in fields {
                collect_pattern_strings(p, out);
            }
        }
        HirPatternKind::Some(inner) | HirPatternKind::Ok(inner) | HirPatternKind::Err(inner) => {
            collect_pattern_strings(inner, out);
        }
        _ => {}
    }
}

fn collect_hir_strings(expr: &HirExpr, out: &mut BTreeSet<String>) {
    match &expr.kind {
        HirExprKind::StringLit(s) => {
            out.insert(s.clone());
        }
        HirExprKind::Unary { operand, .. }
        | HirExprKind::Try(operand)
        | HirExprKind::Old { inner: operand, .. } => collect_hir_strings(operand, out),
        HirExprKind::Binary { left, right, .. } => {
            collect_hir_strings(left, out);
            collect_hir_strings(right, out);
        }
        HirExprKind::Call { args, .. } => {
            for a in args {
                collect_hir_strings(a, out);
            }
        }
        HirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_hir_strings(condition, out);
            if let Some(t) = &then_branch.tail_expr {
                collect_hir_strings(t, out);
            }
            if let Some(e) = else_branch {
                collect_hir_strings(e, out);
            }
        }
        HirExprKind::Field { base, .. } => collect_hir_strings(base, out),
        _ => {}
    }
}

/// The functions of other modules that `f` calls. The calls that check invariants are only in
/// its CFG.
fn collect_imported_calls(
    f: &MirFn,
    structs: &[avocet_hir::HirStruct],
    call_site_imports: &std::collections::BTreeSet<String>,
    out: &mut ImportedFnSigs,
) {
    collect_imported_calls_in_block(&f.body, out);
    for inst in f.cfg.blocks.iter().flat_map(|bb| &bb.insts) {
        let (callee, args) = match inst {
            MirInst::Assign {
                rvalue: MirRvalue::Call { callee, args },
                ..
            }
            | MirInst::Eval {
                rvalue: MirRvalue::Call { callee, args },
                ..
            } => (callee, args),
            _ => continue,
        };
        if call_site_imports.contains(callee)
            && let Some((module, function)) = callee.rsplit_once('.')
            && let Some((params, _)) = out.get_mut(&(module.to_string(), function.to_string()))
            && args.len() == params.len() + 1
        {
            params.push((Ty::U32, false));
        }
    }
    let field_ty = |name: &str, field: &str| {
        let def = structs.iter().find(|s| s.name == name)?;
        def.fields
            .iter()
            .find(|f| f.name == field)
            .map(|f| f.ty.clone())
    };
    for inst in f.cfg.blocks.iter().flat_map(|bb| &bb.insts) {
        let MirInst::Assign {
            rvalue: MirRvalue::Call { callee, args },
            ..
        } = inst
        else {
            continue;
        };
        if !callee.contains(avocet_hir::INVARIANT_FN) {
            continue;
        }
        let Some((module, name)) = callee.rsplit_once('.') else {
            continue;
        };
        let params = args.iter().map(|arg| match &arg.operand {
            MirOperand::Place(place) => {
                cfg_place_ty_with(&f.cfg, place, &field_ty).map(|ty| (ty, false))
            }
            _ => None,
        });
        if let Some(params) = params.collect::<Option<Vec<_>>>() {
            out.entry((module.to_string(), name.to_string()))
                .or_insert((params, Ty::Bool));
        }
    }
}

fn collect_imported_calls_in_block(block: &MirBlock, out: &mut ImportedFnSigs) {
    for stmt in &block.stmts {
        match stmt {
            MirStmt::Let { value, .. } => collect_imported_calls_in_expr(value, out),
            MirStmt::Assign { target, value, .. } => {
                collect_imported_calls_in_expr(target, out);
                collect_imported_calls_in_expr(value, out);
            }
            MirStmt::Expr(e) => collect_imported_calls_in_expr(e, out),
            MirStmt::Defer { body, .. } => collect_imported_calls_in_expr(body, out),
            MirStmt::Return { value, .. } => {
                if let Some(v) = value {
                    collect_imported_calls_in_expr(v, out);
                }
            }
            MirStmt::While {
                condition, body, ..
            } => {
                collect_imported_calls_in_expr(condition, out);
                collect_imported_calls_in_block(body, out);
            }
            MirStmt::For { plan, body, .. } => {
                plan.visit_exprs(|expr| collect_imported_calls_in_expr(expr, out));
                collect_imported_calls_in_block(body, out);
            }
            MirStmt::Assert { condition, .. } => collect_imported_calls_in_expr(condition, out),
            MirStmt::Const(_) => {}
        }
    }
    if let Some(tail) = &block.tail_expr {
        collect_imported_calls_in_expr(tail, out);
    }
}

fn collect_imported_calls_in_expr(expr: &MirExpr, out: &mut ImportedFnSigs) {
    match &expr.kind {
        MirExprKind::Call { callee, args } => {
            if let MirCallee::ImportedFunction { module, name } = callee
                && kernel_arg_index(module, name).is_none()
                && !is_native_builtin_import(module, name)
                && avocet_hir::stdlib::bindings::binding(&format!("{module}.{name}")).is_none()
                && module != avocet_ffi::PY_BUILTIN_MODULE
                && !module.starts_with(avocet_ffi::PY_MODULE_PREFIX)
                // `use c` functions and the `ffi` builtins are C symbols, not other modules'.
                && module != avocet_ffi::FFI_BUILTIN_MODULE
                && !module.starts_with(avocet_ffi::C_MODULE_PREFIX)
                // `value.__closure$f` builds a function value of this module's `f`.
                && module != "value"
            {
                let params: Vec<(Ty, bool)> = args
                    .iter()
                    .map(|a| (a.expr.ty.clone(), a.pass_by_mut))
                    .collect();
                out.entry((module.clone(), name.clone()))
                    .or_insert_with(|| (params, expr.ty.clone()));
            }
            match callee {
                MirCallee::Method { receiver, .. }
                | MirCallee::BuiltinFloatUnary(_, receiver)
                | MirCallee::BuiltinFloatMinMax { receiver, .. } => {
                    collect_imported_calls_in_expr(receiver, out);
                }
                MirCallee::Dynamic(inner) => collect_imported_calls_in_expr(inner, out),
                _ => {}
            }
            for a in args {
                collect_imported_calls_in_expr(&a.expr, out);
            }
        }
        MirExprKind::Unary { operand, .. } | MirExprKind::Try(operand) => {
            collect_imported_calls_in_expr(operand, out);
        }
        MirExprKind::Binary { left, right, .. } => {
            collect_imported_calls_in_expr(left, out);
            collect_imported_calls_in_expr(right, out);
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_imported_calls_in_expr(condition, out);
            collect_imported_calls_in_block(then_branch, out);
            if let Some(eb) = else_branch {
                collect_imported_calls_in_expr(eb, out);
            }
        }
        MirExprKind::Block(b) | MirExprKind::AsyncBlock(b) => {
            collect_imported_calls_in_block(b, out);
        }
        MirExprKind::StructLit { fields, .. } => {
            for f in fields {
                collect_imported_calls_in_expr(&f.value, out);
            }
        }
        MirExprKind::Field { base, .. } => collect_imported_calls_in_expr(base, out),
        MirExprKind::ListLit(es) | MirExprKind::TupleLit(es) => {
            for e in es {
                collect_imported_calls_in_expr(e, out);
            }
        }
        MirExprKind::MapLit(entries) => {
            for e in entries {
                collect_imported_calls_in_expr(&e.key, out);
                collect_imported_calls_in_expr(&e.value, out);
            }
        }
        MirExprKind::Index { base, index } => {
            collect_imported_calls_in_expr(base, out);
            collect_imported_calls_in_expr(index, out);
        }
        MirExprKind::Match { scrutinee, arms } => {
            collect_imported_calls_in_expr(scrutinee, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_imported_calls_in_expr(g, out);
                }
                collect_imported_calls_in_expr(&arm.body, out);
            }
        }
        MirExprKind::StringInterp(parts) => {
            for p in parts {
                if let MirStringPart::Expr { expr, .. } = p {
                    collect_imported_calls_in_expr(expr, out);
                }
            }
        }
        MirExprKind::Lambda { body, .. } => collect_imported_calls_in_expr(body, out),
        _ => {}
    }
}
