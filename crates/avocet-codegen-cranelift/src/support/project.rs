//! Records and methods shared across the modules of a project (LANG-16).
//!
//! A module names a struct or enum of another module by its qualified name (`geo.Acc`). Code
//! generation of one module sees its own definitions first, so the indices of its `StructId`s
//! hold, followed by every other module's definitions under their qualified names, with the
//! types those definitions mention qualified the same way. Methods of another module's types
//! are reached the same way: by `(qualified type name, method name)`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use avocet_diag::{ByteSpan, Diagnostic, SourceFile};
use avocet_hir::{HirEnum, HirStruct, Ty};
use avocet_mir::{MirBlock, MirCfgBody, MirFn, MirProgram};
use cranelift_module::FuncId;

use crate::cfg::{contracted_fbip_general, use_fbip_cfg_path};
use crate::meta::{NativeExport, ProgramMeta, target_type_name};
use crate::prepare::prepare_program;
use crate::support::{ffi as jit_ffi, ownership as jit_ownership};

/// Apply the host's ownership CFG selection without emitting code.
///
/// `modules` must be dependency-first: this permits each module to consume native exports from
/// its imports in one pass. Allocation auditing controls runtime accounting only, never whether
/// a body is supported.
pub fn native_codegen_diagnostics(modules: &[(&str, &SourceFile, &MirProgram)]) -> Vec<Diagnostic> {
    native_codegen_selection(modules).diagnostics
}

/// The result of [`native_codegen_selection`].
pub struct NativeSelection {
    /// The bodies the host cannot compile natively.
    pub diagnostics: Vec<Diagnostic>,
    /// The functions and methods each module's object offers to native bodies of other modules
    /// (`module.fn`, `module.Type::method`), as the build selects them.
    pub exports: HashMap<String, NativeExport>,
}

/// [`native_codegen_diagnostics`] that also returns the project's native exports, so a Release
/// build can reuse the selection instead of compiling every module to find them.
pub fn native_codegen_selection(modules: &[(&str, &SourceFile, &MirProgram)]) -> NativeSelection {
    let prepared: Vec<_> = modules
        .iter()
        .map(|(_, _, mir)| prepare_program(mir))
        .collect();
    let prepared_modules: Vec<_> = modules
        .iter()
        .zip(&prepared)
        .map(|((name, source, _), mir)| (*name, *source, mir))
        .collect();
    let selection = native_project_selection(&prepared_modules);
    NativeSelection {
        diagnostics: selection.diagnostics,
        exports: selection.module_exports.into_iter().flatten().collect(),
    }
}

/// The bodies of each module that the host cannot compile natively, for dependency-first modules
/// whose MIR has already gone through [`crate::prepare_native_mir`].
pub fn native_prepared_diagnostics(
    modules: &[(&str, &SourceFile, &MirProgram)],
) -> Vec<Vec<Diagnostic>> {
    native_project_selection(modules).module_diagnostics
}

/// What the native selection of a module reads from another module besides its
/// [`NativeExport`]s: type definitions and the signatures of functions and methods. It holds no
/// bodies and no source positions, so an edit that changes only those leaves it equal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeInterface(MirProgram);

impl NativeInterface {
    /// The interface of a module's prepared MIR ([`crate::prepare_native_mir`]).
    pub fn new(prepared: &MirProgram) -> Self {
        let function = |f: &MirFn| {
            let mut sig = f.sig.clone();
            sig.strip_spans();
            MirFn {
                sig,
                locals: Vec::new(),
                contracts: Vec::new(),
                body: MirBlock {
                    stmts: Vec::new(),
                    tail_expr: None,
                    ty: Ty::Unit,
                    span: ByteSpan::default(),
                    ends_return: false,
                },
                cfg: MirCfgBody {
                    name: f.cfg.name.clone(),
                    params: f.cfg.params.clone(),
                    locals: Default::default(),
                    return_type: f.cfg.return_type.clone(),
                    temps: Vec::new(),
                    blocks: Vec::new(),
                    elided_rc_pairs: 0,
                    control_flow: Default::default(),
                    source: Default::default(),
                },
                async_sm: None,
            }
        };
        let structure = |s: &HirStruct| {
            let mut s = s.clone();
            s.strip_spans();
            s.invariants.clear();
            for field in &mut s.fields {
                field.default = None;
            }
            s
        };
        let enumeration = |e: &HirEnum| {
            let mut e = e.clone();
            e.strip_spans();
            e
        };
        let runtime = prepared.imported_structs.iter();
        let runtime = runtime.filter(|s| is_runtime_record(&s.name));
        Self(MirProgram {
            structs: prepared.structs.iter().map(structure).collect(),
            enums: prepared.enums.iter().map(enumeration).collect(),
            imported_structs: runtime.map(structure).collect(),
            functions: prepared.functions.iter().map(function).collect(),
            impls: prepared
                .impls
                .iter()
                .map(|imp| avocet_mir::MirImpl {
                    methods: imp.methods.iter().map(function).collect(),
                    span: ByteSpan::default(),
                    ..imp.clone()
                })
                .collect(),
            ..Default::default()
        })
    }

