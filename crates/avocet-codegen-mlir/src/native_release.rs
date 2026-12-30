//! Selects the optimized MLIR operations with executable host runtime lowering.

use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};

use avocet_hir::Ty;
use avocet_mir::{MirProgram, ParamOwnership};

use crate::dialect::{ArithIntBinOp, MlirAttr, MlirModule, MlirOp, MlirType, MlirValue};
use crate::llvm_lower::{
    builtin_name, clif_i128_ty, emit_llvm_module, host_llvm_triple, native_user_symbol,
    string_attr, verify_llvm_ir,
};
use crate::{ContractOptStats, MlirLowerOptions, verify_mlir_module};

/// One function of a mixed Release build as Cranelift declares it (Week 93): its symbol, and
/// its parameters (`mut` ones by address) and return in the Cranelift value ABI, where every
/// value except `f32` and `f64` is an `i64` word.
#[derive(Clone, Debug)]
struct CraneliftAbi {
    symbol: String,
    params: Vec<(Ty, bool)>,
    ret: Ty,
}

/// A host module prepared for a mixed LLVM/Cranelift Release build (Week 93). The functions
/// with a body are emitted by LLVM; the others keep only their signature and are called in the
/// Cranelift object, which also holds the entry point.
pub struct NativeRelease {
    pub module: MlirModule,
    pub checks: ContractOptStats,
    /// Cranelift symbols of the user functions the LLVM object defines.
    pub llvm_symbols: Vec<String>,
    /// User functions left to Cranelift, with the type or operation that keeps them there.
    pub cranelift_fns: Vec<(String, String)>,
    abi: HashMap<String, CraneliftAbi>,
    /// Which parameters of each function consume a heap argument, for closure adapters.
    owned: HashMap<String, Vec<bool>>,
}

impl NativeRelease {
    /// The number of concrete user functions and methods.
    pub fn total_fns(&self) -> usize {
        self.llvm_fns() + self.cranelift_fns.len()
    }

    /// The number of these that LLVM compiles. A contract clause counts as part of its function.
    pub fn llvm_fns(&self) -> usize {
        let clause = |symbol: &&String| !avocet_mir::contracts::is_clause_symbol(symbol);
        self.llvm_symbols.iter().filter(clause).count()
    }
}

/// One module of a workspace Release build (Week 94). Its functions are exported under the
/// Cranelift module ABI (`avocet_mod_<module>_fn_<name>`), and its calls to other modules'
/// functions go to those symbols.
pub struct WorkspaceModule<'a> {
    /// The module's name, as `module.fn` call spellings write it.
    pub name: &'a str,
    /// Every module of the program, this one included, prepared as Cranelift compiles them.
    pub project: &'a [(String, &'a MirProgram)],
    /// The `module.fn` spellings Cranelift callers in other modules call with the native
    /// convention: they hand an `owned` heap argument over to the callee.
    pub native_exports: &'a HashSet<String>,
}

/// The `avocet_mod_<module>_fn_<name>` symbol of a module function (hex-encoded module name).
fn module_fn_symbol(module: &str, name: &str) -> String {
    let segment: String = module.bytes().map(|b| format!("{b:02x}")).collect();
    format!("avocet_mod_{segment}_fn_{name}")
}

/// The name Cranelift gives the target type of an impl in method symbols.
fn impl_type_name(ty: &Ty) -> String {
    match ty {
        Ty::Named { name, .. } => name.clone(),
        other => other.to_string(),
    }
}

/// The Cranelift symbol of method `m_idx` of impl `imp_idx` (`avocet_impl_...`, or
/// `avocet_mod_<module>_impl_...` in a workspace).
fn method_symbol(
    module: Option<&str>,
    imp_idx: usize,
    m_idx: usize,
    ty: &str,
    name: &str,
) -> String {
    match module {
        Some(module) => {
            let segment: String = module.bytes().map(|b| format!("{b:02x}")).collect();
            let ty = ty.replace(['.', '-'], "_");
            format!("avocet_mod_{segment}_impl_{imp_idx}_{m_idx}_{ty}_{name}")
        }
        None => format!(
            "avocet_impl_{imp_idx}_{m_idx}_{}_{name}",
            ty.replace('.', "_")
        ),
    }
}

/// Whether `function` consumes a heap argument (an `owned` reference-counted parameter).
fn takes_owned_heap(function: &avocet_mir::MirFn) -> bool {
    function
        .cfg
        .params
        .iter()
        .any(|p| p.ownership == ParamOwnership::Owned && avocet_mir::needs_rc(&p.ty))
}

/// The other modules' concrete functions `program` calls, by call spelling.
fn imported_fns<'a>(
    program: &MirProgram,
    module: &WorkspaceModule<'a>,
) -> Vec<(String, String, &'a avocet_mir::MirFn)> {
    let mut callees = HashSet::new();
    let bodies = program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|imp| &imp.methods));
    for function in bodies {
        for block in &function.cfg.blocks {
            for inst in &block.insts {
                if let avocet_mir::MirInst::Assign {
                    rvalue: avocet_mir::MirRvalue::Call { callee, .. },
                    ..
                }
                | avocet_mir::MirInst::Eval {
                    rvalue: avocet_mir::MirRvalue::Call { callee, .. },
                    ..
                } = inst
                {
                    callees.insert(callee.clone());
                }
            }
        }
    }
    let mut imports = Vec::new();
    for callee in callees {
        // The longest module name that prefixes the spelling (`geo.shapes.area`).
        let target = module
            .project
            .iter()
            .filter(|(name, _)| name != module.name)
            .filter_map(|(name, mir)| {
                let rest = callee.strip_prefix(name.as_str())?.strip_prefix('.')?;
                let function = mir
                    .functions
                    .iter()
                    .find(|f| f.sig.name == rest && f.sig.generic_params.is_empty())?;
                Some((name, function))
            })
            .max_by_key(|(name, _)| name.len());
        if let Some((name, function)) = target {
            imports.push((callee, module_fn_symbol(name, &function.sig.name), function));
            continue;
        }
        // A method of another module's type: `module.Type::method`. Any other module can implement
        // a trait for the type.
        let Some((qualified, method)) = callee.split_once("::") else {
            continue;
        };
        let mut others = module
            .project
            .iter()
            .filter(|(name, _)| name != module.name);
        let target = others.find_map(|(name, mir)| {
            let own = qualified
                .strip_prefix(name.as_str())
                .and_then(|rest| rest.strip_prefix('.'));
            let implements = |imp: &avocet_mir::MirImpl| {
                let ty = impl_type_name(&imp.target_type);
                imp.generic_params.is_empty() && (Some(ty.as_str()) == own || ty == qualified)
            };
            mir.impls
                .iter()
                .enumerate()
                .filter(|(_, imp)| implements(imp))
                .find_map(|(imp_idx, imp)| {
                    let (m_idx, m) =
                        imp.methods.iter().enumerate().find(|(_, m)| {
                            m.sig.name == method && m.sig.generic_params.is_empty()
                        })?;
                    let ty = impl_type_name(&imp.target_type);
                    Some((method_symbol(Some(name), imp_idx, m_idx, &ty, method), m))
                })
        });
        if let Some((symbol, m)) = target {
            imports.push((callee.clone(), symbol, m));
        }
    }
    imports.sort_by(|a, b| a.0.cmp(&b.0));
    imports
}

/// The record and enum definitions a program's types refer to.
struct TypeCtx<'a> {
    layouts: avocet_hir::ValueLayouts<'a>,
    enums: crate::lower::EnumDefs,
}

/// Whether LLVM can hold a value of type `ty`: a scalar, or a heap value it can release as
/// Cranelift lays it out (`lower::release_layout`, Week 94).
fn supported_ty(ctx: &TypeCtx<'_>, ty: &Ty) -> bool {
    match ty {
        Ty::I8
        | Ty::I16
        | Ty::I32
        | Ty::I64
        | Ty::U8
        | Ty::U16
        | Ty::U32
        | Ty::U64
        | Ty::F32
        | Ty::F64
        | Ty::Bool
        | Ty::Str
        | Ty::Unit => true,
        Ty::Named { name, .. } if name == "std.time.Duration" || name == "std.time.Instant" => true,
        // A callback handle word (Week 95).
        Ty::Named { name, .. } if name == avocet_ffi::FFI_CALLBACK => true,
        // A C struct record (`c:point.h.Point`), released like any record (Week 97).
        Ty::Named { name, .. } if name.starts_with("c:") => true,
        // A C string view: a pointer word (Week 97).
        Ty::Named { name, .. } if name == avocet_ffi::FFI_VIEW => true,
        // A pin guard: the pinned buffer's pointer word (Week 97).
        Ty::Named { name, .. } if name == avocet_ffi::FFI_PIN_GUARD => true,
        // A raw C pointer, null for `none` (Week 96).
        Ty::Named { name, .. } if name == avocet_ffi::FFI_PTR => true,
        Ty::Optional(inner) if matches!(inner.as_ref(), Ty::Named { name, .. } if name == avocet_ffi::FFI_PTR) => {
            true
        }
        // An arena handle: an `i128` LLVM keeps inside its functions (`none` is 0), and a
        // pool of values it can release (Week 97).
        Ty::Named { name, .. } if name == "std.arena.Id" => true,
        Ty::Optional(inner) if inner.named_type_name() == Some("std.arena.Id") => true,
        Ty::Named { name, args } if name == "std.arena.Pool" => args
            .first()
            .is_some_and(|elem| supported_ty(ctx, elem) && pool_elem_supported(ctx, elem)),
        Ty::Named { name, .. } if name == "TaskScope" => true,
        Ty::Named { name, args } if name == "TaskHandle" => {
            args.first().is_none_or(|elem| supported_ty(ctx, elem))
        }
        Ty::Named { name, .. } if name.starts_with("std.arena.") || name.starts_with("ffi.") => {
            false
        }
        _ => crate::lower::release_layout(&ctx.layouts, &ctx.enums, ty).is_some_and(|k| k != "w"),
    }
}

/// Whether LLVM can store values of type `elem` in a pool: their `ValueDescriptorV1` is known.
fn pool_elem_supported(ctx: &TypeCtx<'_>, elem: &Ty) -> bool {
    crate::lower::pool_elem_supported(&ctx.layouts, &ctx.enums, elem)
        // The niche optional `get` returns for a C handle is not lowered here.
        && !elem.named_type_name().is_some_and(|name| name.starts_with("ffi."))
}

/// Why `function` cannot be emitted by LLVM because of a type, if it cannot.
fn unsupported_types(ctx: &TypeCtx<'_>, function: &avocet_mir::MirFn) -> Option<String> {
    let cfg = &function.cfg;
    if !supported_ty(ctx, &cfg.return_type) {
        return Some(format!("return type '{}'", cfg.return_type));
    }
    if let Some(p) = cfg.params.iter().find(|p| !supported_ty(ctx, &p.ty)) {
        let mode = if p.ownership == ParamOwnership::MutRef {
            "mut "
        } else {
            ""
        };
        return Some(format!("parameter '{}: {mode}{}'", p.name, p.ty));
    }
    cfg.locals
        .iter()
        .map(|l| &l.ty)
        .chain(cfg.temps.iter().map(|t| &t.ty))
        .find(|ty| !supported_ty(ctx, ty))
        .map(|ty| format!("value of type '{ty}'"))
}

