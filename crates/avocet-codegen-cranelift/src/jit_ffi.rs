//! RFC-0004 C FFI code generation (Week 42): wrapper-free calls into `use c "header.h"`
//! functions from both the Cranelift JIT (`avocet test`) and AOT (`avocet build` / `run`).
//!
//! - Every C prototype the program calls (recorded by the HIR on its `use c` import) is
//!   declared with the platform C ABI (`Linkage::Import`, integer narrowing / extension per
//!   the C parameter types). Avocet values (all integers widened to `i64`) are narrowed at the
//!   call boundary and C results are sign/zero-extended back.
//! - `ffi.Ptr<T>?` uses the null-pointer niche: the raw pointer itself, `0` = `none`, so
//!   `ffi.addr_of(db)` hands C the address of an 8-byte local it can write directly.
//! - `s.as_c_str()` is zero-cost: heap strings carry a trailing NUL, so the C string is the
//!   payload byte pointer, and literals point straight into NUL-terminated static data. The
//!   string behind an `.as_c_str()` argument is scope-pinned (`avocet_pin_enter/exit`) for the
//!   duration of the foreign call (RFC-0004 rule 1).
//! - The JIT loads each import's native library with `libloading` and resolves symbols from
//!   it; AOT builds pass the same libraries to the system linker.

use std::collections::HashMap;
use std::path::PathBuf;

use avocet_ffi::{
    CFnPtr, CFnSig, CType, FFI_BUILTIN_MODULE, FFI_CALLBACK, FFI_PIN_GUARD, FFI_PTR, FFI_VIEW,
};

use super::jit_c_abi::{
    ArgPlan, CPart, CRecord, CallPlan, RetPlan, StructPass, buffer_size, clif_ext, clif_scalar,
    plan_call, target_of,
};
use avocet_hir::{HirPattern, Ty};
use avocet_mir::{MirCallArg, MirCallee, MirExpr, MirExprKind, MirProgram};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    AbiParam, ArgumentExtension, FuncRef, Function, InstBuilder, MemFlags, StackSlotData,
    StackSlotKind, Type, Value, types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::JITBuilder;
use cranelift_module::{FuncId, Linkage, Module};

use super::{FnTranslator, ProgramMeta};

/// Native libraries and search paths for `use c` imports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FfiLinkOptions {
    /// Libraries to link instead of the per-import defaults (`sqlite3.h` → `sqlite3`).
    /// `None` keeps the defaults; `Some(vec![])` links no extra libraries.
    pub libs: Option<Vec<String>>,
    /// Extra library search directories (`-L`), also searched by the JIT loader.
    pub lib_dirs: Vec<PathBuf>,
    /// Libraries linked before the per-import defaults: the `[native] libs` of the packages
    /// being built (NAT-2). Ignored when `libs` is set.
    pub extra_libs: Vec<String>,
    /// More directories the JIT loads native libraries from: those of the `[native]
    /// runtime-files` (NAT-3).
    pub runtime_dirs: Vec<PathBuf>,
    /// Files a build copies beside its output. On Linux and macOS the executable then also
    /// searches its own directory for libraries.
    pub runtime_files: Vec<PathBuf>,
}

impl FfiLinkOptions {
    /// Libraries to link for `mir`: the explicit override list, or the deduplicated defaults
    /// of every `use c` import that the program actually calls into.
    pub fn libraries_for(&self, mir: &MirProgram) -> Vec<String> {
        if let Some(libs) = &self.libs {
            return libs.clone();
        }
        let mut out: Vec<String> = self.extra_libs.clone();
        for import in &mir.imports {
            if let Some(f) = &import.foreign
                && !f.functions.is_empty()
                && let Some(lib) = &f.link
                && !out.contains(lib)
            {
                out.push(lib.clone());
            }
        }
        out
    }
}

/// A C function the program calls: its import, prototype, and how its arguments and result
/// cross the C ABI.
#[derive(Clone, Debug)]
pub(crate) struct ForeignFn {
    pub(crate) id: FuncId,
    pub(crate) sig: CFnSig,
    pub(crate) plan: CallPlan,
    /// The trampolines of its callback parameters (FFI-7, FFI-8).
    pub(crate) callbacks: Vec<CallbackFns>,
}

/// The C functions that call into Avocet through one callback parameter.
#[derive(Clone, Debug)]
pub(crate) struct CallbackFns {
    /// The function pointer parameter.
    pub(crate) param: usize,
    /// The `void *` parameter that passes the user data.
    pub(crate) context: usize,
    /// Trampoline for a function value: the user data is the closure.
    pub(crate) sync: FuncId,
    /// Trampoline for an `ffi.Callback<F>`: the user data is its handle.
    pub(crate) retained: FuncId,
}

/// `(module, fn_name) -> ForeignFn` for every foreign function the program calls.
pub(crate) type ForeignFnTable = HashMap<(String, String), ForeignFn>;

/// A C function and its callback trampolines (`(sync, retained)`, as in
/// [`ForeignFn::callbacks`]) imported into one function body.
pub(crate) type ForeignRef = (FuncRef, ForeignFn, Vec<(FuncRef, FuncRef)>);

/// Imports every called C function and its trampolines into `func`.
pub(crate) fn foreign_refs<M: Module>(
    module: &mut M,
    func: &mut Function,
    table: &ForeignFnTable,
) -> HashMap<(String, String), ForeignRef> {
    table
        .iter()
        .map(|(k, foreign)| {
            let callbacks = foreign
                .callbacks
                .iter()
                .map(|c| {
                    (
                        module.declare_func_in_func(c.sync, func),
                        module.declare_func_in_func(c.retained, func),
                    )
                })
                .collect();
            (
                k.clone(),
                (
                    module.declare_func_in_func(foreign.id, func),
                    foreign.clone(),
                    callbacks,
                ),
            )
        })
        .collect()
}

/// Returns `true` when `mir` calls any C function.
pub(crate) fn has_foreign_calls(mir: &MirProgram) -> bool {
    mir.imports
        .iter()
        .any(|u| u.foreign.as_ref().is_some_and(|f| !f.functions.is_empty()))
}

/// `(Cranelift type, extension)` of a C scalar or pointer; `None` for `void`.
fn clif_c_type(ct: &CType, ptr_ty: Type) -> Result<Option<(Type, ArgumentExtension)>, String> {
    Ok(avocet_ffi::c_scalar(ct)?.map(|(scalar, ext)| (clif_scalar(scalar, ptr_ty), clif_ext(ext))))
}