    /// Whether the module declares generic bodies. An importer can make such a module call the
    /// importer's own functions, so a project with one is selected as a whole
    /// ([`native_prepared_diagnostics`]), not module by module.
    pub fn has_generic_bodies(&self) -> bool {
        has_generic_bodies(&self.0)
    }
}

fn has_generic_bodies(mir: &MirProgram) -> bool {
    let generic_fn = |f: &MirFn| !f.sig.generic_params.is_empty();
    mir.functions.iter().any(generic_fn)
        || mir.impls.iter().any(|imp| !imp.generic_params.is_empty())
}

/// Selects modules in dependency-first order. Generic bodies can be instantiated in an importer
/// with a type implemented by that importer, so their native exports may flow back to a
/// dependency. Keep the historical project fixed point for those closures.
struct NativeProjectSelection {
    module_exports: Vec<HashMap<String, NativeExport>>,
    module_diagnostics: Vec<Vec<Diagnostic>>,
    diagnostics: Vec<Diagnostic>,
}

/// What a module's selection read from the other modules: for each name its MIR calls, the
/// native export and the function or method behind it. Selection consults the imported
/// exports, functions and methods only through the names a body calls.
type CalledImports = Vec<(
    Option<NativeExport>,
    Option<(FuncId, Ty, bool)>,
    Option<Vec<bool>>,
    Option<FuncId>,
)>;

/// A module's selection from an earlier pass, with what it read.
struct ModuleSelection {
    called: CalledImports,
    exports: HashMap<String, NativeExport>,
    diagnostics: Vec<Diagnostic>,
}

