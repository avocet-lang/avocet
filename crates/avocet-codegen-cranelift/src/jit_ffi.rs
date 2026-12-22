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

use avocet_ffi::{CFnPtr, CFnSig, CType, FFI_CALLBACK, FFI_PIN_GUARD, FFI_PTR, FFI_VIEW};

use super::jit_c_abi::{
    ArgPlan, CPart, CRecord, CallPlan, RetPlan, StructPass, buffer_size, clif_ext, clif_scalar,
    plan_call, target_of,
};
use avocet_hir::Ty;
use avocet_mir::MirProgram;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    AbiParam, ArgumentExtension, FuncRef, Function, InstBuilder, MemFlags, StackSlotData,
    StackSlotKind, Type, Value, types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::JITBuilder;
use cranelift_module::{FuncId, Linkage, Module};

use super::ProgramMeta;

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

/// Imports every called C function and its trampolines into `func`, in name order so the
/// function's CLIF does not depend on hash order (DESIGN-CG-007).
pub(crate) fn foreign_refs<M: Module>(
    module: &mut M,
    func: &mut Function,
    table: &ForeignFnTable,
) -> HashMap<(String, String), ForeignRef> {
    let mut entries: Vec<_> = table.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    entries
        .into_iter()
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