/// Lowers a host module for executable LLVM emission, preserving the source CFG's loop exits
/// and signed arithmetic. Each concrete function whose types and operations have an executable
/// LLVM lowering keeps its body; the others are left to Cranelift (Week 93).
pub fn prepare_native_release(
    program: &MirProgram,
    options: &MlirLowerOptions,
) -> Result<NativeRelease, String> {
    prepare(program, options, None)
}

/// [`prepare_native_release`] for one module of a workspace (Week 94). The module sees every
/// other module's records and enums, as Cranelift's workspace build does, so a record of an
/// imported module lays out even when the records inside it come from modules it does not
/// import itself.
pub fn prepare_native_release_module(
    program: &MirProgram,
    options: &MlirLowerOptions,
    module: &WorkspaceModule<'_>,
) -> Result<NativeRelease, String> {
    let view: Vec<(&str, &MirProgram)> = module
        .project
        .iter()
        .map(|(name, mir)| (name.as_str(), *mir))
        .collect();
    let Some(own) = view.iter().position(|(name, _)| *name == module.name) else {
        return prepare(program, options, Some(module));
    };
    let (structs, enums) = avocet_mir::project_types::foreign_types(own, &view);
    let mut program = program.clone();
    for s in structs {
        if !program
            .imported_structs
            .iter()
            .any(|known| known.name == s.name)
        {
            program.imported_structs.push(s);
        }
    }
    for e in enums {
        if !program
            .imported_enums
            .iter()
            .any(|known| known.name == e.name)
        {
            program.imported_enums.push(e);
        }
    }
    prepare(&program, options, Some(module))
}

fn prepare(
    program: &MirProgram,
    options: &MlirLowerOptions,
    workspace: Option<&WorkspaceModule<'_>>,
) -> Result<NativeRelease, String> {
    let all_structs: Vec<_> = program
        .structs
        .iter()
        .chain(program.imported_structs.iter())
        .cloned()
        .collect();
    let ctx = TypeCtx {
        layouts: avocet_hir::ValueLayouts::new(&all_structs),
        enums: program
            .enums
            .iter()
            .chain(program.imported_enums.iter())
            .map(|e| (e.name.clone(), e.clone()))
            .collect(),
    };
    let mut abi = HashMap::new();
    let mut cranelift_fns = Vec::new();
    let mut keep_body = HashSet::new();
    let mut generic = HashSet::new();
    for function in &program.functions {
        if !function.sig.generic_params.is_empty() {
            generic.insert(function.cfg.name.clone());
            continue;
        }
        let symbol = match workspace {
            Some(module) => module_fn_symbol(module.name, &function.sig.name),
            None => format!("avocet_fn_{}_{}", function.sig.id.0, function.sig.name),
        };
        abi.insert(
            function.cfg.name.clone(),
            CraneliftAbi {
                symbol,
                params: function
                    .sig
                    .params
                    .iter()
                    .map(|p| (p.ty.clone(), p.is_mut))
                    .collect(),
                ret: function.sig.return_type.clone(),
            },
        );
        // A Cranelift caller in another module hands an `owned` argument over only to a
        // function it calls with the native convention.
        let exported = function.sig.is_pub || function.sig.is_synthesized();
        let stranded_owned = workspace.is_some_and(|module| {
            exported
                && takes_owned_heap(function)
                && !module
                    .native_exports
                    .contains(&format!("{}.{}", module.name, function.sig.name))
        });
        let reason = forced_cranelift_reason(workspace.map(|m| m.name), &function.cfg.name)
            .or_else(|| unsupported_types(&ctx, function))
            .or_else(|| {
                stranded_owned.then(|| {
                    "owned parameter that callers in other modules do not hand over".to_string()
                })
            });
        match reason {
            Some(reason) => cranelift_fns.push((function.cfg.name.clone(), reason)),
            None => {
                keep_body.insert(function.cfg.name.clone());
            }
        }
    }
    // Methods use their receiver-qualified CFG names and Cranelift's method symbols.
    for (imp_idx, imp) in program.impls.iter().enumerate() {
        for (m_idx, method) in imp.methods.iter().enumerate() {
            if !imp.generic_params.is_empty() || !method.sig.generic_params.is_empty() {
                generic.insert(method.cfg.name.clone());
                continue;
            }
            let ty = impl_type_name(&imp.target_type);
            abi.insert(
                method.cfg.name.clone(),
                CraneliftAbi {
                    symbol: method_symbol(
                        workspace.map(|m| m.name),
                        imp_idx,
                        m_idx,
                        &ty,
                        &method.sig.name,
                    ),
                    params: method
                        .sig
                        .params
                        .iter()
                        .map(|p| (p.ty.clone(), p.is_mut))
                        .collect(),
                    ret: method.sig.return_type.clone(),
                },
            );
            let stranded_owned = workspace.is_some_and(|module| {
                takes_owned_heap(method)
                    && !module
                        .native_exports
                        .contains(&format!("{}.{ty}::{}", module.name, method.sig.name))
            });
            let reason = forced_cranelift_reason(workspace.map(|m| m.name), &method.cfg.name)
                .or_else(|| unsupported_types(&ctx, method))
                .or_else(|| {
                    stranded_owned.then(|| {
                        "owned parameter that callers in other modules do not hand over".to_string()
                    })
                });
            match reason {
                Some(reason) => cranelift_fns.push((method.cfg.name.clone(), reason)),
                None => {
                    keep_body.insert(method.cfg.name.clone());
                }
            }
        }
    }

    // Calls to other modules' functions go to their module ABI symbols. One that consumes a
    // heap argument is callable only where Perceus hands the argument over (`owned_imports`).
    let imports = workspace.map_or_else(Vec::new, |module| imported_fns(program, module));
    let mut import_ok = HashMap::new();
    for (spelling, symbol, function) in &imports {
        abi.insert(
            spelling.clone(),
            CraneliftAbi {
                symbol: symbol.clone(),
                params: function
                    .sig
                    .params
                    .iter()
                    .map(|p| (p.ty.clone(), p.is_mut))
                    .collect(),
                ret: function.sig.return_type.clone(),
            },
        );
        import_ok.insert(
            spelling.clone(),
            !takes_owned_heap(function) || program.owned_imports.contains(spelling),
        );
    }
    let externs: Vec<_> = imports
        .iter()
        .map(|(spelling, _, function)| (spelling.clone(), &function.cfg))
        .collect();
    let mut module = crate::lower::lower_mir_for_native_release(program, options, &externs);
    verify_mlir_module(&module)?;
    module.functions.retain(|f| !generic.contains(&f.name));
    for func in &mut module.functions {
        // User functions and methods LLVM does not emit keep their signature for calls.
        if abi.contains_key(&func.name) && !keep_body.contains(&func.name) {
            func.blocks.clear();
        }
    }
    let checks = crate::bounds_flow::eliminate_redundant_checks(&mut module);
    crate::scf_memref_lower::lower_scf_memref(&mut module, false);
    // Release executables use this prepared module directly. Apply the same LLVM hot-loop
    // attributes/folding as the analysis emitter so inlining hints reach the actual object.
    crate::hot_opt::run_hot_loop_opt_pass(&mut module);
    verify_mlir_module(&module)?;

    // A body stays in LLVM while its operations lower and each callee is emitted by LLVM or
    // reachable through a Cranelift symbol of the shared word ABI (an arena `Id` as
    // Cranelift's `i128`, Week 97). Dropping one body can strand
    // its callers, so repeat until nothing changes.
    loop {
        let mut rejected = Vec::new();
        for func in module.functions.iter().filter(|f| !f.blocks.is_empty()) {
            let reason = func
                .blocks
                .iter()
                .try_for_each(|block| {
                    check_ops(&block.ops, &module).map_err(|op| format!("operation '{op}'"))
                })
                .and_then(|()| {
                    let mut callees = Vec::new();
                    for block in &func.blocks {
                        collect_callees(&block.ops, &mut callees);
                    }
                    callees.into_iter().try_for_each(|callee| {
                        let target = module.functions.iter().find(|f| f.name == callee);
                        // An LLVM caller holds a `mut` heap argument as the object pointer, so
                        // it could not observe a Cranelift callee that replaces the object.
                        let replaces_heap = target.is_some_and(|f| {
                            f.params
                                .iter()
                                .zip(abi.get(&callee).map(|a| &a.params[..]).unwrap_or(&[]))
                                .any(|(p, (_, is_mut))| {
                                    *is_mut
                                        && p.ty != MlirType::AvocetPtr
                                        && native_ty(&p.ty) == "ptr"
                                })
                        });
                        let callable = target.is_some_and(|f| !f.blocks.is_empty())
                            || (abi.contains_key(&callee)
                                && !replaces_heap
                                && import_ok.get(&callee).copied().unwrap_or(true));
                        if callable {
                            Ok(())
                        } else {
                            Err(format!("call to '{callee}', which Cranelift compiles"))
                        }
                    })
                });
            if let Err(reason) = reason {
                rejected.push((func.name.clone(), reason));
            }
        }
        if rejected.is_empty() {
            break;
        }
        for (name, reason) in rejected {
            if let Some(func) = module.functions.iter_mut().find(|f| f.name == name) {
                func.blocks.clear();
            }
            if abi.contains_key(&name) && !import_ok.contains_key(&name) {
                cranelift_fns.push((name, reason));
            }
        }
    }
    let llvm_symbols = module
        .functions
        .iter()
        .filter(|f| !f.blocks.is_empty())
        .filter_map(|f| abi.get(&f.name).map(|a| a.symbol.clone()))
        .collect();
    let owned = program
        .functions
        .iter()
        .map(|f| {
            let flags = f
                .cfg
                .params
                .iter()
                .map(|p| p.ownership == ParamOwnership::Owned && avocet_mir::needs_rc(&p.ty))
                .collect();
            (f.cfg.name.clone(), flags)
        })
        .collect();
    Ok(NativeRelease {
        module,
        checks,
        llvm_symbols,
        cranelift_fns,
        abi,
        owned,
    })
}

fn collect_callees(ops: &[MlirOp], out: &mut Vec<String>) {
    for op in ops {
        match op {
            MlirOp::FuncCall { callee, .. } => out.push(callee.clone()),
            // A closure's adapter calls its target (Week 95).
            MlirOp::AvocetGeneric { op_name, attrs, .. }
                if matches!(
                    op_name.as_str(),
                    "avocet.closure_new" | "avocet.task_spawn" | "avocet.task_timeout"
                ) =>
            {
                if let Some(target) = string_attr(attrs, "target") {
                    out.push(target.to_string());
                }
            }
            // A Map equality calls the generated equality function of its value type.
            MlirOp::AvocetGeneric { op_name, attrs, .. } if op_name == "avocet.map_eq" => {
                if let Some(target) = string_attr(attrs, "value_fn") {
                    out.push(target.to_string());
                }
            }
            MlirOp::ScfIf {
                then_ops, else_ops, ..
            } => {
                collect_callees(then_ops, out);
                collect_callees(else_ops, out);
            }
            MlirOp::ScfFor { body_ops, .. } | MlirOp::AffineFor { body_ops, .. } => {
                collect_callees(body_ops, out);
            }
            _ => {}
        }
    }
}