fn native_project_selection(
    modules: &[(&str, &SourceFile, &MirProgram)],
) -> NativeProjectSelection {
    let has_generic_bodies = modules.iter().any(|(_, _, mir)| has_generic_bodies(mir));
    let project: Vec<_> = modules.iter().map(|(name, _, mir)| (*name, *mir)).collect();
    let mut ids = (0..).map(FuncId::from_u32);
    let mut imported_fns = HashMap::new();
    let mut method_ids = HashMap::new();
    let mut fn_id_cache: HashMap<(usize, usize), FuncId> = HashMap::new();
    let mut available: HashMap<String, NativeExport> = HashMap::new();
    let mut final_module_exports = Vec::new();
    let mut final_module_diagnostics = Vec::new();
    let mut final_diagnostics = Vec::new();
    // Each fixed-point pass after the first selects again only the modules whose called
    // imports changed; the others keep their last selection.
    let callees: Vec<Vec<String>> = modules
        .iter()
        .map(|(_, _, mir)| {
            let names: std::collections::BTreeSet<&str> = crate::linker::mir_callees(mir).collect();
            names.into_iter().map(str::to_string).collect()
        })
        .collect();
    let mut last: Vec<Option<ModuleSelection>> = modules.iter().map(|_| None).collect();

    for _ in 0..=if has_generic_bodies { modules.len() } else { 0 } {
        let mut next = available.clone();
        let mut imported_native = available.clone();
        let mut module_exports = Vec::with_capacity(modules.len());
        let mut module_diagnostics = Vec::with_capacity(modules.len());
        let mut diagnostics = Vec::new();
        for (index, (name, source, mir)) in modules.iter().copied().enumerate() {
            let (structs, enums) = project_types(index, &project);
            let mut methods = HashMap::new();
            let mut owned_method_params = HashMap::new();
            add_foreign_methods(
                &foreign_methods(index, &project),
                |method| {
                    method_ids
                        .get(&(method.module, method.imp_idx, method.meth_idx))
                        .copied()
                },
                &mut methods,
                &mut owned_method_params,
            );
            let mut method_bodies = Vec::new();
            for (imp_idx, imp) in mir.impls.iter().enumerate() {
                if !imp.generic_params.is_empty() {
                    continue;
                }
                let ty = target_type_name(&imp.target_type);
                for (meth_idx, method) in imp.methods.iter().enumerate() {
                    if method.sig.generic_params.is_empty() {
                        let id = *method_ids
                            .entry((index, imp_idx, meth_idx))
                            .or_insert_with(|| ids.next().unwrap());
                        methods.insert(
                            (ty.clone(), method.sig.name.clone()),
                            (id, method.sig.return_type.clone(), false),
                        );
                        method_bodies.push((method, id));
                    }
                }
            }
            let fn_ids: Vec<Option<FuncId>> = mir
                .functions
                .iter()
                .enumerate()
                .map(|(function_index, function)| {
                    function.sig.generic_params.is_empty().then(|| {
                        *fn_id_cache
                            .entry((index, function_index))
                            .or_insert_with(|| ids.next().unwrap())
                    })
                })
                .collect();
            let called: CalledImports = callees[index]
                .iter()
                .map(|callee| {
                    let method = callee
                        .split_once("::")
                        .map(|(ty, method)| (ty.to_string(), method.to_string()));
                    let function = callee.rsplit_once('.').and_then(|(module, f)| {
                        imported_fns.get(&(module.to_string(), f.to_string()))
                    });
                    (
                        imported_native.get(callee).cloned(),
                        method.as_ref().and_then(|key| methods.get(key).cloned()),
                        method
                            .as_ref()
                            .and_then(|key| owned_method_params.get(key).cloned()),
                        function.copied(),
                    )
                })
                .collect();
            if let Some(previous) = &last[index]
                && previous.called == called
            {
                imported_native.extend(previous.exports.clone());
                next.extend(previous.exports.clone());
                module_exports.push(previous.exports.clone());
                diagnostics.extend(previous.diagnostics.iter().cloned());
                module_diagnostics.push(previous.diagnostics.clone());
                for (function, id) in mir.functions.iter().zip(fn_ids) {
                    if let Some(id) = id
                        && (function.sig.is_pub || function.sig.is_synthesized())
                    {
                        imported_fns.insert((name.to_string(), function.sig.name.clone()), id);
                    }
                }
                continue;
            }
            let mut meta = ProgramMeta {
                gpu_sites: HashMap::new(),
                structs: &structs,
                struct_by_name: structs
                    .iter()
                    .enumerate()
                    .map(|(index, structure)| (structure.name.clone(), index))
                    .collect(),
                enums: &enums,
                enum_by_name: enums
                    .iter()
                    .enumerate()
                    .map(|(index, enumeration)| (enumeration.name.clone(), index))
                    .collect(),
                methods,
                imported_fns: Cow::Borrowed(&imported_fns),
                fn_ids,
                foreign_fns: jit_ffi::plan_foreign_fns(mir, &mut ids),
                owned_cfg_fns: HashSet::new(),
                cfg_callees: HashMap::new(),
                owned_params: Vec::new(),
                owned_method_params,
                imported_native: Cow::Borrowed(&imported_native),
                owned_imports: &mir.owned_imports,
                call_site_callees: HashSet::new(),
                release_planner: avocet_mir::ReleasePlanner::from_defs(&structs, &enums),
            };
            meta.select_owned_cfg_local(&mir.functions, &mir.impls);
            let native_ids: HashSet<_> = meta.cfg_callees.values().map(|(id, _)| *id).collect();
            let bodies = mir
                .functions
                .iter()
                .zip(&meta.fn_ids)
                .filter_map(|(function, id)| Some((function, (*id)?)))
                .chain(method_bodies)
                .filter(|(function, id)| {
                    !meta.owned_cfg_fns.contains(id)
                        && !(native_ids.contains(id)
                            && (use_fbip_cfg_path(function)
                                || contracted_fbip_general(function).is_some()))
                })
                .map(|(function, _)| (&function.cfg, function.sig.span))
                .chain(
                    mir.tests
                        .iter()
                        .filter(|test| !jit_ownership::use_owned_cfg_test(&test.cfg, &meta))
                        .map(|test| (&test.cfg, test.span)),
                );
            let mut module_diags = Vec::new();
            let mut reported = HashSet::new();
            for (cfg, span) in bodies {
                if reported.insert(span) {
                    module_diags.push(unsupported_body(source, cfg, span));
                }
            }
            let exports = meta.native_exports(name, mir);
            let fn_ids = meta.fn_ids;
            imported_native.extend(exports.clone());
            next.extend(exports.clone());
            module_exports.push(exports.clone());
            diagnostics.extend(module_diags.iter().cloned());
            module_diagnostics.push(module_diags.clone());
            last[index] = Some(ModuleSelection {
                called,
                exports,
                diagnostics: module_diags,
            });
            for (function, id) in mir.functions.iter().zip(fn_ids) {
                if let Some(id) = id
                    && (function.sig.is_pub || function.sig.is_synthesized())
                {
                    imported_fns.insert((name.to_string(), function.sig.name.clone()), id);
                }
            }
        }
        let stable = imported_native == available;
        available = next;
        final_diagnostics = diagnostics;
        final_module_exports = module_exports;
        final_module_diagnostics = module_diagnostics;
        if stable {
            break;
        }
    }
    NativeProjectSelection {
        module_exports: final_module_exports,
        module_diagnostics: final_module_diagnostics,
        diagnostics: final_diagnostics,
    }
}