/// Plans the calls of `sig`, a function of the `use c` import `foreign`, for the target of
/// `module` (FFI-6 by-value structs included).
fn c_call_plan<M: Module>(
    module: &M,
    foreign: &avocet_hir::HirForeignImport,
    sig: &CFnSig,
    ptr_ty: Type,
) -> Result<CallPlan, String> {
    if sig.variadic {
        return Err(format!(
            "variadic C function '{}' is not supported by the Cranelift backend yet",
            sig.name
        ));
    }
    plan_call(
        target_of(module.isa()),
        &foreign.module,
        sig,
        &foreign.structs,
        ptr_ty,
    )
    .map_err(|e| format!("C function '{}': {e}", sig.name))
}

/// The C functions of `mir` planned for the host, for `check`: it decides which bodies the
/// native path compiles (`native_ffi_call`) but declares and compiles nothing, so the IDs are
/// placeholders taken from `ids`.
pub(crate) fn plan_foreign_fns(
    mir: &MirProgram,
    ids: &mut impl Iterator<Item = FuncId>,
) -> ForeignFnTable {
    let mut table = ForeignFnTable::new();
    for import in &mir.imports {
        let Some(foreign) = &import.foreign else {
            continue;
        };
        for sig in foreign.functions.iter().filter(|sig| !sig.variadic) {
            let Ok(plan) = plan_call(
                avocet_ffi::avocet_abi::Target::host(),
                &foreign.module,
                sig,
                &foreign.structs,
                types::I64,
            ) else {
                continue;
            };
            let callbacks = sig
                .params
                .iter()
                .enumerate()
                .filter_map(|(param, p)| match &p.ty {
                    CType::Fn(callback) => Some((param, callback.context?)),
                    _ => None,
                })
                .map(|(param, context)| CallbackFns {
                    param,
                    context: context as usize,
                    sync: ids.next().expect("unbounded"),
                    retained: ids.next().expect("unbounded"),
                })
                .collect();
            table.insert(
                (foreign.module.clone(), sig.name.clone()),
                ForeignFn {
                    id: ids.next().expect("unbounded"),
                    sig: sig.clone(),
                    plan,
                    callbacks,
                },
            );
        }
    }
    table
}

/// Declares every called C prototype as an imported symbol with the C ABI.
pub(crate) fn declare_foreign_fns<M: Module>(
    module: &mut M,
    mir: &MirProgram,
    ptr_ty: Type,
) -> Result<ForeignFnTable, String> {
    let mut table = ForeignFnTable::new();
    let mut trampolines: HashMap<CFnPtr, (FuncId, FuncId)> = HashMap::new();
    for import in &mir.imports {
        let Some(foreign) = &import.foreign else {
            continue;
        };
        for sig in &foreign.functions {
            let plan = c_call_plan(module, foreign, sig, ptr_ty)?;
            let csig = plan.signature(module.make_signature(), ptr_ty);
            let id = module
                .declare_function(&sig.name, Linkage::Import, &csig)
                .map_err(|e| format!("failed to import C function '{}': {e}", sig.name))?;
            let mut callbacks = Vec::new();
            for (param, p) in sig.params.iter().enumerate() {
                let CType::Fn(callback) = &p.ty else {
                    continue;
                };
                let (Some(_), Some(context)) = (callback.user_data, callback.context) else {
                    continue;
                };
                let (sync, retained) = match trampolines.get(callback.as_ref()) {
                    Some(&fns) => fns,
                    None => {
                        let fns = compile_callback_fns(module, callback, ptr_ty)
                            .map_err(|e| format!("C function '{}': {e}", sig.name))?;
                        trampolines.insert(callback.as_ref().clone(), fns);
                        fns
                    }
                };
                callbacks.push(CallbackFns {
                    param,
                    context: context as usize,
                    sync,
                    retained,
                });
            }
            table.insert(
                (foreign.module.clone(), sig.name.clone()),
                ForeignFn {
                    id,
                    sig: sig.clone(),
                    plan,
                    callbacks,
                },
            );
        }
    }
    Ok(table)
}

/// FFI calls the native ownership path emits (see [`emit_native_c_call`]): `Some(supported)`
/// for `ffi.callback`, `ffi.poll_callbacks`, `Callback.release()` and C functions, `None`
/// for other callees. `args` gives each argument's type, `None` for a `none` constant. A C call
/// supports C scalars, pointer words, function values, callbacks and by-value C records.
/// The CFG represents a direct `str.as_c_str()` argument by its string owner.
pub(super) fn native_ffi_call(
    foreigns: &ForeignFnTable,
    callee: &str,
    args: &[Option<Ty>],
) -> Option<bool> {
    let is_fn = |ty: &Option<Ty>| matches!(ty, Some(Ty::Fn { .. }));
    match callee {
        "ffi.callback" => {
            return Some(match args {
                [f] => is_fn(f),
                [f, index] => is_fn(f) && *index == Some(Ty::I64),
                _ => false,
            });
        }
        "ffi.poll_callbacks" => return Some(args.is_empty()),
        "ffi.c_str_view" | "ffi.is_null" | "ffi.pin" | "ffi.addr_of" => {
            return Some(args.len() == 1);
        }
        c if c == "ffi.read_field" || c.starts_with("ffi.read_field$") => {
            return Some(args.len() == 2);
        }
        ".to_owned" | ".len"
            if args
                .first()
                .is_some_and(|ty| matches!(ty, Some(ty) if named_is(ty, FFI_VIEW))) =>
        {
            return Some(args.len() == 1);
        }
        ".release" => {
            return args
                .first()
                .and_then(|ty| ty.as_ref())
                .filter(|ty| named_is(ty, FFI_CALLBACK) || named_is(ty, FFI_PIN_GUARD))
                .map(|_| args.len() == 1);
        }
        _ => {}
    }
    let (module, name) = avocet_ffi::split_foreign_callee(callee)?;
    let foreign = foreigns.get(&(module.to_string(), name.to_string()))?;
    if foreign.sig.variadic {
        return Some(false);
    }
    let visible: Vec<usize> = (0..foreign.plan.params.len())
        .filter(|k| !foreign.callbacks.iter().any(|c| c.context == *k))
        .collect();
    if visible.len() != args.len() {
        return Some(false);
    }
    let pointer_word = |ty: &Ty| {
        named_is(ty, FFI_PTR) || matches!(ty, Ty::Optional(inner) if named_is(inner, FFI_PTR))
    };
    Some(visible.iter().zip(args).all(|(&k, ty)| {
        if foreign.callbacks.iter().any(|c| c.param == k) {
            return match ty {
                None => true,
                Some(ty) => matches!(ty, Ty::Fn { .. }) || named_is(ty, FFI_CALLBACK),
            };
        }
        let target = match &foreign.plan.params[k] {
            ArgPlan::Scalar(target, _) => *target,
            // FFI-6: a record of the struct's own type.
            ArgPlan::Struct(record, _) => {
                return matches!(ty, Some(Ty::Named { name, .. }) if *name == record.name);
            }
        };
        match ty {
            None => foreign.sig.params[k].ty.is_pointer(),
            Some(ty) if foreign.sig.params[k].ty.is_pointer() => {
                pointer_word(ty) || matches!(ty, Ty::List(_) | Ty::Str)
            }
            Some(Ty::F32 | Ty::F64) => target.is_float(),
            Some(ty) => (ty.is_int() || *ty == Ty::Bool) && target.is_int(),
        }
    }))
}