fn check_ops(ops: &[MlirOp], module: &MlirModule) -> Result<(), String> {
    for op in ops {
        let supported = match op {
            MlirOp::ConstInt { .. }
            | MlirOp::ConstBool { .. }
            | MlirOp::ConstFloat { .. }
            | MlirOp::ArithFloatBin { .. }
            | MlirOp::ConstIndex { .. }
            | MlirOp::IndexCast { .. }
            | MlirOp::CmpI { .. }
            | MlirOp::MemRefAlloca { .. }
            | MlirOp::AvocetAssume { .. }
            | MlirOp::AvocetAssert { .. }
            | MlirOp::AvocetDup { .. } => true,
            MlirOp::CmpF { .. } => true,
            // Integer `/` and `%` get Cranelift's zero-divisor check (Week 93).
            MlirOp::ArithIntBin { op, ty, .. } => match op {
                ArithIntBinOp::DivSI | ArithIntBinOp::RemSI => *ty == MlirType::I64,
                _ => true,
            },
            MlirOp::AvocetDrop {
                ty,
                payload_size,
                payload_align,
                ..
            } => {
                // Boxes are released through `avocet.drop_value` and their layout (Week 94).
                let _ = (payload_size, payload_align);
                *ty == MlirType::AvocetStr || is_scalar_list(ty)
            }
            MlirOp::AvocetDropReuse { .. }
            | MlirOp::AvocetAllocAt { .. }
            | MlirOp::AvocetPromoteAtomic { .. } => true,
            MlirOp::MemRefDim { memref_ty, .. } => is_scalar_list(memref_ty),
            MlirOp::MemRefLoad {
                indices, memref_ty, ..
            }
            | MlirOp::MemRefStore {
                indices, memref_ty, ..
            } => {
                if indices.is_empty() {
                    matches!(memref_ty, MlirType::MemRef0D(_))
                } else {
                    indices.len() == 1 && is_scalar_list(memref_ty)
                }
            }
            MlirOp::FuncCall { callee, args, .. } => module.functions.iter().any(|f| {
                f.name == *callee
                    && args.iter().zip(&f.params).all(|((_, arg), param)| {
                        let exact =
                            |ty: &MlirType| matches!(ty, MlirType::F32 | MlirType::AvocetPtr);
                        (!exact(&param.ty) && !exact(arg)) || *arg == param.ty
                    })
            }),
            MlirOp::ScfIf {
                then_ops, else_ops, ..
            } => {
                check_ops(then_ops, module)?;
                check_ops(else_ops, module)?;
                true
            }
            MlirOp::ScfFor { body_ops, .. } => {
                check_ops(body_ops, module)?;
                true
            }
            MlirOp::AvocetGeneric {
                op_name,
                operands,
                result,
                attrs,
            } => match op_name.as_str() {
                "avocet.par_runtime" => {
                    let list = |ty: &MlirType, elem| {
                        is_scalar_list(ty) && ty.element_type() == Some(&elem)
                    };
                    match (string_attr(attrs, "symbol"), operands.as_slice(), result) {
                        (
                            Some("avocet_par_alloc_list_layout"),
                            [(_, MlirType::Index), (_, MlirType::I64)],
                            Some((_, ty)),
                        ) => is_scalar_list(ty),
                        (
                            Some("avocet_par_dot_f64"),
                            [(_, a), (_, b), (_, MlirType::F64)],
                            Some((_, MlirType::F64)),
                        ) => list(a, MlirType::F64) && a == b,
                        (
                            Some("avocet_par_zip_binop_f64"),
                            [(_, a), (_, b), (_, MlirType::I64)],
                            Some((_, out)),
                        ) => list(a, MlirType::F64) && a == b && a == out,
                        (
                            Some("avocet_par_map_affine_f64"),
                            [(_, a), (_, MlirType::F64), (_, MlirType::F64)],
                            Some((_, out)),
                        ) => list(a, MlirType::F64) && a == out,
                        (
                            Some("avocet_par_scale_add_f32" | "avocet_par_scale_add_f64"),
                            [(_, a), (_, b), (_, alpha)],
                            Some((_, out)),
                        ) => {
                            let elem = if string_attr(attrs, "symbol")
                                == Some("avocet_par_scale_add_f32")
                            {
                                MlirType::F32
                            } else {
                                MlirType::F64
                            };
                            *alpha == elem && list(a, elem) && a == b && a == out
                        }
                        (
                            Some("avocet_par_reduce_sum_f32" | "avocet_par_reduce_sum_f64"),
                            [(_, a), (_, init)],
                            Some((_, out)),
                        ) => {
                            let elem = if string_attr(attrs, "symbol")
                                == Some("avocet_par_reduce_sum_f32")
                            {
                                MlirType::F32
                            } else {
                                MlirType::F64
                            };
                            *init == elem && init == out && list(a, elem)
                        }
                        _ => false,
                    }
                }
                "avocet.float_neg" => matches!(
                    (operands.as_slice(), result),
                    ([(_, MlirType::F32)], Some((_, MlirType::F32)))
                        | ([(_, MlirType::F64)], Some((_, MlirType::F64)))
                ),
                "avocet.float_abs" | "avocet.float_sqrt" => matches!(
                    (operands.as_slice(), result),
                    ([(_, MlirType::F32)], Some((_, MlirType::F32)))
                        | ([(_, MlirType::F64)], Some((_, MlirType::F64)))
                ),
                "avocet.float_minmax" => matches!(
                    (operands.as_slice(), result),
                    (
                        [(_, MlirType::F32), (_, MlirType::F32)],
                        Some((_, MlirType::F32))
                    ) | (
                        [(_, MlirType::F64), (_, MlirType::F64)],
                        Some((_, MlirType::F64))
                    )
                ),
                "avocet.checked_int" => matches!(
                    operands.as_slice(),
                    [(_, MlirType::I64), (_, MlirType::I64)]
                ),
                "avocet.checked_shift" => matches!(
                    operands.as_slice(),
                    [(_, MlirType::I64), (_, MlirType::I64)]
                ),
                "avocet.checked_clamp" => operands.len() == 3,
                "avocet.alloca"
                | "avocet.async_slot"
                | "avocet.load"
                | "avocet.store"
                | "avocet.defer_cleanup"
                | "avocet.bounds_trap"
                | "avocet.trap"
                | "avocet.const_str"
                | "avocet.const_none"
                | "avocet.token_is_valid"
                | "avocet.async_exit_none" => true,
                // The address of a heap value inside a record, tuple or list (`mut` argument).
                "avocet.borrow_field" => {
                    result.is_some()
                        && operands.len() == 1
                        && attrs.iter().any(|(key, _)| key == "offset")
                }
                "avocet.borrow_index" => matches!(
                    (operands.as_slice(), result),
                    ([_, (_, MlirType::I64)], Some((_, MlirType::AvocetPtr)))
                ),
                "avocet.ffi_addr_of" => matches!(
                    (operands.as_slice(), result),
                    ([(_, MlirType::AvocetPtr)], Some((_, MlirType::AvocetObj)))
                ),
                "avocet.ffi_read_field" => {
                    matches!(operands.as_slice(), [(_, MlirType::AvocetObj)])
                        && matches!(
                            (string_attr(attrs, "kind"), result),
                            (Some("i8" | "u8"), Some((_, MlirType::I8 | MlirType::I64)))
                                | (
                                    Some("i16" | "u16"),
                                    Some((_, MlirType::I16 | MlirType::I64))
                                )
                                | (
                                    Some("i32" | "u32"),
                                    Some((_, MlirType::I32 | MlirType::I64))
                                )
                                | (Some("i64" | "u64"), Some((_, MlirType::I64)))
                                | (Some("bool"), Some((_, MlirType::I1 | MlirType::I64)))
                                | (Some("f32"), Some((_, MlirType::F32)))
                                | (Some("f64"), Some((_, MlirType::F64)))
                                | (Some("ptr"), Some((_, MlirType::AvocetObj)))
                        )
                        && attrs
                            .iter()
                            .any(|(k, v)| k == "offset" && matches!(v, MlirAttr::Int(_)))
                }
                "avocet.task_sleep_ms" => matches!(operands.as_slice(), [(_, MlirType::I64)]),
                "avocet.task_await" => matches!(
                    operands.as_slice(),
                    [(_, MlirType::AvocetTaskHandle | MlirType::AvocetObj)]
                ),
                "avocet.task_spawn" | "avocet.task_timeout" => {
                    !operands.is_empty()
                        && string_attr(attrs, "target")
                            .is_some_and(|target| module.functions.iter().any(|f| f.name == target))
                }
                "avocet.str_concat" | "avocet.str_append_owned" => matches!(
                    operands.as_slice(),
                    [(_, MlirType::AvocetStr), (_, MlirType::AvocetStr)]
                ),
                // `__slice` copies the requested range and preserves runtime stride. Its
                // `dup_elements` metadata makes LLVM mirror Cranelift's CoreShared rule.
                // A scalar list (`[i64]`, `[f64]`, `[bool]`) keeps its element size and needs
                // no element references.
                "avocet.list_slice" => {
                    let dup_elements = attrs.iter().find_map(|(key, value)| match value {
                        MlirAttr::Bool(dup) if key == "dup_elements" => Some(*dup),
                        _ => None,
                    });
                    match (operands.as_slice(), result) {
                        (
                            [
                                (_, MlirType::AvocetList),
                                (_, MlirType::I64),
                                (_, MlirType::I64),
                            ],
                            Some((_, MlirType::AvocetList)),
                        ) => dup_elements.is_some(),
                        ([(_, list), (_, MlirType::I64), (_, MlirType::I64)], Some((_, out))) => {
                            is_scalar_list(list) && out == list && dup_elements == Some(false)
                        }
                        _ => false,
                    }
                }
                "avocet.call_builtin"
                    if matches!(builtin_name(attrs), Some("$print" | "$println")) =>
                {
                    matches!(
                        operands.as_slice(),
                        [(
                            _,
                            MlirType::AvocetStr
                                | MlirType::I64
                                | MlirType::I1
                                | MlirType::F32
                                | MlirType::F64
                        )]
                    )
                }
                // A typed load borrows a one-word element. MIR dups a heap element it keeps.
                "avocet.index_get" => {
                    let int = |key: &str| {
                        attrs.iter().find_map(|(name, value)| match value {
                            MlirAttr::Int(v) if name == key => Some(*v),
                            _ => None,
                        })
                    };
                    matches!(
                        operands.as_slice(),
                        [(_, MlirType::AvocetList), (_, MlirType::I64)]
                    ) && int("stride") == Some(8)
                        && int("elem_size") == Some(8)
                        && result.as_ref().is_some_and(|(_, ty)| {
                            // An inner list of `[[T]]` (Week 97).
                            is_scalar_list(ty)
                                || matches!(
                                    ty,
                                    MlirType::I64
                                        | MlirType::F64
                                        | MlirType::AvocetStr
                                        | MlirType::AvocetObj
                                        | MlirType::AvocetList
                                )
                        })
                }
                // Narrowing keeps the low bits; widening needs the source's signedness.
                "avocet.cast" => {
                    matches!(
                        (operands.as_slice(), result),
                        ([(_, from)], Some((_, to)))
                            if int_bits(from).zip(int_bits(to)).is_some_and(|(f, t)| {
                                t <= f || attrs.iter().any(|(key, _)| key == "signed")
                            })
                    ) || matches!(
                        // A `bool` as the integer 0 or 1, for a skipped contract operand.
                        (operands.as_slice(), result),
                        ([(_, MlirType::I1)], Some((_, MlirType::I64)))
                            if attrs.iter().any(|(key, value)| {
                                key == "signed" && *value == MlirAttr::Bool(false)
                            })
                    ) || matches!(
                        // A float field value (Week 96).
                        (operands.as_slice(), result),
                        (
                            [(_, MlirType::F32 | MlirType::F64)],
                            Some((_, MlirType::F32 | MlirType::F64))
                        )
                    ) || matches!(
                        // A pinned list as its `ffi.PinGuard` (Week 97): one pointer.
                        (operands.as_slice(), result),
                        (
                            [(
                                _,
                                MlirType::AvocetList
                                    | MlirType::TensorDyn(_)
                                    | MlirType::MemRefDyn(_)
                            )],
                            Some((_, MlirType::AvocetObj))
                        )
                    )
                }
                // C calls and the callback built-ins (Week 95); `lower` admits only the
                // arguments they lower.
                "avocet.c_call" => attrs.iter().any(|(key, _)| key == "sig"),
                // Python FFI dynamic bridge calls (`use py`, `py.*`, `py.Object`, `PyError`).
                "avocet.py_call" => {
                    let has_module = string_attr(attrs, "module").is_some();
                    let has_path = string_attr(attrs, "path").is_some();
                    let attr = attrs.iter().find_map(|(k, v)| match v {
                        MlirAttr::Bool(b) if k == "attr" => Some(*b),
                        _ => None,
                    });
                    let has_ret_kind = attrs
                        .iter()
                        .any(|(k, v)| k == "ret_kind" && matches!(v, MlirAttr::Int(_)));
                    let arg_kinds_ok = attrs
                        .iter()
                        .find_map(|(k, v)| match v {
                            MlirAttr::StrArray(items) if k == "arg_kinds" => Some(items),
                            _ => None,
                        })
                        .is_some_and(|items| {
                            items.len() == operands.len()
                                && items.iter().all(|s| s.parse::<i64>().is_ok())
                        });
                    let operands_ok = operands.iter().all(|(_, ty)| {
                        matches!(
                            ty,
                            MlirType::I1
                                | MlirType::I8
                                | MlirType::I16
                                | MlirType::I32
                                | MlirType::I64
                                | MlirType::F32
                                | MlirType::F64
                                | MlirType::AvocetObj
                                | MlirType::AvocetStr
                                | MlirType::AvocetList
                                | MlirType::TensorDyn(_)
                                | MlirType::MemRefDyn(_)
                        )
                    });
                    has_module
                        && has_path
                        && has_ret_kind
                        && arg_kinds_ok
                        && operands_ok
                        && attr.is_some_and(|is_attr| !is_attr || operands.is_empty())
                        && matches!(result, Some((_, MlirType::AvocetObj)))
                }
                "avocet.py_runtime" => {
                    let has_kind = attrs
                        .iter()
                        .any(|(k, v)| k == "kind" && matches!(v, MlirAttr::Int(_)));
                    let is_list_ptr = |ty: &MlirType| {
                        matches!(
                            ty,
                            MlirType::AvocetList | MlirType::TensorDyn(_) | MlirType::MemRefDyn(_)
                        )
                    };
                    match string_attr(attrs, "symbol") {
                        Some("avocet_py_available" | "avocet_py_free_threaded") => {
                            operands.is_empty() && matches!(result, Some((_, MlirType::I1)))
                        }
                        Some("avocet_py_version") => {
                            operands.is_empty() && matches!(result, Some((_, MlirType::AvocetStr)))
                        }
                        Some("avocet_py_err_type" | "avocet_py_err_message") => {
                            matches!(operands.as_slice(), [(_, MlirType::AvocetObj)])
                                && matches!(result, Some((_, MlirType::AvocetStr)))
                        }
                        Some("avocet_py_getattr") => {
                            matches!(
                                operands.as_slice(),
                                [(_, MlirType::AvocetObj), (_, MlirType::AvocetStr)]
                            ) && matches!(result, Some((_, MlirType::AvocetObj)))
                        }
                        Some("avocet_py_len" | "avocet_py_from_dlpack") => {
                            matches!(operands.as_slice(), [(_, MlirType::AvocetObj)])
                                && matches!(result, Some((_, MlirType::AvocetObj)))
                        }
                        Some("avocet_py_convert" | "avocet_py_dlpack_to_list") => {
                            has_kind
                                && matches!(operands.as_slice(), [(_, MlirType::AvocetObj)])
                                && matches!(result, Some((_, MlirType::AvocetObj)))
                        }
                        Some(
                            "avocet_py_as_buffer"
                            | "avocet_py_as_writable_buffer"
                            | "avocet_py_to_dlpack",
                        ) => {
                            has_kind
                                && matches!(operands.as_slice(), [(_, ty)] if is_list_ptr(ty))
                                && matches!(result, Some((_, MlirType::AvocetObj)))
                        }
                        _ => false,
                    }
                }
                // The C call pins its list arguments itself, as Cranelift's does.
                "avocet.ffi_pin" | "avocet.ffi_unpin" => true,
                "avocet.callback_new" => {
                    matches!(operands.as_slice(), [(_, MlirType::AvocetObj)])
                }
                "avocet.callback_poll" => operands.is_empty(),
                "avocet.c_strlen" | "avocet.str_from_c" => {
                    matches!(operands.as_slice(), [(_, MlirType::AvocetObj)])
                }
                "avocet.callback_release" => matches!(operands.as_slice(), [(_, MlirType::I64)]),
                "avocet.pin_enter" | "avocet.pin_exit" => {
                    matches!(operands.as_slice(), [(_, MlirType::AvocetObj)])
                }
                "avocet.len" => matches!(
                    operands.as_slice(),
                    [(_, MlirType::AvocetStr | MlirType::AvocetList)]
                ),
                "avocet.str_interp" => str_interp_supported(operands, attrs),
                "avocet.call_builtin"
                    if matches!(builtin_name(attrs), Some("Some" | "Ok" | "Err")) =>
                {
                    matches!(operands.as_slice(), [(_, ty)] if box_payload(ty) || *ty == MlirType::I128)
                }
                "avocet.try_is_ok" => {
                    // An `Id<T>?` is its handle, `none` 0 (Week 97).
                    matches!(
                        operands.as_slice(),
                        [(_, MlirType::AvocetObj | MlirType::I128)]
                    ) && attrs.iter().any(|(key, _)| key == "optional")
                }
                "avocet.unwrap_try" => {
                    matches!(operands.as_slice(), [(_, MlirType::AvocetObj)])
                        && string_attr(attrs, "box_layout").is_some()
                        && result
                            .as_ref()
                            .is_some_and(|(_, ty)| box_payload(ty) || *ty == MlirType::I128)
                }
                "avocet.variant_tag" | "avocet.variant_field" => {
                    matches!(operands.as_slice(), [(_, MlirType::AvocetObj)])
                        && result
                            .as_ref()
                            .is_some_and(|(_, ty)| box_payload(ty) || *ty == MlirType::I128)
                        && (op_name == "avocet.variant_tag"
                            || attrs.iter().any(|(key, _)| key == "offset"))
                }
                "avocet.drop_value" => string_attr(attrs, "layout").is_some(),
                "avocet.reuse_release" => string_attr(attrs, "fields").is_some(),
                "avocet.propagate_try" => {
                    let optional = crate::llvm_lower::bool_attr(attrs, "optional");
                    attrs.iter().any(|(key, _)| key == "optional")
                        && matches!(
                            operands.as_slice(),
                            [(_, MlirType::AvocetObj)]
                                | [(_, MlirType::I128)] if optional || matches!(operands.as_slice(), [(_, MlirType::AvocetObj)])
                        )
                        && result.as_ref().is_some_and(|(_, ty)| {
                            *ty == MlirType::AvocetObj || (optional && *ty == MlirType::I128)
                        })
                }
                "avocet.tuple" => {
                    operands.iter().all(|(_, ty)| {
                        box_payload(ty)
                            || matches!(
                                ty,
                                MlirType::I8 | MlirType::I16 | MlirType::I32 | MlirType::I128
                            )
                    }) && (0..operands.len()).all(|index| {
                        let key = format!("field_offset_{index}");
                        attrs.iter().any(|(k, _)| *k == key)
                    })
                }
                "avocet.closure_new" => {
                    string_attr(attrs, "target").is_some()
                        && operands.iter().all(|(_, ty)| {
                            box_payload(ty)
                                || int_bits(ty).is_some()
                                || is_scalar_list(ty)
                                || *ty == MlirType::I128
                        })
                }
                // An `Id<T>` argument or result is Cranelift's `i128` (Week 97).
                "avocet.invoke" => operands.iter().all(|(_, ty)| {
                    box_payload(ty)
                        || int_bits(ty).is_some()
                        || is_scalar_list(ty)
                        || *ty == MlirType::I128
                }),
                "avocet.enum_new" | "avocet.enum_variant" => {
                    attrs.iter().any(|(key, _)| key == "tag")
                        && (operands.is_empty() || attrs.iter().any(|(key, _)| key == "size"))
                        && operands.iter().all(|(_, ty)| {
                            box_payload(ty)
                                || matches!(ty, MlirType::MemRefDyn(_))
                                || *ty == MlirType::I128
                                || matches!(ty, MlirType::I8 | MlirType::I16 | MlirType::I32)
                        })
                }
                "avocet.zero" => result
                    .as_ref()
                    .is_some_and(|(_, ty)| box_payload(ty) || *ty == MlirType::I128),
                // A list of one-word elements: `[i64]`, and since Week 94 `[f64]`, `[str]`
                // and lists of boxes, each element stored as one word.
                "avocet.stack_list" => {
                    let words = result.as_ref().is_some_and(|(_, ty)| is_word_list(ty))
                        && operands.iter().all(|(_, ty)| *ty == MlirType::I64);
                    let boxed = result
                        .as_ref()
                        .is_some_and(|(_, ty)| *ty == MlirType::AvocetList)
                        && operands.iter().all(|(_, ty)| {
                            matches!(
                                ty,
                                MlirType::F64
                                    | MlirType::AvocetStr
                                    | MlirType::AvocetObj
                                    | MlirType::AvocetList
                                    | MlirType::TensorDyn(_)
                                    | MlirType::MemRefDyn(_)
                            )
                        });
                    let stride = attrs.iter().find_map(|(key, value)| match value {
                        MlirAttr::Int(v) if key == "stride" => Some(*v),
                        _ => None,
                    });
                    // A list of narrow scalars stored at their natural size (Week 95).
                    let scalar = matches!(result,
                        Some((_, list @ (MlirType::TensorDyn(elem) | MlirType::MemRefDyn(elem))))
                        if is_scalar_list(list)
                            && operands.iter().all(|(_, ty)| ty == elem.as_ref())
                            && stride
                                == Some(crate::llvm_lower::llvm_size_for_ty(elem) as i64));
                    // A `()` element is the word 0 as a value and has no bytes in the list.
                    let zero_sized =
                        words && crate::llvm_lower::find_int_attr(attrs, "elem_size") == Some(0);
                    ((words || boxed) && stride == Some(8)) || scalar || zero_sized
                }
                "avocet.cmp_eq" => matches!(
                    operands.as_slice(),
                    [(_, MlirType::AvocetStr), (_, MlirType::AvocetStr)]
                ),
                // `x == none` / `none == x` on a boxed or two-word `Id?` optional.
                "avocet.none_eq" => {
                    matches!(
                        (operands.as_slice(), result),
                        (
                            [(_, MlirType::AvocetObj | MlirType::I128)],
                            Some((_, MlirType::I1))
                        )
                    ) && attrs
                        .iter()
                        .any(|(key, value)| key == "negate" && matches!(value, MlirAttr::Bool(_)))
                }
                // DESIGN-FE-003: the Map primitive of a Map's generated equality function.
                // A non-primitive value calls its generated function, a callee like any other.
                "avocet.map_eq" => {
                    matches!(
                        (operands.as_slice(), result),
                        (
                            [(_, MlirType::AvocetObj), (_, MlirType::AvocetObj)],
                            Some((_, MlirType::I1))
                        )
                    ) && (string_attr(attrs, "value_kind").is_some_and(|kind| {
                        matches!(
                            kind,
                            "i8" | "i16" | "i32" | "i64" | "f32" | "f64" | "str" | "unit" | "id"
                        )
                    }) || string_attr(attrs, "value_fn").is_some())
                        && attrs.iter().any(|(key, value)| {
                            key == "negate" && matches!(value, MlirAttr::Bool(_))
                        })
                }
                "avocet.utf8_byte" | "avocet.utf8_char" => matches!(
                    operands.as_slice(),
                    [(_, MlirType::AvocetStr), (_, MlirType::I64)]
                ),
                // `[str].join(sep)` borrows both and returns a fresh string.
                "avocet.str_join" => {
                    matches!(
                        operands.as_slice(),
                        [(_, MlirType::AvocetList), (_, MlirType::AvocetStr)]
                    ) && matches!(result, Some((_, MlirType::AvocetStr)))
                }
                "avocet.str_method" => string_attr(attrs, "method")
                    .and_then(crate::llvm_lower::str_method_sig)
                    .is_some_and(|(_, params, ret)| {
                        let arg_ty = |ty: &str| {
                            if ty == "ptr" {
                                MlirType::AvocetStr
                            } else {
                                MlirType::I64
                            }
                        };
                        let ret = match ret {
                            "list" => MlirType::AvocetList,
                            "ptr" => MlirType::AvocetStr,
                            "bool" => MlirType::I1,
                            "double" => MlirType::F64,
                            _ => MlirType::I64,
                        };
                        result.as_ref().is_none_or(|(_, ty)| *ty == ret)
                            && operands.len() == params.len() + 1
                            && operands[0].1 == MlirType::AvocetStr
                            && operands[1..]
                                .iter()
                                .zip(params.iter())
                                .all(|((_, ty), param)| *ty == arg_ty(param))
                    }),
                "arith.select" => matches!(
                    (result, operands.as_slice()),
                    (Some((_, ty)), [(_, MlirType::I1), (_, yes), (_, no)])
                        if ty == yes && ty == no
                            && matches!(ty, MlirType::I64 | MlirType::F32 | MlirType::F64)
                ),
                "avocet.numeric_convert"
                    if crate::llvm_lower::numeric_cast_target(attrs).is_some() =>
                {
                    let scalar =
                        |ty: &MlirType| matches!(ty, MlirType::I64 | MlirType::F64 | MlirType::F32);
                    matches!(operands.as_slice(), [(_, from)] if scalar(from))
                        && result.as_ref().is_some_and(|(_, ty)| scalar(ty))
                }
                "avocet.alloc_list" => {
                    let word_list = result.as_ref().is_some_and(|(_, ty)| is_word_list(ty))
                        && operands.iter().all(|(_, ty)| *ty == MlirType::I64);
                    // A list of one-word values (`[str]`, `[f64]`, lists of boxes): the list
                    // takes the elements MIR moves into it, as Cranelift's list literal does.
                    let int = |key: &str| {
                        attrs.iter().find_map(|(name, value)| match value {
                            MlirAttr::Int(v) if name == key => Some(*v),
                            _ => None,
                        })
                    };
                    let boxed_list = result
                        .as_ref()
                        .is_some_and(|(_, ty)| *ty == MlirType::AvocetList)
                        && int("stride") == Some(8)
                        && int("elem_size") == Some(8)
                        && operands.iter().all(|(_, ty)| {
                            matches!(
                                ty,
                                MlirType::AvocetStr
                                    | MlirType::AvocetObj
                                    | MlirType::AvocetList
                                    | MlirType::F64
                                    // A list of lists (Week 97).
                                    | MlirType::TensorDyn(_)
                                    | MlirType::MemRefDyn(_)
                            )
                        });
                    // A list of narrow scalars stored at their natural size (Week 95).
                    let scalar_list = matches!(result,
                        Some((_, list @ (MlirType::TensorDyn(elem) | MlirType::MemRefDyn(elem))))
                        if is_scalar_list(list)
                            && operands.iter().all(|(_, ty)| ty == elem.as_ref())
                            && int("stride") == int("elem_size")
                            && int("elem_size")
                                == Some(crate::llvm_lower::llvm_size_for_ty(elem) as i64));
                    word_list || boxed_list || scalar_list
                }
                "avocet.map_len" => matches!(operands.as_slice(), [(_, MlirType::AvocetObj)]),
                // `std.arena` pools and handles (Week 97).
                "avocet.pool_new" => {
                    matches!(operands.as_slice(), [(_, MlirType::I64)])
                        && string_attr(attrs, "value_release").is_some()
                }
                "avocet.id_part" => matches!(operands.as_slice(), [(_, MlirType::I128)]),
                op if op.starts_with("avocet.pool.") => {
                    pool_method_supported(
                        &op["avocet.pool.".len()..],
                        operands,
                        result.as_ref().map(|(_, ty)| ty),
                    ) && string_attr(attrs, "value_release").is_some()
                }
                // A map literal with the slot kinds of its keys and values (Week 97).
                "avocet.map" => {
                    ["key_kind", "value_size", "value_align", "value_release"]
                        .iter()
                        .all(|key| attrs.iter().any(|(name, _)| name == key))
                        && crate::llvm_lower::type_attr(attrs, "value_ty").is_some()
                        && operands.iter().all(|(_, ty)| {
                            box_payload(ty)
                                || matches!(
                                    ty,
                                    MlirType::I8 | MlirType::I16 | MlirType::I32 | MlirType::I128
                                )
                        })
                }
                "avocet.rt_call" => string_attr(attrs, "symbol")
                    .and_then(avocet_rt::core_fn_index)
                    .is_some_and(|idx| {
                        let desc = &avocet_rt::CORE_FNS[idx];
                        let ptr_like = |ty: &MlirType| {
                            matches!(
                                ty,
                                MlirType::AvocetStr
                                    | MlirType::AvocetObj
                                    | MlirType::AvocetList
                                    | MlirType::AvocetPtr
                                    | MlirType::AvocetTaskHandle
                                    | MlirType::TensorDyn(_)
                                    | MlirType::MemRefDyn(_)
                            )
                        };
                        let arg_ok = |ty: &MlirType, abi: avocet_rt::CoreAbi| match abi {
                            avocet_rt::CoreAbi::I64 => {
                                ptr_like(ty)
                                    || matches!(
                                        ty,
                                        MlirType::I64
                                            | MlirType::I32
                                            | MlirType::I16
                                            | MlirType::I8
                                            | MlirType::I1
                                            | MlirType::F64
                                            | MlirType::F32
                                    )
                            }
                            avocet_rt::CoreAbi::I32 => {
                                matches!(
                                    ty,
                                    MlirType::I32
                                        | MlirType::I64
                                        | MlirType::I16
                                        | MlirType::I8
                                        | MlirType::I1
                                )
                            }
                            avocet_rt::CoreAbi::F64 => matches!(ty, MlirType::F64 | MlirType::F32),
                        };
                        let ret_ok = match (desc.ret, result) {
                            (None, _) => true,
                            (Some(_), None) => true,
                            (Some(avocet_rt::CoreAbi::I64), Some((_, ty))) => {
                                ptr_like(ty)
                                    || matches!(
                                        ty,
                                        MlirType::I64
                                            | MlirType::I32
                                            | MlirType::I16
                                            | MlirType::I8
                                            | MlirType::I1
                                            | MlirType::F64
                                            | MlirType::F32
                                    )
                            }
                            (Some(avocet_rt::CoreAbi::I32), Some((_, ty))) => {
                                matches!(ty, MlirType::I32 | MlirType::I64 | MlirType::I1)
                            }
                            (Some(avocet_rt::CoreAbi::F64), Some((_, ty))) => {
                                matches!(ty, MlirType::F64 | MlirType::F32)
                            }
                        };
                        let dup_ok = !attrs
                            .iter()
                            .any(|(k, v)| k == "dup_elements" && matches!(v, MlirAttr::Bool(true)))
                            || result.as_ref().is_some_and(|(_, ty)| ptr_like(ty));
                        operands.len() == desc.params.len()
                            && operands
                                .iter()
                                .zip(desc.params)
                                .all(|((_, ty), &abi)| arg_ok(ty, abi))
                            && ret_ok
                            && dup_ok
                    }),
                "avocet.map_get" | "avocet.map_lookup_borrowed" => {
                    matches!(
                        operands.as_slice(),
                        [
                            (_, MlirType::AvocetObj),
                            (_, MlirType::I64 | MlirType::I1 | MlirType::AvocetStr)
                        ]
                    ) && ["value_size", "value_align"]
                        .iter()
                        .all(|key| attrs.iter().any(|(name, _)| name == key))
                        && crate::llvm_lower::type_attr(attrs, "value_ty").is_some()
                        && result.as_ref().is_some_and(|(_, ty)| {
                            box_payload(ty)
                                || *ty == MlirType::I128
                                || matches!(
                                    ty,
                                    MlirType::I8 | MlirType::I16 | MlirType::I32 | MlirType::F32
                                )
                        })
                }
                "avocet.map_try_get" | "avocet.map_remove" => {
                    matches!(
                        operands.as_slice(),
                        [
                            (_, MlirType::AvocetObj),
                            (_, MlirType::I64 | MlirType::I1 | MlirType::AvocetStr)
                        ]
                    ) && ["value_size", "value_align"]
                        .iter()
                        .all(|key| attrs.iter().any(|(name, _)| name == key))
                        && crate::llvm_lower::type_attr(attrs, "value_ty").is_some_and(|ty| {
                            box_payload(ty)
                                || *ty == MlirType::I128
                                || matches!(
                                    ty,
                                    MlirType::I8 | MlirType::I16 | MlirType::I32 | MlirType::F32
                                )
                        })
                        && result
                            .as_ref()
                            .is_some_and(|(_, ty)| box_payload(ty) || *ty == MlirType::I128)
                }
                "avocet.map_contains" => {
                    matches!(
                        operands.as_slice(),
                        [
                            (_, MlirType::AvocetObj),
                            (_, MlirType::I64 | MlirType::I1 | MlirType::AvocetStr)
                        ]
                    ) && result.as_ref().is_some_and(|(_, ty)| *ty == MlirType::I1)
                }
                // `map.keys()`: an owned list of `bool`, `i64` or `str` keys at its stride.
                "avocet.map_iter_storage" => operands.is_empty(),
                "avocet.map_iter_begin" => matches!(
                    operands.as_slice(),
                    [(_, MlirType::AvocetObj), (_, MlirType::AvocetPtr)]
                ),
                "avocet.map_iter_next"
                | "avocet.map_iter_end"
                | "avocet.map_iter_key"
                | "avocet.map_iter_value" => {
                    matches!(operands.as_slice(), [(_, MlirType::AvocetPtr)])
                }
                "avocet.map_keys" => {
                    let stride = attrs.iter().find_map(|(key, value)| match value {
                        MlirAttr::Int(v) if key == "stride" => Some(*v),
                        _ => None,
                    });
                    matches!(operands.as_slice(), [(_, MlirType::AvocetObj)])
                        && match result.as_ref().map(|(_, ty)| ty) {
                            Some(MlirType::AvocetList) => stride == Some(8),
                            Some(MlirType::TensorDyn(elem) | MlirType::MemRefDyn(elem)) => {
                                matches!(
                                    (elem.as_ref(), stride),
                                    (MlirType::I1, Some(1)) | (MlirType::I64, Some(8))
                                )
                            }
                            _ => false,
                        }
                }
                "avocet.map_insert" => {
                    ["value_size", "value_align"]
                        .iter()
                        .all(|key| attrs.iter().any(|(name, _)| name == key))
                        && crate::llvm_lower::type_attr(attrs, "value_ty").is_some()
                        && matches!(
                            operands.as_slice(),
                            [(_, MlirType::AvocetObj), (_, key), (_, value)]
                                if box_payload(key)
                                    && (box_payload(value)
                                        || *value == MlirType::I128
                                        || matches!(
                                            value,
                                            MlirType::I8 | MlirType::I16 | MlirType::I32
                                        ))
                        )
                }
                // An element of a list of heap values: replaced and released, or written back
                // after `make_unique` (Week 97). Scalar lists store through memrefs.
                "avocet.index_set" => {
                    matches!(
                        operands.as_slice(),
                        [(_, MlirType::AvocetList), (_, MlirType::I64), (_, value)]
                            if crate::llvm_lower::mlir_ty_to_llvm_ir(value) == "ptr"
                    ) && attrs
                        .iter()
                        .any(|(key, value)| key == "stride" && matches!(value, MlirAttr::Int(8)))
                        && (string_attr(attrs, "release").is_some()
                            || attrs.iter().any(|(key, _)| key == "writeback"))
                }
                "avocet.list_move" => {
                    matches!(
                        operands.as_slice(),
                        [
                            (_, MlirType::AvocetList),
                            (_, MlirType::I64),
                            (_, MlirType::AvocetList),
                            (_, MlirType::I64)
                        ]
                    ) && attrs
                        .iter()
                        .any(|(key, value)| key == "elem_size" && *value == MlirAttr::Int(8))
                }
                // Without the layout attributes LLVM would read and write at offset 0.
                "avocet.field_get" => attrs.iter().any(|(key, _)| key == "offset"),
                // A scalar store, or a heap value whose field releases the value it displaces
                // through its release layout, or gets back what `make_unique` made of it
                // (Week 97).
                "avocet.field_set" => {
                    attrs.iter().any(|(key, _)| key == "offset")
                        && match operands.as_slice() {
                            [
                                (_, MlirType::AvocetObj),
                                (
                                    _,
                                    MlirType::I64
                                    | MlirType::I32
                                    | MlirType::I16
                                    | MlirType::I8
                                    | MlirType::F64
                                    | MlirType::F32
                                    | MlirType::I1
                                    | MlirType::I128,
                                ),
                            ] => true,
                            [(_, MlirType::AvocetObj), (_, value)] => {
                                (string_attr(attrs, "release").is_some()
                                    || attrs.iter().any(|(key, _)| key == "writeback"))
                                    && crate::llvm_lower::mlir_ty_to_llvm_ir(value) == "ptr"
                            }
                            _ => false,
                        }
                }
                "avocet.alloc_struct" | "avocet.stack_struct" => (0..operands.len()).all(|index| {
                    let key = format!("field_offset_{index}");
                    attrs.iter().any(|(k, _)| *k == key)
                }),
                // Any other one-word element goes through `avocet_list_push`, which writes
                // the low `stride` bytes of the word (Week 95).
                "avocet.list_push" => match operands.as_slice() {
                    [(_, list_ty), (_, MlirType::I64)]
                        if is_word_list(list_ty) && crate::llvm_lower::word_stride(attrs) =>
                    {
                        true
                    }
                    // An `Id<T>` element: its 16 bytes (Week 97).
                    [(_, list_ty), (_, MlirType::I128)] => {
                        is_scalar_list(list_ty)
                            && attrs.iter().any(|(key, attr)| {
                                key == "stride" && matches!(attr, MlirAttr::Int(16))
                            })
                    }
                    [(_, list_ty), (_, value)] => {
                        let stride = attrs.iter().find_map(|(key, attr)| match attr {
                            MlirAttr::Int(v) if key == "stride" => Some(*v),
                            _ => None,
                        });
                        (is_scalar_list(list_ty) || *list_ty == MlirType::AvocetList)
                            && stride.is_some_and(|stride| (1..=8).contains(&stride))
                            && (int_bits(value).is_some()
                                || *value == MlirType::I1
                                // An inner list of `[[T]]` (Week 97).
                                || is_scalar_list(value)
                                || matches!(
                                    value,
                                    MlirType::F64
                                        | MlirType::F32
                                        | MlirType::AvocetStr
                                        | MlirType::AvocetObj
                                        | MlirType::AvocetList
                                ))
                    }
                    _ => false,
                },
                "avocet.list_insert" => match operands.as_slice() {
                    [(_, list_ty), (_, MlirType::I64), (_, value)] => {
                        let stride = attrs.iter().find_map(|(key, attr)| match attr {
                            MlirAttr::Int(v) if key == "stride" => Some(*v),
                            _ => None,
                        });
                        (is_scalar_list(list_ty) || *list_ty == MlirType::AvocetList)
                            && stride.is_some_and(|stride| stride > 0)
                            && (int_bits(value).is_some()
                                || matches!(
                                    value,
                                    MlirType::I128
                                        | MlirType::F64
                                        | MlirType::F32
                                        | MlirType::AvocetStr
                                        | MlirType::AvocetObj
                                        | MlirType::AvocetList
                                ))
                    }
                    _ => false,
                },
                "avocet.list_remove" | "avocet.list_pop" => {
                    let valid_args = if op_name == "avocet.list_pop" {
                        matches!(operands.as_slice(), [(_, list_ty)] if is_scalar_list(list_ty) || *list_ty == MlirType::AvocetList)
                    } else {
                        matches!(operands.as_slice(), [(_, list_ty), (_, MlirType::I64)] if is_scalar_list(list_ty) || *list_ty == MlirType::AvocetList)
                    };
                    valid_args
                        && result.as_ref().is_some_and(|(_, result_ty)| {
                            matches!(result_ty, MlirType::AvocetObj | MlirType::I128)
                        })
                        && attrs.iter().any(|(key, attr)| {
                            key == "stride" && matches!(attr, MlirAttr::Int(v) if *v > 0)
                        })
                        && attrs
                            .iter()
                            .any(|(key, attr)| key == "elem_ty" && matches!(attr, MlirAttr::Str(_)))
                        && attrs
                            .iter()
                            .find_map(|(key, attr)| match (key.as_str(), attr) {
                                ("elem_ty", MlirAttr::Str(ty)) => Some(ty.as_str()),
                                _ => None,
                            })
                            .is_some_and(|elem_ty| {
                                result.as_ref().is_some_and(|(_, result_ty)| {
                                    *result_ty != MlirType::I128 || elem_ty == "i128"
                                })
                            })
                }
                "avocet.list_clear" => {
                    matches!(operands.as_slice(), [(_, list_ty)] if is_scalar_list(list_ty) || *list_ty == MlirType::AvocetList)
                        && attrs.iter().any(|(key, attr)| {
                            key == "stride" && matches!(attr, MlirAttr::Int(v) if *v > 0)
                        })
                        && attrs.iter().any(|(key, attr)| {
                            key == "elem_rc" && matches!(attr, MlirAttr::Bool(_))
                        })
                        && attrs
                            .iter()
                            .any(|(key, attr)| key == "elem_ty" && matches!(attr, MlirAttr::Str(_)))
                }
                "avocet.make_unique" => match string_attr(attrs, "kind") {
                    // `avocet_cow_list` dups the elements of a one-word list of heap values,
                    // as Cranelift's `list_copy` and `list_dup_elems` do (Week 95).
                    Some("list") => match operands.as_slice() {
                        [(_, ty)] if is_scalar_list(ty) => true,
                        [(_, MlirType::AvocetList)] => attrs.iter().any(|(key, value)| {
                            key == "stride" && matches!(value, MlirAttr::Int(8))
                        }),
                        _ => false,
                    },
                    // `avocet_cow_record` copies `cow_words` 8-byte words and dups the words
                    // of `cow_mask`: a record or tuple whose layout aligns to words (Week 97).
                    // `avocet_cow_layout` dups the fields at `rc_offsets` in any other layout.
                    // `avocet_map_cow_owned_v1` copies a shared map via the v1 status ABI.
                    Some("map" | "pool") => {
                        matches!(operands.as_slice(), [(_, MlirType::AvocetObj)])
                    }
                    Some("record" | "tuple") => {
                        matches!(operands.as_slice(), [(_, MlirType::AvocetObj)])
                            && attrs.iter().any(|(key, _)| {
                                matches!(key.as_str(), "cow_words" | "cow_bytes" | "rc_offsets")
                            })
                    }
                    _ => false,
                },
                _ => return Err(builtin_name(attrs).unwrap_or(op_name).to_string()),
            },
            _ => false,
        };
        if !supported {
            if let MlirOp::AvocetGeneric {
                op_name,
                operands,
                attrs,
                ..
            } = op
            {
                let name = builtin_name(attrs).unwrap_or(op_name);
                let tys: Vec<String> = operands.iter().map(|(_, ty)| format!("{ty}")).collect();
                return Err(format!("{name}({})", tys.join(", ")));
            }
            let debug = format!("{op:?}");
            return Err(debug.split_whitespace().next().unwrap_or("unknown").into());
        }
    }
    Ok(())
}