/// Pre-indexed native selection data for a module's dependency closure, independent of the
/// importing module's own body so incremental editors can reuse it across edits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativeDependencies {
    imported_fns: HashMap<(String, String), FuncId>,
    exports: HashMap<String, NativeExport>,
    structs: Vec<HirStruct>,
    enums: Vec<HirEnum>,
    runtime_records: Vec<HirStruct>,
    methods: HashMap<(String, String), (FuncId, Ty, bool)>,
    owned_method_params: HashMap<(String, String), Vec<bool>>,
    next_func_id: u32,
}

impl NativeDependencies {
    /// Builds the reusable dependency context for `dependencies` (dependency-first, without
    /// generic bodies) and their combined `exports`.
    pub fn new(
        dependencies: &[(&str, &NativeInterface)],
        exports: HashMap<String, NativeExport>,
    ) -> Self {
        let mut next_id = 0u32;
        let mut next_func_id = || {
            let id = FuncId::from_u32(next_id);
            next_id += 1;
            id
        };
        let mut imported_fns = HashMap::new();
        let mut methods = HashMap::new();
        let mut owned_method_params = HashMap::new();
        let mut structs = Vec::new();
        let mut enums = Vec::new();
        let mut runtime_records: Vec<HirStruct> = Vec::new();

        for &(module, interface) in dependencies {
            let program = &interface.0;
            debug_assert!(!has_generic_bodies(program));
            let local = local_types(program);
            for imp in &program.impls {
                if !imp.generic_params.is_empty() {
                    continue;
                }
                let key_type = target_type_name(&qualify_ty(&imp.target_type, module, &local));
                for method in &imp.methods {
                    if !method.sig.generic_params.is_empty() {
                        continue;
                    }
                    let id = next_func_id();
                    let key = (key_type.clone(), method.sig.name.clone());
                    if !methods.contains_key(&key) {
                        let ret = qualify_ty(&method.sig.return_type, module, &local);
                        let is_mut_self = method
                            .sig
                            .params
                            .first()
                            .is_some_and(|p| p.is_self && p.is_mut);
                        methods.insert(key.clone(), (id, ret, is_mut_self));
                        owned_method_params.insert(key, owned_param_flags(method));
                    }
                }
            }
            for function in &program.functions {
                if function.sig.generic_params.is_empty() {
                    let id = next_func_id();
                    if function.sig.is_pub || function.sig.is_synthesized() {
                        imported_fns.insert((module.to_string(), function.sig.name.clone()), id);
                    }
                }
            }
            for &builtin in RUNTIME_RECORDS {
                if !runtime_records.iter().any(|def| def.name == builtin)
                    && let Some(def) = program
                        .imported_structs
                        .iter()
                        .find(|def| def.name == builtin)
                {
                    runtime_records.push(native_runtime_record(def));
                }
            }
            for s in &program.structs {
                if is_runtime_record(&s.name) || s.name.starts_with(avocet_ffi::C_MODULE_PREFIX) {
                    continue;
                }
                let mut s = s.clone();
                s.name = format!("{module}.{}", s.name);
                for field in &mut s.fields {
                    field.ty = qualify_ty(&field.ty, module, &local);
                }
                structs.push(s);
            }
            for e in &program.enums {
                let mut e = e.clone();
                e.name = format!("{module}.{}", e.name);
                for variant in &mut e.variants {
                    match &mut variant.kind {
                        avocet_hir::HirEnumVariantKind::Unit => {}
                        avocet_hir::HirEnumVariantKind::Tuple(tys) => {
                            for t in tys {
                                *t = qualify_ty(t, module, &local);
                            }
                        }
                        avocet_hir::HirEnumVariantKind::Struct(fields) => {
                            for f in fields {
                                f.ty = qualify_ty(&f.ty, module, &local);
                            }
                        }
                    }
                }
                enums.push(e);
            }
        }

        Self {
            imported_fns,
            exports,
            structs,
            enums,
            runtime_records,
            methods,
            owned_method_params,
            next_func_id: next_id,
        }
    }
}