/// Loads a `c_layout` struct field of Avocet type `ty` at `base + offset`.
pub(super) fn load_c_field(
    builder: &mut FunctionBuilder<'_>,
    ptr_ty: Type,
    base: Value,
    offset: i32,
    ty: &Ty,
) -> Value {
    let flags = MemFlags::trusted();
    match ty {
        Ty::I8 => builder.ins().sload8(types::I64, flags, base, offset),
        Ty::U8 | Ty::Bool => builder.ins().uload8(types::I64, flags, base, offset),
        Ty::I16 => builder.ins().sload16(types::I64, flags, base, offset),
        Ty::U16 => builder.ins().uload16(types::I64, flags, base, offset),
        Ty::I32 => builder.ins().sload32(flags, base, offset),
        Ty::U32 => builder.ins().uload32(flags, base, offset),
        Ty::F32 => builder.ins().load(types::F32, flags, base, offset),
        Ty::F64 => builder.ins().load(types::F64, flags, base, offset),
        _ => {
            let v = builder.ins().load(ptr_ty, flags, base, offset);
            if ptr_ty == types::I64 {
                v
            } else {
                builder.ins().uextend(types::I64, v)
            }
        }
    }
}

/// A stack buffer for the C copy of `record`, 16-byte aligned.
fn c_struct_buffer(b: &mut FunctionBuilder<'_>, ptr_ty: Type, record: &CRecord) -> Value {
    let slot = b.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        buffer_size(record),
        4,
    ));
    b.ins().stack_addr(ptr_ty, slot, 0)
}

/// The Avocet type of `record` and the types of its fields.
fn c_record_def(meta: &ProgramMeta<'_>, record: &CRecord) -> Result<(Ty, Vec<Ty>), String> {
    let ty = Ty::Named {
        name: record.name.clone(),
        args: Vec::new(),
    };
    let def = meta
        .struct_def(&ty)
        .ok_or_else(|| format!("no record for C struct '{}'", record.name))?;
    let fields = def.fields.iter().map(|f| f.ty.clone()).collect();
    Ok((ty, fields))
}

/// Writes the fields of the Avocet record `value` into `buffer` in the C layout of `record`.
fn store_c_struct(
    b: &mut FunctionBuilder<'_>,
    meta: &ProgramMeta<'_>,
    ptr_ty: Type,
    record: &CRecord,
    value: Value,
    buffer: Value,
) -> Result<(), String> {
    let (ty, fields) = c_record_def(meta, record)?;
    let layouts = avocet_hir::ValueLayouts::new(meta.structs);
    for (index, ((c_offset, part), field)) in record.fields.iter().zip(&fields).enumerate() {
        let offset = layouts.field_offset(&ty, index)? as i32;
        let c_offset = *c_offset as i32;
        match part {
            CPart::Scalar(_) => {
                let v = super::load_layout_value(b, value, offset, field);
                super::store_layout_value(b, v, buffer, c_offset, field);
            }
            CPart::Nested(inner) => {
                let child = b.ins().load(ptr_ty, MemFlags::new(), value, offset);
                let at = b.ins().iadd_imm(buffer, i64::from(c_offset));
                store_c_struct(b, meta, ptr_ty, inner, child, at)?;
            }
        }
    }
    Ok(())
}

/// A new Avocet record, allocated with `alloc`, holding the C struct `record` read from
/// `buffer`. Its nested records are records of their own, as a record literal builds them.
fn load_c_struct(
    b: &mut FunctionBuilder<'_>,
    meta: &ProgramMeta<'_>,
    alloc: FuncRef,
    record: &CRecord,
    buffer: Value,
) -> Result<Value, String> {
    let (ty, fields) = c_record_def(meta, record)?;
    let layouts = avocet_hir::ValueLayouts::new(meta.structs);
    let size = layouts.record_layout(&ty)?.size as i64;
    let size = b.ins().iconst(types::I64, size);
    let align = b.ins().iconst(types::I64, 8);
    let call = b.ins().call(alloc, &[size, align]);
    let value = b.inst_results(call)[0];
    for (index, ((c_offset, part), field)) in record.fields.iter().zip(&fields).enumerate() {
        let offset = layouts.field_offset(&ty, index)? as i32;
        let c_offset = *c_offset as i32;
        let v = match part {
            CPart::Scalar(_) => super::load_layout_value(b, buffer, c_offset, field),
            CPart::Nested(inner) => {
                let at = b.ins().iadd_imm(buffer, i64::from(c_offset));
                load_c_struct(b, meta, alloc, inner, at)?
            }
        };
        super::store_layout_value(b, v, value, offset, field);
    }
    Ok(value)
}

/// Copies the Avocet record `value` into a C buffer and appends the words that pass it as
/// `pass` says to `vals`.
fn pass_c_struct(
    b: &mut FunctionBuilder<'_>,
    meta: &ProgramMeta<'_>,
    ptr_ty: Type,
    (record, pass): (&CRecord, &StructPass),
    value: Value,
    vals: &mut Vec<Value>,
) -> Result<(), String> {
    let buffer = c_struct_buffer(b, ptr_ty, record);
    store_c_struct(b, meta, ptr_ty, record, value, buffer)?;
    match pass {
        StructPass::Regs {
            pad,
            pad_ty,
            chunks,
        } => {
            for _ in 0..*pad {
                vals.push(if pad_ty.is_float() {
                    b.ins().f64const(0.0)
                } else {
                    b.ins().iconst(types::I64, 0)
                });
            }
            for (ty, offset) in chunks {
                vals.push(b.ins().load(*ty, MemFlags::new(), buffer, *offset));
            }
        }
        StructPass::Indirect | StructPass::Stack => vals.push(buffer),
    }
    Ok(())
}