/// Test-only hook (`AVOCET_TEST_CRANELIFT_FNS`) to keep named functions on Cranelift in
/// mixed-backend ABI tests (`--allow-cranelift-fallback`) without relying on incidental LLVM
/// limitations. Accepts a comma-separated list of exact names or `*` wildcards (prefix/suffix/
/// substring), matched against both `name` and `module.name`.
fn forced_cranelift_reason(module: Option<&str>, name: &str) -> Option<String> {
    let raw = std::env::var("AVOCET_TEST_CRANELIFT_FNS").ok()?;
    let qualified = module.map(|m| format!("{m}.{name}"));
    let matches_pat = |candidate: &str, pat: &str| {
        if let Some(inner) = pat.strip_prefix('*').and_then(|p| p.strip_suffix('*')) {
            candidate.contains(inner)
        } else if let Some(prefix) = pat.strip_suffix('*') {
            candidate.starts_with(prefix)
        } else if let Some(suffix) = pat.strip_prefix('*') {
            candidate.ends_with(suffix)
        } else {
            candidate == pat
        }
    };
    raw.split(',')
        .map(str::trim)
        .filter(|pat| !pat.is_empty())
        .any(|pat| {
            matches_pat(name, pat) || qualified.as_deref().is_some_and(|q| matches_pat(q, pat))
        })
        .then(|| "forced to Cranelift by AVOCET_TEST_CRANELIFT_FNS".to_string())
}