/// Selects the native bodies of `module` from what selection reads of the modules it reaches
/// through `use`: their interfaces, dependencies first, and their native exports. Neither the
/// module nor `dependencies` may have generic bodies
/// ([`NativeInterface::has_generic_bodies`]). Returns the module's native exports, which hold no
/// source positions, and the diagnostics of the bodies the host cannot compile.
pub fn native_module_selection(
    dependencies: &[(&str, &NativeInterface)],
    dependency_exports: &HashMap<String, NativeExport>,
    target: (&str, &SourceFile, &MirProgram),
) -> (HashMap<String, NativeExport>, Vec<Diagnostic>) {
    let deps = NativeDependencies::new(dependencies, dependency_exports.clone());
    native_module_selection_with_deps(&deps, target)
}

/// Like [`native_module_selection`], reusing a precomputed [`NativeDependencies`] built from
/// the module's dependency closure.
pub fn native_module_selection_with_deps(
    deps: &NativeDependencies,
    (name, source, mir): (&str, &SourceFile, &MirProgram),
) -> (HashMap<String, NativeExport>, Vec<Diagnostic>) {
    debug_assert!(!has_generic_bodies(mir));
    let mut ids = (deps.next_func_id..).map(FuncId::from_u32);
    let mut method_ids = HashMap::new();
    for (imp_idx, imp) in mir.impls.iter().enumerate() {
        if imp.generic_params.is_empty() {
            for (meth_idx, method) in imp.methods.iter().enumerate() {
                if method.sig.generic_params.is_empty() {
                    method_ids.insert((imp_idx, meth_idx), ids.next().unwrap());
                }
            }
        }
    }
    let own_fn_ids: Vec<_> = mir
        .functions
        .iter()
        .map(|f| f.sig.generic_params.is_empty().then(|| ids.next().unwrap()))
        .collect();

    let mut structs =
        Vec::with_capacity(mir.structs.len() + deps.runtime_records.len() + deps.structs.len());
    structs.extend(mir.structs.iter().cloned());
    for &builtin in RUNTIME_RECORDS {
        if !structs.iter().any(|def| def.name == builtin)
            && let Some(def) = deps
                .runtime_records
                .iter()
                .find(|def| def.name == builtin)
                .or_else(|| mir.imported_structs.iter().find(|def| def.name == builtin))
        {
            structs.push(native_runtime_record(def));
        }
    }
    structs.extend(deps.structs.iter().cloned());

    let mut enums = Vec::with_capacity(mir.enums.len() + deps.enums.len());
    enums.extend(mir.enums.iter().cloned());
    enums.extend(deps.enums.iter().cloned());

    let mut methods = deps.methods.clone();
    let owned_method_params = deps.owned_method_params.clone();
    let mut method_bodies = Vec::new();
    for (imp_idx, imp) in mir.impls.iter().enumerate() {
        if !imp.generic_params.is_empty() {
            continue;
        }
        let ty = target_type_name(&imp.target_type);
        for (meth_idx, method) in imp.methods.iter().enumerate() {
            if method.sig.generic_params.is_empty() {
                let Some(&id) = method_ids.get(&(imp_idx, meth_idx)) else {
                    continue;
                };
                methods.insert(
                    (ty.clone(), method.sig.name.clone()),
                    (id, method.sig.return_type.clone(), false),
                );
                method_bodies.push((method, id));
            }
        }
    }
    let mut meta = ProgramMeta {
        gpu_sites: HashMap::new(),
        structs: &structs,
        struct_by_name: structs
            .iter()
            .enumerate()
            .map(|(index, structure)| (structure.name.clone(), index))
            .collect(),
        enums: &enums,
        enum_by_name: enums
            .iter()
            .enumerate()
            .map(|(index, enumeration)| (enumeration.name.clone(), index))
            .collect(),
        methods,
        imported_fns: Cow::Borrowed(&deps.imported_fns),
        fn_ids: own_fn_ids,
        foreign_fns: jit_ffi::plan_foreign_fns(mir, &mut ids),
        owned_cfg_fns: HashSet::new(),
        cfg_callees: HashMap::new(),
        owned_params: Vec::new(),
        owned_method_params,
        imported_native: Cow::Borrowed(&deps.exports),
        owned_imports: &mir.owned_imports,
        call_site_callees: HashSet::new(),
        release_planner: avocet_mir::ReleasePlanner::from_defs(&structs, &enums),
    };
    meta.select_owned_cfg_local(&mir.functions, &mir.impls);
    let native_ids: HashSet<_> = meta.cfg_callees.values().map(|(id, _)| *id).collect();
    let bodies = mir
        .functions
        .iter()
        .zip(&meta.fn_ids)
        .filter_map(|(function, id)| Some((function, (*id)?)))
        .chain(method_bodies)
        .filter(|(function, id)| {
            !meta.owned_cfg_fns.contains(id)
                && !(native_ids.contains(id)
                    && (use_fbip_cfg_path(function) || contracted_fbip_general(function).is_some()))
        })
        .map(|(function, _)| (&function.cfg, function.sig.span))
        .chain(
            mir.tests
                .iter()
                .filter(|test| !jit_ownership::use_owned_cfg_test(&test.cfg, &meta))
                .map(|test| (&test.cfg, test.span)),
        );
    let mut diagnostics = Vec::new();
    let mut reported = HashSet::new();
    for (cfg, span) in bodies {
        if reported.insert(span) {
            diagnostics.push(unsupported_body(source, cfg, span));
        }
    }
    (meta.native_exports(name, mir), diagnostics)
}