/// The record a C call returns as `ret` says: `results` are the call's results, `sret` the
/// result buffer it passed first. `None` for a call without a struct result.
fn c_struct_result(
    b: &mut FunctionBuilder<'_>,
    meta: &ProgramMeta<'_>,
    (ptr_ty, alloc): (Type, FuncRef),
    ret: &RetPlan,
    results: &[Value],
    sret: Option<Value>,
) -> Result<Option<Value>, String> {
    match ret {
        RetPlan::Sret(record) => {
            let buffer = sret.expect("the result buffer is the first argument");
            load_c_struct(b, meta, alloc, record, buffer).map(Some)
        }
        RetPlan::Regs(record, chunks) => {
            let buffer = c_struct_buffer(b, ptr_ty, record);
            for (value, (_, offset)) in results.iter().zip(chunks) {
                b.ins().store(MemFlags::new(), *value, buffer, *offset);
            }
            load_c_struct(b, meta, alloc, record, buffer).map(Some)
        }
        RetPlan::Void | RetPlan::Scalar(..) => Ok(None),
    }
}

/// Emits a C call of the native ownership path: `args` are the evaluated arguments, of the
/// types [`native_ffi_call`] accepted. A function value passes the synchronous trampoline and
/// itself, an `ffi.Callback` the retained trampoline and its handle, `none` null pointers. A
/// list or string passes its data buffer, pinned with `pin` (enter, exit) for the call
/// (RFC-0004 rule 1); a `mut` list was made unique before.
pub(super) fn emit_native_c_call(
    b: &mut FunctionBuilder<'_>,
    (meta, ptr_ty, alloc): (&ProgramMeta<'_>, Type, FuncRef),
    (func_ref, foreign, trampolines): &ForeignRef,
    args: &[(Value, Ty)],
    (pin_enter, pin_exit): (FuncRef, FuncRef),
) -> Result<Value, String> {
    let mut pinned = Vec::new();
    // A struct result C writes through a buffer passed first (FFI-6).
    let sret = match &foreign.plan.ret {
        RetPlan::Sret(record) => Some(c_struct_buffer(b, ptr_ty, record)),
        _ => None,
    };
    let fit = |b: &mut FunctionBuilder<'_>, v: Value, to: Type, signed: bool| {
        let from = b.func.dfg.value_type(v);
        if from == to || !from.is_int() || !to.is_int() {
            v
        } else if from.bits() > to.bits() {
            b.ins().ireduce(to, v)
        } else if signed {
            b.ins().sextend(to, v)
        } else {
            b.ins().uextend(to, v)
        }
    };
    let mut by_param: Vec<Vec<Value>> = vec![Vec::new(); foreign.plan.params.len()];
    let visible: Vec<usize> = (0..foreign.plan.params.len())
        .filter(|k| !foreign.callbacks.iter().any(|c| c.context == *k))
        .collect();
    for (&(v, ref ty), &k) in args.iter().zip(&visible) {
        if let Some(c) = foreign.callbacks.iter().position(|c| c.param == k) {
            let (sync, retained) = trampolines[c];
            let (address, data) = match ty {
                Ty::Fn { .. } => (b.ins().func_addr(ptr_ty, sync), v),
                ty if named_is(ty, FFI_CALLBACK) => (b.ins().func_addr(ptr_ty, retained), v),
                _ => {
                    let null = b.ins().iconst(ptr_ty, 0);
                    (null, null)
                }
            };
            by_param[k].push(address);
            by_param[foreign.callbacks[c].context].push(data);
            continue;
        }
        let (target, ext) = match &foreign.plan.params[k] {
            ArgPlan::Scalar(target, ext) => (*target, *ext),
            // A record argument stays borrowed: C receives a copy in its own layout.
            ArgPlan::Struct(record, pass) => {
                pass_c_struct(b, meta, ptr_ty, (record, pass), v, &mut by_param[k])?;
                continue;
            }
        };
        if matches!(ty, Ty::List(_)) {
            b.ins().call(pin_enter, &[v]);
            pinned.push(v);
            let data = b.ins().load(ptr_ty, MemFlags::new(), v, 16);
            let missing = b.ins().icmp_imm(IntCC::Equal, data, 0);
            let data = b.ins().select(missing, v, data);
            by_param[k].push(data);
            continue;
        }
        if *ty == Ty::Str {
            b.ins().call(pin_enter, &[v]);
            pinned.push(v);
            by_param[k].push(b.ins().iadd_imm(v, 8));
            continue;
        }
        let from = b.func.dfg.value_type(v);
        let v = match (from, target) {
            (types::F64, types::F32) => b.ins().fdemote(types::F32, v),
            (types::F32, types::F64) => b.ins().fpromote(types::F64, v),
            _ => fit(b, v, target, matches!(ext, ArgumentExtension::Sext)),
        };
        by_param[k].push(v);
    }
    let vals: Vec<Value> = sret
        .into_iter()
        .chain(by_param.into_iter().flatten())
        .collect();
    let call = b.ins().call(*func_ref, &vals);
    let results = b.inst_results(call).to_vec();
    for owner in pinned.into_iter().rev() {
        b.ins().call(pin_exit, &[owner]);
    }
    // The result record is a new value the caller owns.
    if let Some(record) =
        c_struct_result(b, meta, (ptr_ty, alloc), &foreign.plan.ret, &results, sret)?
    {
        return Ok(record);
    }
    let raw = results.first().copied();
    let Some(raw) = raw else {
        return Ok(b.ins().iconst(types::I64, 0));
    };
    let signed = match &foreign.sig.ret {
        CType::Int { signed, .. } => *signed,
        CType::Char { signed } => signed.unwrap_or(true),
        _ => false,
    };
    Ok(fit(b, raw, types::I64, signed))
}

/// The Cranelift type of the Avocet value a C scalar of a callback becomes.
fn avocet_word(ct: &CType) -> Type {
    match ct {
        CType::Float => types::F32,
        CType::Double => types::F64,
        _ => types::I64,
    }
}

fn c_signed(ct: &CType) -> bool {
    matches!(
        ct,
        CType::Int { signed: true, .. }
            | CType::Char {
                signed: None | Some(true)
            }
    )
}