/// Whether every part of a `str_interp` is a part Cranelift's native path formats: a string,
/// a signed or narrow integer, a float or a bool, with no format specifier.
fn str_interp_supported(operands: &[(MlirValue, MlirType)], attrs: &[(String, MlirAttr)]) -> bool {
    let part_tys = attrs.iter().find_map(|(key, value)| match value {
        MlirAttr::StrArray(tys) if key == "part_tys" => Some(tys),
        _ => None,
    });
    let has_spec = attrs.iter().any(|(key, _)| key == "has_format_spec");
    let Some(part_tys) = part_tys.filter(|tys| tys.len() == operands.len() && !has_spec) else {
        return false;
    };
    operands.iter().zip(part_tys).all(|((_, ty), avo)| {
        let known = matches!(
            avo.as_str(),
            "const"
                | "str"
                | "bool"
                | "f32"
                | "f64"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "u8"
                | "u16"
                | "u32"
        );
        known
            && matches!(
                ty,
                MlirType::AvocetStr | MlirType::I64 | MlirType::I1 | MlirType::F32 | MlirType::F64
            )
    })
}

/// Whether LLVM lowers `pool.method(...)` with these operands and result: the pool, then an
/// `Id` and a value as the method takes them (Week 97).
fn pool_method_supported(
    method: &str,
    operands: &[(MlirValue, MlirType)],
    result: Option<&MlirType>,
) -> bool {
    let value = |ty: &MlirType| {
        box_payload(ty)
            || matches!(
                ty,
                MlirType::I8 | MlirType::I16 | MlirType::I32 | MlirType::I128
            )
    };
    let flag = matches!(result, Some(MlirType::I1 | MlirType::I64));
    match (method, operands) {
        ("insert", [(_, MlirType::AvocetObj), (_, ty)]) => {
            value(ty) && result == Some(&MlirType::I128)
        }
        ("get" | "remove", [(_, MlirType::AvocetObj), (_, MlirType::I128)]) => {
            // The `Id<T>?` a pool of handles returns is itself an `i128`.
            matches!(result, Some(MlirType::AvocetObj | MlirType::I128))
        }
        ("set", [(_, MlirType::AvocetObj), (_, MlirType::I128), (_, ty)]) => value(ty) && flag,
        ("contains", [(_, MlirType::AvocetObj), (_, MlirType::I128)]) => flag,
        ("len" | "is_empty" | "clear", [(_, MlirType::AvocetObj)]) => flag,
        _ => false,
    }
}