pub(crate) use avocet_mir::project_types::{
    RUNTIME_RECORDS, is_runtime_record, local_types, qualify_ty, qualify_ty_for_module,
};

pub(crate) fn native_runtime_record(definition: &HirStruct) -> HirStruct {
    definition.clone()
}

/// The struct and enum definitions module `own` of `modules` sees: its own, then every
/// other module's under qualified names.
pub(crate) fn project_types(
    own: usize,
    modules: &[(&str, &MirProgram)],
) -> (Vec<HirStruct>, Vec<HirEnum>) {
    let (_, own_mir) = modules[own];
    let mut structs = own_mir.structs.clone();
    for &builtin in RUNTIME_RECORDS {
        if !structs.iter().any(|def| def.name == builtin)
            && let Some(error) = modules
                .iter()
                .find_map(|(_, mir)| mir.imported_structs.iter().find(|def| def.name == builtin))
        {
            structs.push(native_runtime_record(error));
        }
    }
    let mut enums = own_mir.enums.clone();
    let (foreign_structs, foreign_enums) = avocet_mir::project_types::foreign_types(own, modules);
    structs.extend(foreign_structs);
    enums.extend(foreign_enums);
    (structs, enums)
}

/// A concrete impl method of another module, as an importer calls it.
pub(crate) struct ForeignMethod<'a> {
    /// Index of the defining module in the project.
    pub(crate) module: usize,
    pub(crate) imp_idx: usize,
    pub(crate) meth_idx: usize,
    /// The target type's name inside the defining module (its symbol spelling).
    pub(crate) own_type_name: String,
    /// The `(qualified type name, method name)` key an importer looks it up by.
    pub(crate) key: (String, String),
    /// The return type, qualified.
    pub(crate) ret: Ty,
    pub(crate) is_mut_self: bool,
    /// Which parameters (receiver first) the method takes `owned`.
    pub(crate) owned: Vec<bool>,
    pub(crate) method: &'a MirFn,
}