/// Compiles the replay function and the two trampolines of the C callback type `callback`.
fn compile_callback_fns<M: Module>(
    module: &mut M,
    callback: &CFnPtr,
    ptr_ty: Type,
) -> Result<(FuncId, FuncId), String> {
    let user_data = callback
        .user_data
        .ok_or("a callback without user data cannot take an Avocet function")?
        as usize;
    let replay = compile_replay(module, callback, user_data)?;
    let sync = compile_trampoline(module, callback, user_data, replay, ptr_ty, false)?;
    let retained = compile_trampoline(module, callback, user_data, replay, ptr_ty, true)?;
    Ok((sync, retained))
}

/// `replay(closure, args, ret)`: calls the closure with the argument words at `args` and stores
/// its result word at `ret` (see `avocet_rt::callback`).
fn compile_replay<M: Module>(
    module: &mut M,
    callback: &CFnPtr,
    user_data: usize,
) -> Result<FuncId, String> {
    let i64t = types::I64;
    let mut sig = module.make_signature();
    sig.params.extend([AbiParam::new(i64t); 3]);
    let id = module
        .declare_anonymous_function(&sig)
        .map_err(|e| e.to_string())?;
    let entry = super::declare_import(module, "avocet_closure_entry", &[i64t], Some(i64t))?;
    let mut ctx = module.make_context();
    ctx.func.signature = sig;
    let entry = module.declare_func_in_func(entry, &mut ctx.func);
    let mut closure_sig = module.make_signature();
    closure_sig.params.push(AbiParam::new(i64t));
    let words: Vec<&CType> = callback
        .params
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != user_data)
        .map(|(_, ct)| ct)
        .collect();
    closure_sig
        .params
        .extend(words.iter().map(|ct| AbiParam::new(avocet_word(ct))));
    closure_sig
        .returns
        .push(AbiParam::new(avocet_word(&callback.ret)));
    let mut fctx = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut fctx);
    let block = b.create_block();
    b.append_block_params_for_function_params(block);
    b.switch_to_block(block);
    let [closure, args, ret] = b.block_params(block) else {
        unreachable!("replay takes three parameters");
    };
    let (closure, args, ret) = (*closure, *args, *ret);
    let call = b.ins().call(entry, &[closure]);
    let address = b.inst_results(call)[0];
    let mut values = vec![closure];
    for (k, ct) in words.iter().enumerate() {
        let v = b
            .ins()
            .load(avocet_word(ct), MemFlags::trusted(), args, (k * 8) as i32);
        values.push(v);
    }
    let sig_ref = b.import_signature(closure_sig);
    let call = b.ins().call_indirect(sig_ref, address, &values);
    let result = b.inst_results(call)[0];
    b.ins().store(MemFlags::trusted(), result, ret, 0);
    b.ins().return_(&[]);
    b.seal_all_blocks();
    b.finalize();
    module
        .define_function(id, &mut ctx)
        .map_err(|e| format!("callback replay: {e:?}"))?;
    Ok(id)
}

/// A C function with the signature of `callback` that C calls: it stores its arguments as
/// words and runs the closure through `avocet_callback_sync` (the user data is the closure) or
/// `avocet_callback_dispatch` (the user data is an `ffi.Callback` handle).
fn compile_trampoline<M: Module>(
    module: &mut M,
    callback: &CFnPtr,
    user_data: usize,
    replay: FuncId,
    ptr_ty: Type,
    retained: bool,
) -> Result<FuncId, String> {
    let i64t = types::I64;
    let mut sig = module.make_signature();
    for ct in &callback.params {
        let (ty, ext) = clif_c_type(ct, ptr_ty)?.ok_or("a callback has a 'void' parameter")?;
        let mut p = AbiParam::new(ty);
        p.extension = ext;
        sig.params.push(p);
    }
    let ret_ty = clif_c_type(&callback.ret, ptr_ty)?;
    if let Some((ty, ext)) = ret_ty {
        let mut p = AbiParam::new(ty);
        p.extension = ext;
        sig.returns.push(p);
    }
    let id = module
        .declare_anonymous_function(&sig)
        .map_err(|e| e.to_string())?;
    let runner = if retained {
        super::declare_import(module, "avocet_callback_dispatch", &[i64t; 6], None)?
    } else {
        super::declare_import(module, "avocet_callback_sync", &[i64t; 4], None)?
    };
    let mut ctx = module.make_context();
    ctx.func.signature = sig;
    let runner = module.declare_func_in_func(runner, &mut ctx.func);
    let replay = module.declare_func_in_func(replay, &mut ctx.func);
    let mut fctx = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut fctx);
    let block = b.create_block();
    b.append_block_params_for_function_params(block);
    b.switch_to_block(block);
    let params = b.block_params(block).to_vec();
    let count = callback.params.len() - 1;
    let args_slot = b.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (count.max(1) * 8) as u32,
        3,
    ));
    let ret_slot = b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let args = b.ins().stack_addr(i64t, args_slot, 0);
    let ret = b.ins().stack_addr(i64t, ret_slot, 0);
    let zero = b.ins().iconst(i64t, 0);
    b.ins().store(MemFlags::trusted(), zero, ret, 0);
    let mut word: i32 = 0;
    for (i, (ct, &v)) in callback.params.iter().zip(&params).enumerate() {
        if i == user_data {
            continue;
        }
        let ty = b.func.dfg.value_type(v);
        let v = if ty.is_int() && ty.bits() < 64 {
            if c_signed(ct) {
                b.ins().sextend(i64t, v)
            } else {
                b.ins().uextend(i64t, v)
            }
        } else {
            v
        };
        b.ins().store(MemFlags::trusted(), v, args, word * 8);
        word += 1;
    }
    let data = params[user_data];
    let data = if ptr_ty.bits() < 64 {
        b.ins().uextend(i64t, data)
    } else {
        data
    };
    let replay = b.ins().func_addr(i64t, replay);
    if retained {
        let n = b.ins().iconst(i64t, count as i64);
        let wants_reply = b.ins().iconst(i64t, i64::from(ret_ty.is_some()));
        b.ins()
            .call(runner, &[data, replay, args, n, ret, wants_reply]);
    } else {
        b.ins().call(runner, &[data, replay, args, ret]);
    }
    match ret_ty {
        None => {
            b.ins().return_(&[]);
        }
        Some((ty, _)) if ty.is_float() => {
            let v = b.ins().load(ty, MemFlags::trusted(), ret, 0);
            b.ins().return_(&[v]);
        }
        Some((ty, _)) => {
            let v = b.ins().load(i64t, MemFlags::trusted(), ret, 0);
            let v = if ty.bits() < 64 {
                b.ins().ireduce(ty, v)
            } else {
                v
            };
            b.ins().return_(&[v]);
        }
    }
    b.seal_all_blocks();
    b.finalize();
    module
        .define_function(id, &mut ctx)
        .map_err(|e| format!("callback trampoline: {e:?}"))?;
    Ok(id)
}