/// A value a `[tag, payload]` box slot holds in a native Release build.
fn box_payload(ty: &MlirType) -> bool {
    matches!(
        ty,
        MlirType::I64
            | MlirType::I1
            | MlirType::F64
            | MlirType::F32
            | MlirType::AvocetStr
            | MlirType::AvocetObj
            | MlirType::AvocetList
            | MlirType::AvocetPtr
            | MlirType::TensorDyn(_)
            | MlirType::MemRefDyn(_)
    ) || is_word_list(ty)
}

/// The width of an integer type, for the narrowing `avocet.cast`.
fn int_bits(ty: &MlirType) -> Option<u32> {
    match ty {
        MlirType::I8 => Some(8),
        MlirType::I16 => Some(16),
        MlirType::I32 => Some(32),
        MlirType::I64 => Some(64),
        _ => None,
    }
}

/// A list of scalars stored at their natural size (`[i32]`, `[u8]`, `[f64]`, `[bool]`):
/// the runtime reads and writes its elements by bytes and releases it like `[i64]`.
fn is_scalar_list(ty: &MlirType) -> bool {
    // `[Id<T>]` stores 16-byte handles (Week 97).
    matches!(ty, MlirType::MemRefDyn(elem) | MlirType::TensorDyn(elem)
        if matches!(**elem, MlirType::I1 | MlirType::I8 | MlirType::I16 | MlirType::I32
            | MlirType::I64 | MlirType::F32 | MlirType::F64 | MlirType::I128))
}