/// The concrete impl methods of every module of `modules` but `own`.
pub(crate) fn foreign_methods<'a>(
    own: usize,
    modules: &[(&str, &'a MirProgram)],
) -> Vec<ForeignMethod<'a>> {
    let (own_module, own_mir) = modules[own];
    let own_local = local_types(own_mir);
    let mut out = Vec::new();
    for (idx, (module, mir)) in modules.iter().enumerate() {
        if idx == own {
            continue;
        }
        let local = local_types(mir);
        for (imp_idx, imp) in mir.impls.iter().enumerate() {
            if !imp.generic_params.is_empty() {
                continue;
            }
            let own_type_name = target_type_name(&imp.target_type);
            let key_type = target_type_name(&qualify_ty_for_module(
                &imp.target_type,
                module,
                &local,
                own_module,
                &own_local,
            ));
            for (meth_idx, m) in imp.methods.iter().enumerate() {
                if !m.sig.generic_params.is_empty() {
                    continue;
                }
                out.push(ForeignMethod {
                    module: idx,
                    imp_idx,
                    meth_idx,
                    own_type_name: own_type_name.clone(),
                    key: (key_type.clone(), m.sig.name.clone()),
                    ret: qualify_ty_for_module(
                        &m.sig.return_type,
                        module,
                        &local,
                        own_module,
                        &own_local,
                    ),
                    is_mut_self: m.sig.params.first().is_some_and(|p| p.is_self && p.is_mut),
                    owned: owned_param_flags(m),
                    method: m,
                });
            }
        }
    }
    out
}

/// Which parameters of `f` Perceus made `owned` heap parameters.
pub(crate) fn owned_param_flags(f: &MirFn) -> Vec<bool> {
    f.cfg
        .params
        .iter()
        .map(|p| p.ownership == avocet_mir::ParamOwnership::Owned && avocet_mir::needs_rc(&p.ty))
        .collect()
}

/// Adds the methods of `foreign` to a module's method and ownership tables, keeping the
/// module's own method of the same key.
pub(crate) fn add_foreign_methods<Id: Copy>(
    foreign: &[ForeignMethod<'_>],
    id_of: impl Fn(&ForeignMethod<'_>) -> Option<Id>,
    methods: &mut HashMap<(String, String), (Id, Ty, bool)>,
    owned_method_params: &mut HashMap<(String, String), Vec<bool>>,
) {
    for f in foreign {
        if methods.contains_key(&f.key) {
            continue;
        }
        let Some(id) = id_of(f) else {
            continue;
        };
        methods.insert(f.key.clone(), (id, f.ret.clone(), f.is_mut_self));
        owned_method_params.insert(f.key.clone(), f.owned.clone());
    }
}

/// The host target native code generation compiles for, such as `x86_64-pc-windows-msvc`.
pub(crate) fn host_target() -> String {
    cranelift_native::builder().map_or_else(|_| "host".to_string(), |isa| isa.triple().to_string())
}

/// `E4017` for a body whose operation the native ownership path does not support yet: what it
/// is, where it is and the target (FN-4).
pub(crate) fn unsupported_body(
    source: &avocet_diag::SourceFile,
    cfg: &avocet_mir::MirCfgBody,
    body_span: avocet_diag::ByteSpan,
) -> avocet_diag::Diagnostic {
    use avocet_diag::{Diagnostic, ErrorCode, SpanRole};
    let target = host_target();
    let Some(rejection) = jit_ownership::rejection(cfg) else {
        return Diagnostic::builder(
            ErrorCode::E4017,
            format!("Native code for '{target}' does not support this body yet."),
        )
        .with_span(source.diagnostic_span(body_span, SpanRole::Primary, None, true))
        .with_patch(unsupported_patch())
        .build();
    };
    let message = format!(
        "Native code for '{target}' does not support {} in this body yet.",
        rejection.what
    );
    match rejection.span {
        Some(span) if span != body_span => Diagnostic::builder(ErrorCode::E4017, message)
            .with_span(source.diagnostic_span(
                span,
                SpanRole::Primary,
                Some("not supported by native code generation".to_string()),
                true,
            ))
            .with_span(source.diagnostic_span(
                body_span,
                SpanRole::Secondary,
                Some("in this body".to_string()),
                false,
            ))
            .with_patch(unsupported_patch())
            .build(),
        _ => Diagnostic::builder(ErrorCode::E4017, message)
            .with_span(source.diagnostic_span(body_span, SpanRole::Primary, None, true))
            .with_patch(unsupported_patch())
            .build(),
    }
}

fn unsupported_patch() -> avocet_diag::Patch {
    avocet_diag::Patch::review_unsupported_operation(
        "Review the unsupported operation",
        "Native code generation does not support this operation or value type yet. Use a supported value type for the binding, or move the operation into a helper whose types native code supports.",
    )
}