/// Native libraries kept loaded for the lifetime of a JIT module.
pub(crate) struct LoadedLibraries {
    _libs: Vec<libloading::Library>,
}

/// Loads the program's C libraries and registers every called symbol with the JIT. Symbols
/// missing from the loaded libraries fall back to the JIT's process-wide lookup (C runtime).
#[allow(unsafe_code)]
pub(crate) fn load_foreign_symbols(
    jit_builder: &mut JITBuilder,
    mir: &MirProgram,
    opts: &FfiLinkOptions,
) -> Result<LoadedLibraries, String> {
    let mut libs = Vec::new();
    if !has_foreign_calls(mir) {
        return Ok(LoadedLibraries { _libs: libs });
    }
    let mut dirs: Vec<&PathBuf> = Vec::new();
    for dir in opts.lib_dirs.iter().chain(&opts.runtime_dirs) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    for name in opts.libraries_for(mir) {
        let file = libloading::library_filename(&name);
        let mut candidates: Vec<PathBuf> = dirs.iter().map(|d| d.join(&file)).collect();
        candidates.push(PathBuf::from(&file));
        if !cfg!(windows) {
            // `-lfoo` conventionally resolves `libfoo.so` / `libfoo.dylib`.
            let prefixed = libloading::library_filename(format!("lib{name}"));
            candidates.extend(dirs.iter().map(|d| d.join(&prefixed)));
            candidates.push(PathBuf::from(prefixed));
        }
        let loaded = candidates.iter().find_map(|c| load_library(c));
        match loaded {
            Some(lib) => libs.push(lib),
            None => {
                return Err(format!(
                    "cannot load native library '{name}' for `use c` (tried {}); declare it in the package's `[native]` table or pass --link / -L",
                    candidates
                        .iter()
                        .map(|c| c.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
    }
    for import in &mir.imports {
        let Some(foreign) = &import.foreign else {
            continue;
        };
        for sig in &foreign.functions {
            let mut sym = sig.name.as_bytes().to_vec();
            sym.push(0);
            for lib in &libs {
                // SAFETY: only the address is taken; the signature is fixed by the header.
                if let Ok(f) = unsafe { lib.get::<*const u8>(&sym) } {
                    jit_builder.symbol(sig.name.clone(), *f);
                    break;
                }
            }
        }
    }
    Ok(LoadedLibraries { _libs: libs })
}

/// Loads one native library. On Windows a library given by path also has the libraries it
/// depends on searched in its own directory, as for an executable beside its DLLs.
#[allow(unsafe_code)]
fn load_library(path: &std::path::Path) -> Option<libloading::Library> {
    #[cfg(windows)]
    if path.is_absolute() {
        use libloading::os::windows::{LOAD_WITH_ALTERED_SEARCH_PATH, Library};
        // SAFETY: loading a user-requested native library runs its initializers, exactly as
        // linking it into an executable would.
        return unsafe { Library::load_with_flags(path, LOAD_WITH_ALTERED_SEARCH_PATH) }
            .ok()
            .map(Into::into);
    }
    // SAFETY: as above.
    unsafe { libloading::Library::new(path) }.ok()
}

/// `ffi.Ptr<T>?` is represented by the raw pointer (null-pointer niche, `0` = `none`), and
/// `std.arena.Id<T>?` by the packed id (generations start at 1, so a live id is never 0).
pub(crate) fn is_niche_optional(ty: &Ty) -> bool {
    matches!(ty, Ty::Optional(inner) if matches!(inner.as_ref(), Ty::Named { name, .. }
        if name == FFI_PTR || name == super::jit_core::ARENA_ID))
}

fn named_is(ty: &Ty, name: &str) -> bool {
    matches!(ty, Ty::Named { name: n, .. } if n == name)
}

impl FnTranslator<'_, '_, '_> {
    /// `Some(p)` against a niche `ffi.Ptr<T>?`: the payload is the pointer itself.
    pub(super) fn emit_niche_inner_match(
        &mut self,
        is_some: Value,
        val: Value,
        inner_pat: &HirPattern,
        inner_ty: &Ty,
    ) -> Result<Value, String> {
        let zero = self.builder.ins().iconst(types::I64, 0);
        let check_bb = self.builder.create_block();
        let done_bb = self.builder.create_block();
        self.builder.append_block_param(done_bb, types::I64);
        self.builder
            .ins()
            .brif(is_some, check_bb, &[], done_bb, &[zero]);
        self.builder.switch_to_block(check_bb);
        let ok = self.emit_pattern_match(inner_pat, val, inner_ty)?;
        self.builder.ins().jump(done_bb, &[ok]);
        self.builder.switch_to_block(done_bb);
        Ok(self.builder.block_params(done_bb)[0])
    }

    /// Widens / narrows an integer SSA value to `to`.
    fn fit_int(&mut self, v: Value, to: Type, signed: bool) -> Value {
        let from = self.builder.func.dfg.value_type(v);
        if from == to || !from.is_int() || !to.is_int() {
            v
        } else if from.bits() > to.bits() {
            self.builder.ins().ireduce(to, v)
        } else if signed {
            self.builder.ins().sextend(to, v)
        } else {
            self.builder.ins().uextend(to, v)
        }
    }

    /// Translates `s.as_c_str()`: static NUL-terminated data for literals, else the payload
    /// byte pointer of the heap string (`s + 8`). Returns `(c_ptr, Some(string))` when the
    /// heap string should be pinned around a foreign call.
    fn translate_as_c_str(&mut self, receiver: &MirExpr) -> Result<(Value, Option<Value>), String> {
        if let MirExprKind::StringLit(s) = &receiver.kind {
            let ptr_ty = self.ptr_ty;
            let payload = self
                .strings
                .emit_static_string(&mut self.builder, ptr_ty, s)?;
            let pv = self.builder.ins().iadd_imm(payload, 8);
            return Ok((pv, None));
        }
        let s = self.translate_expr(receiver)?;
        let c = self.builder.ins().iadd_imm(s, 8);
        Ok((c, Some(s)))
    }

    /// Built-in FFI methods. Returns `None` when `receiver.method` is not one of them.
    pub(super) fn try_translate_ffi_method(
        &mut self,
        receiver: &MirExpr,
        method: &str,
    ) -> Result<Option<Value>, String> {
        match (&receiver.ty, method) {
            (Ty::Str, "as_c_str") => Ok(Some(self.translate_as_c_str(receiver)?.0)),
            (ty, "to_owned") if named_is(ty, FFI_VIEW) => {
                let p = self.translate_expr(receiver)?;
                let c = self.builder.ins().call(self.rt.str_from_c, &[p]);
                Ok(Some(self.builder.inst_results(c)[0]))
            }
            (ty, "len") if named_is(ty, FFI_VIEW) => {
                let p = self.translate_expr(receiver)?;
                let c = self.builder.ins().call(self.rt.c_strlen, &[p]);
                Ok(Some(self.builder.inst_results(c)[0]))
            }
            (ty, "release") if named_is(ty, FFI_CALLBACK) => {
                let handle = self.translate_expr(receiver)?;
                let release = self.core_fn("avocet_callback_release");
                self.builder.ins().call(release, &[handle]);
                if !self.is_aot {
                    self.emit_trap_unwind_check();
                }
                Ok(Some(self.builder.ins().iconst(types::I64, 0)))
            }
            (Ty::Named { name, args }, "release") if name == FFI_PIN_GUARD => {
                let g = self.translate_expr(receiver)?;
                if args.first().is_some_and(avocet_mir::needs_rc) {
                    self.builder.ins().call(self.rt.pin_exit, &[g]);
                }
                Ok(Some(self.builder.ins().iconst(types::I64, 0)))
            }
            _ => Ok(None),
        }
    }

    /// Built-in `ffi.*` functions (`addr_of`, `c_str_view`, `is_null`, `pin`, `read_field`).
    pub(super) fn translate_ffi_builtin(
        &mut self,
        name: &str,
        args: &[MirCallArg],
        ret_ty: &Ty,
    ) -> Result<Value, String> {
        if name == "poll_callbacks" {
            let poll = self.core_fn("avocet_callback_poll");
            let call = self.builder.ins().call(poll, &[]);
            let ran = self.builder.inst_results(call)[0];
            if !self.is_aot {
                self.emit_trap_unwind_check();
            }
            return Ok(ran);
        }
        let arg = args
            .first()
            .ok_or_else(|| format!("'ffi.{name}' expects an argument"))?;
        match name {
            // FFI-8: registers the closure; C calling it after `release()` traps with E3022
            // pointing here.
            "callback" => {
                let closure = self.translate_expr(&arg.expr)?;
                let id = self.traps.register_callback_released(arg.expr.span);
                let operand = if self.is_aot {
                    self.traps.aot_operand(id)
                } else {
                    i64::from(id)
                };
                let operand = self.builder.ins().iconst(types::I64, operand);
                let new = self.core_fn("avocet_callback_new");
                let call = self.builder.ins().call(new, &[closure, operand]);
                Ok(self.builder.inst_results(call)[0])
            }
            "addr_of" => {
                let MirExprKind::Local(id) = arg.expr.kind else {
                    return Err("'ffi.addr_of' requires a local variable".to_string());
                };
                Ok(self.addr_of_local(id))
            }
            "c_str_view" => self.translate_expr(&arg.expr),
            "is_null" => {
                let v = self.translate_expr(&arg.expr)?;
                let null = self.builder.ins().icmp_imm(IntCC::Equal, v, 0);
                Ok(self.builder.ins().uextend(types::I64, null))
            }
            "pin" => {
                let v = self.translate_expr(&arg.expr)?;
                if avocet_mir::needs_rc(&arg.expr.ty) {
                    self.builder.ins().call(self.rt.pin_enter, &[v]);
                }
                Ok(v)
            }
            "read_field" => {
                let base = self.translate_expr(&arg.expr)?;
                let offset = match args.get(1).map(|a| &a.expr.kind) {
                    Some(MirExprKind::IntLit(raw)) => raw
                        .parse::<i32>()
                        .map_err(|e| format!("invalid C field offset '{raw}': {e}"))?,
                    _ => return Err("'ffi.read_field' requires a constant offset".to_string()),
                };
                Ok(self.load_c_field(base, offset, ret_ty))
            }
            other => Err(format!(
                "unknown built-in 'ffi.{other}' in Cranelift codegen"
            )),
        }
    }

    fn core_fn(&self, symbol: &str) -> FuncRef {
        let index = avocet_rt::core_fn_index(symbol)
            .unwrap_or_else(|| panic!("runtime symbol '{symbol}' is not in CORE_FNS"));
        self.core_rt[index]
    }

    /// FFI-7/FFI-8: the function pointer and user data of a callback argument. A function value
    /// passes the synchronous trampoline and itself, an `ffi.Callback` the retained trampoline
    /// and its handle, and `none` two null pointers.
    fn translate_callback_arg(
        &mut self,
        arg: &MirCallArg,
        (sync, retained): (FuncRef, FuncRef),
    ) -> Result<(Value, Value), String> {
        let ptr_ty = self.ptr_ty;
        if matches!(arg.expr.kind, MirExprKind::NoneLit) {
            let null = self.builder.ins().iconst(ptr_ty, 0);
            return Ok((null, null));
        }
        let trampoline = match &arg.expr.ty {
            Ty::Fn { .. } => sync,
            ty if named_is(ty, FFI_CALLBACK) => retained,
            other => {
                return Err(format!(
                    "a C callback takes a function or an ffi.Callback, found '{other}'"
                ));
            }
        };
        let data = self.translate_expr(&arg.expr)?;
        let address = self.builder.ins().func_addr(ptr_ty, trampoline);
        Ok((address, data))
    }

    /// Loads a `c_layout` struct field of Avocet type `ty` at `base + offset`.
    fn load_c_field(&mut self, base: Value, offset: i32, ty: &Ty) -> Value {
        load_c_field(&mut self.builder, self.ptr_ty, base, offset, ty)
    }

    /// The element buffer C receives for `list`. An empty list may have no buffer; C then gets
    /// a non-null pointer it must not dereference (the list object itself), never `NULL`.
    fn c_list_data(&mut self, list: Value) -> Value {
        let ptr_ty = self.ptr_ty;
        let data = self.builder.ins().load(ptr_ty, MemFlags::new(), list, 16);
        let missing = self.builder.ins().icmp_imm(IntCC::Equal, data, 0);
        self.builder.ins().select(missing, list, data)
    }

    /// A stack buffer for the C copy of `record`, 16-byte aligned.
    fn c_struct_buffer(&mut self, record: &CRecord) -> Value {
        c_struct_buffer(&mut self.builder, self.ptr_ty, record)
    }

    /// Calls a C function with the platform C ABI, pinning `.as_c_str()` source strings and
    /// list arguments for the duration of the call. By-value structs are copied into C layout
    /// buffers and passed as [`CallPlan`] says (FFI-6).
    pub(super) fn translate_foreign_call(
        &mut self,
        func_ref: FuncRef,
        foreign: &ForeignFn,
        trampolines: &[(FuncRef, FuncRef)],
        args: &[MirCallArg],
    ) -> Result<Value, String> {
        let sig = &foreign.sig;
        let mut pinned: Vec<Value> = Vec::new();
        let mut vals = Vec::with_capacity(args.len() + 1);
        let sret = match &foreign.plan.ret {
            RetPlan::Sret(record) => {
                let buffer = self.c_struct_buffer(record);
                vals.push(buffer);
                Some(buffer)
            }
            _ => None,
        };
        // The values of each C parameter: a callback's user data fills the `void *` parameter
        // that has no Avocet argument (FFI-7).
        let mut by_param: Vec<Vec<Value>> = vec![Vec::new(); foreign.plan.params.len()];
        let visible: Vec<usize> = (0..foreign.plan.params.len())
            .filter(|k| !foreign.callbacks.iter().any(|c| c.context == *k))
            .collect();
        let has_callbacks = !foreign.callbacks.is_empty();
        for (i, arg) in args.iter().enumerate() {
            let k = *visible
                .get(i)
                .ok_or_else(|| format!("too many arguments to C function '{}'", sig.name))?;
            let vals = &mut by_param[k];
            if let Some(c) = foreign.callbacks.iter().position(|c| c.param == k) {
                let (address, data) = self.translate_callback_arg(arg, trampolines[c])?;
                if self.terminated {
                    return Ok(Value::from_u32(0));
                }
                by_param[k].push(address);
                by_param[foreign.callbacks[c].context].push(data);
                continue;
            }
            let plan = &foreign.plan.params[k];
            if let ArgPlan::Struct(record, pass) = plan {
                let value = self.translate_expr(&arg.expr)?;
                if self.terminated {
                    return Ok(Value::from_u32(0));
                }
                pass_c_struct(
                    &mut self.builder,
                    self.meta,
                    self.ptr_ty,
                    (record, pass),
                    value,
                    vals,
                )?;
                continue;
            }
            if matches!(arg.expr.ty, Ty::Map { .. }) {
                return Err(format!(
                    "argument {} to C function '{}': maps cannot be passed to C",
                    i + 1,
                    sig.name
                ));
            }
            // FFI-5: a list passes its element buffer without copying, pinned for the call. A
            // `mut` list is made unique first, so C writes reach only the binding it names.
            if matches!(arg.expr.ty, Ty::List(_)) {
                let list = if arg.pass_by_mut {
                    self.unique_path(&arg.expr)?
                } else {
                    self.translate_expr(&arg.expr)?
                };
                if self.terminated {
                    return Ok(Value::from_u32(0));
                }
                self.builder.ins().call(self.rt.pin_enter, &[list]);
                pinned.push(list);
                vals.push(self.c_list_data(list));
                continue;
            }
            let v = match &arg.expr.kind {
                MirExprKind::Call {
                    callee:
                        MirCallee::Method {
                            receiver, method, ..
                        },
                    ..
                } if method == "as_c_str" && receiver.ty == Ty::Str => {
                    let (c, owner) = self.translate_as_c_str(receiver)?;
                    if let Some(s) = owner {
                        self.builder.ins().call(self.rt.pin_enter, &[s]);
                        pinned.push(s);
                    }
                    c
                }
                _ => self.translate_expr(&arg.expr)?,
            };
            if self.terminated {
                return Ok(Value::from_u32(0));
            }
            let ArgPlan::Scalar(target, ext) = *plan else {
                unreachable!("struct arguments are handled above")
            };
            let signed = matches!(ext, ArgumentExtension::Sext);
            let v = if target.is_int() {
                self.fit_int(v, target, signed)
            } else {
                v
            };
            vals.push(v);
        }
        vals.extend(by_param.into_iter().flatten());

        let call = self.builder.ins().call(func_ref, &vals);
        let results = self.builder.inst_results(call).to_vec();

        for s in pinned.into_iter().rev() {
            self.builder.ins().call(self.rt.pin_exit, &[s]);
        }
        // A callback that trapped returned a zero to C; the trap surfaces once C returns.
        if has_callbacks && !self.is_aot {
            self.emit_trap_unwind_check();
        }

        if let Some(record) = c_struct_result(
            &mut self.builder,
            self.meta,
            (self.ptr_ty, self.rt.alloc),
            &foreign.plan.ret,
            &results,
            sret,
        )? {
            return Ok(record);
        }
        let Some(&raw) = results.first() else {
            return Ok(self.builder.ins().iconst(types::I64, 0));
        };
        let signed = match &sig.ret {
            CType::Int { signed, .. } => *signed,
            CType::Char { signed } => signed.unwrap_or(true),
            _ => false,
        };
        let ty = self.builder.func.dfg.value_type(raw);
        Ok(if ty.is_int() {
            self.fit_int(raw, types::I64, signed)
        } else {
            raw
        })
    }

    /// Dispatches `ImportedFunction` calls on the `ffi` namespace and `use c` modules.
    pub(super) fn try_translate_ffi_call(
        &mut self,
        module: &str,
        name: &str,
        args: &[MirCallArg],
        ret_ty: &Ty,
    ) -> Result<Option<Value>, String> {
        if module == FFI_BUILTIN_MODULE {
            return self.translate_ffi_builtin(name, args, ret_ty).map(Some);
        }
        if !module.starts_with(avocet_ffi::C_MODULE_PREFIX) {
            return Ok(None);
        }
        let Some((func_ref, foreign, trampolines)) = self
            .foreign_fn_refs
            .get(&(module.to_string(), name.to_string()))
            .cloned()
        else {
            return Err(format!(
                "C function '{name}' from '{module}' has no resolved prototype; check the header is on the include path"
            ));
        };
        self.translate_foreign_call(func_ref, &foreign, &trampolines, args)
            .map(Some)
    }
}