fn is_word_list(ty: &MlirType) -> bool {
    matches!(ty, MlirType::MemRefDyn(elem) | MlirType::TensorDyn(elem) if **elem == MlirType::I64)
}

/// Emits host LLVM IR from a module produced by [`prepare_native_release`]. Each function with a
/// body is also exported under its Cranelift symbol with the Cranelift value ABI, and each
/// Cranelift function it calls gets an internal shim with the LLVM signature.
pub fn native_release_ir(release: &NativeRelease) -> Result<String, String> {
    let module = &release.module;
    let mut ir = emit_llvm_module(module, host_llvm_triple(), None, true).0;
    let mut called = Vec::new();
    for func in module.functions.iter().filter(|f| !f.blocks.is_empty()) {
        for block in &func.blocks {
            collect_callees(&block.ops, &mut called);
        }
    }
    for func in &module.functions {
        let Some(abi) = release.abi.get(&func.name) else {
            continue;
        };
        if !func.blocks.is_empty() {
            emit_export_adapter(&mut ir, func, abi);
        } else if called.contains(&func.name) {
            emit_import_shim(&mut ir, func, abi);
        }
    }
    let mut closures = Vec::new();
    for func in module.functions.iter().filter(|f| !f.blocks.is_empty()) {
        for block in &func.blocks {
            collect_closures(&block.ops, &mut closures);
        }
    }
    let mut adapted = HashSet::new();
    for (target, env) in closures {
        if !adapted.insert(target.clone()) {
            continue;
        }
        let (Some(func), Some(abi)) = (
            module.functions.iter().find(|f| f.name == target),
            release.abi.get(&target),
        ) else {
            return Err(format!("closure target '{target}' has no signature"));
        };
        let owned = release.owned.get(&target).map_or(&[][..], Vec::as_slice);
        emit_closure_adapter(&mut ir, func, abi, owned, &env);
    }
    for decl in [
        "declare void @avocet_dup(ptr)",
        "declare ptr @avocet_closure_env_v1(ptr)",
    ] {
        let name = decl.split('@').nth(1).and_then(|s| s.split('(').next());
        if name.is_some_and(|name| {
            ir.contains(&format!("@{name}("))
                && !ir.contains(&format!("declare void @{name}("))
                && !ir.contains(&format!("declare ptr @{name}("))
        }) {
            let _ = writeln!(ir, "{decl}");
        }
    }
    verify_llvm_ir(&ir)?;
    Ok(ir)
}

/// The LLVM type Cranelift uses for a value of type `ty`.
fn clif_ty(ty: &Ty) -> &'static str {
    match ty {
        Ty::F32 => "float",
        Ty::F64 => "double",
        // An arena handle is Cranelift's `i128` (Week 97).
        Ty::Named { name, .. } if name == "std.arena.Id" => clif_i128_ty(),
        Ty::Optional(inner) if inner.named_type_name() == Some("std.arena.Id") => clif_i128_ty(),
        _ => "i64",
    }
}

/// Whether a Cranelift `i128` crosses as the `{ i64, i64 }` LLVM bodies take it.
fn i128_word_pair() -> bool {
    clif_i128_ty() == "{ i64, i64 }"
}

/// The LLVM type of an MLIR parameter or return value as the LLVM emitter declares it.
fn native_ty(ty: &MlirType) -> String {
    crate::llvm_lower::llvm_abi_ty(ty).into_owned()
}

/// Converts `value`, a Cranelift word of Avocet type `ty`, to the LLVM type `native`.
fn word_to_native(ir: &mut String, tmp: &str, value: &str, native: &str) -> String {
    match native {
        "i64" | "float" | "double" => value.to_string(),
        // An `Id`: LLVM bodies take an `i128` as two words (`llvm_abi_ty`).
        "{ i64, i64 }" if i128_word_pair() => value.to_string(),
        "{ i64, i64 }" => {
            crate::llvm_lower::emit_abi_pack_i128(ir, tmp, value);
            tmp.to_string()
        }
        "ptr" => {
            let _ = writeln!(ir, "  {tmp} = inttoptr i64 {value} to ptr");
            tmp.to_string()
        }
        "i1" => {
            let _ = writeln!(ir, "  {tmp} = icmp ne i64 {value}, 0");
            tmp.to_string()
        }
        narrow => {
            let _ = writeln!(ir, "  {tmp} = trunc i64 {value} to {narrow}");
            tmp.to_string()
        }
    }
}

/// Converts `value` of LLVM type `native` and Avocet type `ty` to a Cranelift word.
fn native_to_word(ir: &mut String, tmp: &str, value: &str, native: &str, ty: &Ty) -> String {
    match native {
        "i64" | "float" | "double" => value.to_string(),
        "{ i64, i64 }" if i128_word_pair() => value.to_string(),
        "{ i64, i64 }" => {
            crate::llvm_lower::emit_abi_unpack_i128(ir, tmp, value);
            tmp.to_string()
        }
        "ptr" => {
            let _ = writeln!(ir, "  {tmp} = ptrtoint ptr {value} to i64");
            tmp.to_string()
        }
        narrow => {
            let ext = if matches!(ty, Ty::I8 | Ty::I16 | Ty::I32) {
                "sext"
            } else {
                "zext"
            };
            let _ = writeln!(ir, "  {tmp} = {ext} {narrow} {value} to i64");
            tmp.to_string()
        }
    }
}

/// Whether a `mut` argument of LLVM type `native` shares its memory with a Cranelift slot.
/// A `mut` heap value (`ptr`) is passed to an LLVM body as the object pointer itself, while
/// Cranelift passes the address of the slot holding it.
fn same_slot(native: &str) -> bool {
    matches!(native, "i64" | "float" | "double")
}

/// `define <clif ret> @<symbol>(<clif params>)` calling the LLVM body of `func`.
fn emit_export_adapter(ir: &mut String, func: &crate::MlirFunc, abi: &CraneliftAbi) {
    let params: Vec<String> = abi
        .params
        .iter()
        .enumerate()
        .map(|(i, (ty, is_mut))| format!("{} %w{i}", if *is_mut { "ptr" } else { clif_ty(ty) }))
        .collect();
    let _ = writeln!(
        ir,
        "\ndefine {} @{}({}) {{\nentry:",
        clif_ty(&abi.ret),
        abi.symbol,
        params.join(", ")
    );
    let mut args = Vec::new();
    let mut copy_back = Vec::new();
    for (i, ((ty, is_mut), param)) in abi.params.iter().zip(&func.params).enumerate() {
        let native = native_ty(&param.ty);
        if *is_mut {
            if same_slot(&native) || param.ty == MlirType::AvocetPtr {
                // The LLVM body takes the address of the caller's slot, as Cranelift does.
                args.push(format!("ptr %w{i}"));
            } else if native == "ptr" {
                let _ = writeln!(ir, "  %in{i} = load ptr, ptr %w{i}");
                args.push(format!("ptr %in{i}"));
            } else {
                let _ = writeln!(ir, "  %slot{i} = alloca {native}");
                let _ = writeln!(ir, "  %in{i} = load i64, ptr %w{i}");
                let v = word_to_native(ir, &format!("%inv{i}"), &format!("%in{i}"), &native);
                let _ = writeln!(ir, "  store {native} {v}, ptr %slot{i}");
                args.push(format!("ptr %slot{i}"));
                copy_back.push((i, native, ty));
            }
        } else {
            let v = word_to_native(ir, &format!("%a{i}"), &format!("%w{i}"), &native);
            args.push(format!("{native} {v}"));
        }
    }
    let symbol = native_user_symbol(&func.name);
    let result = match &func.return_ty {
        Some(ret) => {
            let native = native_ty(ret);
            let _ = writeln!(ir, "  %r = call {native} {symbol}({})", args.join(", "));
            Some(native)
        }
        None => {
            let _ = writeln!(ir, "  call void {symbol}({})", args.join(", "));
            None
        }
    };
    for (i, native, ty) in copy_back {
        let _ = writeln!(ir, "  %out{i} = load {native}, ptr %slot{i}");
        let w = native_to_word(ir, &format!("%outw{i}"), &format!("%out{i}"), &native, ty);
        let _ = writeln!(ir, "  store i64 {w}, ptr %w{i}");
    }
    match result {
        Some(native) => {
            let w = native_to_word(ir, "%rw", "%r", &native, &abi.ret);
            let _ = writeln!(ir, "  ret {} {w}\n}}", clif_ty(&abi.ret));
        }
        None => {
            let _ = writeln!(ir, "  ret {} {}\n}}", clif_ty(&abi.ret), zero(&abi.ret));
        }
    }
}

/// An internal function with the LLVM signature of `func` calling its Cranelift symbol.
/// The closure targets of `ops` with the `(offset, size)` of each capture in the environment.
fn collect_closures(ops: &[MlirOp], out: &mut Vec<(String, Vec<(i64, i64)>)>) {
    for op in ops {
        match op {
            MlirOp::AvocetGeneric {
                op_name,
                attrs,
                operands,
                ..
            } if op_name == "avocet.closure_new" => {
                if let Some(target) = string_attr(attrs, "target") {
                    let env = (0..operands.len())
                        .map(|index| {
                            let int = |name: &str| {
                                crate::llvm_lower::generic_int_attr(
                                    attrs,
                                    &format!("{name}_{index}"),
                                )
                            };
                            (int("field_offset"), int("value_size"))
                        })
                        .collect();
                    out.push((target.to_string(), env));
                }
            }
            MlirOp::ScfIf {
                then_ops, else_ops, ..
            } => {
                collect_closures(then_ops, out);
                collect_closures(else_ops, out);
            }
            MlirOp::ScfFor { body_ops, .. } | MlirOp::AffineFor { body_ops, .. } => {
                collect_closures(body_ops, out);
            }
            _ => {}
        }
    }
}

/// The entry of a closure of `func` (Week 95), as Cranelift's `jit_values::compile_adapter`
/// builds it: it takes the closure and the call's arguments as words, adds the reference an
/// `owned` parameter consumes, loads the captures from the environment and calls `func`.
fn emit_closure_adapter(
    ir: &mut String,
    func: &crate::MlirFunc,
    abi: &CraneliftAbi,
    owned: &[bool],
    env: &[(i64, i64)],
) {
    let arity = abi.params.len().saturating_sub(env.len());
    let params: Vec<String> = std::iter::once("i64 %c".to_string())
        .chain(
            abi.params[..arity]
                .iter()
                .enumerate()
                .map(|(i, (ty, is_mut))| {
                    // The address of a `mut` argument is a word.
                    let word = if *is_mut { "i64" } else { clif_ty(ty) };
                    format!("{word} %w{i}")
                }),
        )
        .collect();
    let _ = writeln!(
        ir,
        "\ndefine internal {} {}({}) {{\nentry:\n  %cp = inttoptr i64 %c to ptr",
        clif_ty(&abi.ret),
        crate::llvm_lower::closure_adapter_symbol(&func.name),
        params.join(", ")
    );
    if !env.is_empty() {
        ir.push_str("  %env = call ptr @avocet_closure_env_v1(ptr %cp)\n");
    }
    let mut args = Vec::new();
    for (i, param) in func.params.iter().enumerate() {
        let native = native_ty(&param.ty);
        let value = if i < arity {
            let v = word_to_native(ir, &format!("%a{i}"), &format!("%w{i}"), &native);
            if owned.get(i).copied().unwrap_or(false) && native == "ptr" {
                let _ = writeln!(ir, "  call void @avocet_dup(ptr {v})");
            }
            v
        } else {
            // The environment stores each capture in its memory layout, a unit in no bytes.
            let index = i - arity;
            let (offset, size) = env[index];
            if size == 0 {
                "0".to_string()
            } else {
                let _ = writeln!(
                    ir,
                    "  %cs{index} = getelementptr i8, ptr %env, i64 {offset}\n  %cv{index} = load {native}, ptr %cs{index}, align {}",
                    size.min(8)
                );
                format!("%cv{index}")
            }
        };
        args.push(format!("{native} {value}"));
    }
    let callee = native_user_symbol(&func.name);
    match func.return_ty.as_ref().map(native_ty) {
        Some(native) => {
            let _ = writeln!(ir, "  %r = call {native} {callee}({})", args.join(", "));
            let w = native_to_word(ir, "%rw", "%r", &native, &abi.ret);
            let _ = writeln!(ir, "  ret {} {w}\n}}", clif_ty(&abi.ret));
        }
        None => {
            let _ = writeln!(ir, "  call void {callee}({})", args.join(", "));
            let _ = writeln!(ir, "  ret {} {}\n}}", clif_ty(&abi.ret), zero(&abi.ret));
        }
    }
}

fn emit_import_shim(ir: &mut String, func: &crate::MlirFunc, abi: &CraneliftAbi) {
    let clif_params: Vec<&str> = abi
        .params
        .iter()
        .map(|(ty, is_mut)| if *is_mut { "ptr" } else { clif_ty(ty) })
        .collect();
    let _ = writeln!(
        ir,
        "\ndeclare {} @{}({})",
        clif_ty(&abi.ret),
        abi.symbol,
        clif_params.join(", ")
    );
    let natives: Vec<String> = func
        .params
        .iter()
        .zip(&abi.params)
        .map(|(p, (_, is_mut))| {
            if *is_mut {
                "ptr".to_string()
            } else {
                native_ty(&p.ty)
            }
        })
        .collect();
    let ret_native = func.return_ty.as_ref().map(native_ty);
    let params: Vec<String> = natives
        .iter()
        .enumerate()
        .map(|(i, t)| format!("{t} %n{i}"))
        .collect();
    let _ = writeln!(
        ir,
        "define internal {} {}({}) {{\nentry:",
        ret_native.as_deref().unwrap_or("void"),
        native_user_symbol(&func.name),
        params.join(", ")
    );
    let mut args = Vec::new();
    let mut copy_back = Vec::new();
    for (i, ((ty, is_mut), param)) in abi.params.iter().zip(&func.params).enumerate() {
        let native = if param.ty == MlirType::AvocetPtr {
            // An LLVM caller passes the address of its slot; only a `bool` slot, which LLVM
            // writes as one byte, is copied through a word.
            native_ty(&crate::ty_to_mlir(ty))
        } else {
            native_ty(&param.ty)
        };
        if *is_mut {
            if same_slot(&native) || (param.ty == MlirType::AvocetPtr && native != "i1") {
                args.push(format!("ptr %n{i}"));
            } else {
                let _ = writeln!(ir, "  %slot{i} = alloca i64");
                let _ = writeln!(ir, "  %in{i} = load {native}, ptr %n{i}");
                let w = native_to_word(ir, &format!("%inw{i}"), &format!("%in{i}"), &native, ty);
                let _ = writeln!(ir, "  store i64 {w}, ptr %slot{i}");
                args.push(format!("ptr %slot{i}"));
                copy_back.push((i, native));
            }
        } else {
            let w = native_to_word(ir, &format!("%a{i}"), &format!("%n{i}"), &natives[i], ty);
            args.push(format!("{} {w}", clif_ty(ty)));
        }
    }
    let _ = writeln!(
        ir,
        "  %r = call {} @{}({})",
        clif_ty(&abi.ret),
        abi.symbol,
        args.join(", ")
    );
    for (i, native) in copy_back {
        let _ = writeln!(ir, "  %out{i} = load i64, ptr %slot{i}");
        let v = word_to_native(ir, &format!("%outv{i}"), &format!("%out{i}"), &native);
        let _ = writeln!(ir, "  store {native} {v}, ptr %n{i}");
    }
    match ret_native {
        Some(native) => {
            let v = word_to_native(ir, "%rv", "%r", &native);
            let _ = writeln!(ir, "  ret {native} {v}\n}}");
        }
        None => ir.push_str("  ret void\n}\n"),
    }
}

fn zero(ty: &Ty) -> &'static str {
    match ty {
        Ty::F32 | Ty::F64 => "0.0",
        _ => "0",
    }
}
