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

use avocet_ffi::{CFnSig, CType, FFI_BUILTIN_MODULE, FFI_PIN_GUARD, FFI_PTR, FFI_VIEW};

use super::jit_c_abi::{ArgPlan, CAbi, CPart, CRecord, CallPlan, RetPlan, StructPass, plan_call};
use avocet_hir::{HirPattern, Ty};
use avocet_mir::{MirCallArg, MirCallee, MirExpr, MirExprKind, MirProgram};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    ArgumentExtension, FuncRef, InstBuilder, MemFlags, StackSlotData, StackSlotKind, Type, Value,
    types,
};
use cranelift_jit::JITBuilder;
use cranelift_module::{FuncId, Linkage, Module};

use super::FnTranslator;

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
}

/// `(module, fn_name) -> ForeignFn` for every foreign function the program calls.
pub(crate) type ForeignFnTable = HashMap<(String, String), ForeignFn>;

/// Returns `true` when `mir` calls any C function.
pub(crate) fn has_foreign_calls(mir: &MirProgram) -> bool {
    mir.imports
        .iter()
        .any(|u| u.foreign.as_ref().is_some_and(|f| !f.functions.is_empty()))
}

/// `(Cranelift type, extension)` of a C scalar or pointer; `None` for `void`.
fn clif_c_type(ct: &CType, ptr_ty: Type) -> Result<Option<(Type, ArgumentExtension)>, String> {
    use ArgumentExtension::{None as NoExt, Sext, Uext};
    Ok(Some(match ct {
        CType::Void => return Ok(None),
        CType::Bool => (types::I8, Uext),
        CType::Char {
            signed: Some(false),
        } => (types::I8, Uext),
        CType::Char { .. } => (types::I8, Sext),
        CType::Int { bits: 8, signed } => (types::I8, if *signed { Sext } else { Uext }),
        CType::Int { bits: 16, signed } => (types::I16, if *signed { Sext } else { Uext }),
        CType::Int { bits: 32, .. } => (types::I32, NoExt),
        CType::Int { .. } => (types::I64, NoExt),
        CType::Float => (types::F32, NoExt),
        CType::Double => (types::F64, NoExt),
        CType::Ptr { .. } => (ptr_ty, NoExt),
        CType::Unknown(k) if matches!(k.as_str(), "fn_ptr" | "i64_context_callback") => {
            (ptr_ty, NoExt)
        }
        other => {
            return Err(format!(
                "C type '{}' cannot cross the FFI boundary by value yet (pass a pointer)",
                other.to_c_string()
            ));
        }
    }))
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
        CAbi::of(module.isa()),
        &foreign.module,
        sig,
        &foreign.structs,
        |ct| clif_c_type(ct, ptr_ty),
    )
    .map_err(|e| format!("C function '{}': {e}", sig.name))
}

/// Declares every called C prototype as an imported symbol with the C ABI.
pub(crate) fn declare_foreign_fns<M: Module>(
    module: &mut M,
    mir: &MirProgram,
    ptr_ty: Type,
) -> Result<ForeignFnTable, String> {
    let mut table = ForeignFnTable::new();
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
            table.insert(
                (foreign.module.clone(), sig.name.clone()),
                ForeignFn {
                    id,
                    sig: sig.clone(),
                    plan,
                },
            );
        }
    }
    Ok(table)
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
        let arg = args
            .first()
            .ok_or_else(|| format!("'ffi.{name}' expects an argument"))?;
        match name {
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

    /// Loads a `c_layout` struct field of Avocet type `ty` at `base + offset`.
    fn load_c_field(&mut self, base: Value, offset: i32, ty: &Ty) -> Value {
        let flags = MemFlags::trusted();
        match ty {
            Ty::I8 => self.builder.ins().sload8(types::I64, flags, base, offset),
            Ty::U8 | Ty::Bool => self.builder.ins().uload8(types::I64, flags, base, offset),
            Ty::I16 => self.builder.ins().sload16(types::I64, flags, base, offset),
            Ty::U16 => self.builder.ins().uload16(types::I64, flags, base, offset),
            Ty::I32 => self.builder.ins().sload32(flags, base, offset),
            Ty::U32 => self.builder.ins().uload32(flags, base, offset),
            Ty::F32 => self.builder.ins().load(types::F32, flags, base, offset),
            Ty::F64 => self.builder.ins().load(types::F64, flags, base, offset),
            _ => {
                let ptr_ty = self.ptr_ty;
                let v = self.builder.ins().load(ptr_ty, flags, base, offset);
                self.fit_int(v, types::I64, false)
            }
        }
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
        let slot = self.builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            record.buffer_size(),
            4,
        ));
        let ptr_ty = self.ptr_ty;
        self.builder.ins().stack_addr(ptr_ty, slot, 0)
    }

    /// The Avocet type of `record` and the types of its fields.
    fn c_record_def(&self, record: &CRecord) -> Result<(Ty, Vec<Ty>), String> {
        let ty = Ty::Named {
            name: record.name.clone(),
            args: Vec::new(),
        };
        let def = self
            .meta
            .struct_def(&ty)
            .ok_or_else(|| format!("no record for C struct '{}'", record.name))?;
        let fields = def.fields.iter().map(|f| f.ty.clone()).collect();
        Ok((ty, fields))
    }

    /// Writes the fields of the Avocet record `value` into `buffer` in the C layout of `record`.
    fn store_c_struct(
        &mut self,
        record: &CRecord,
        value: Value,
        buffer: Value,
    ) -> Result<(), String> {
        let (ty, fields) = self.c_record_def(record)?;
        let layouts = avocet_hir::ValueLayouts::new(self.meta.structs);
        for (index, ((c_offset, part), field)) in record.fields.iter().zip(&fields).enumerate() {
            let offset = layouts.field_offset(&ty, index)? as i32;
            let c_offset = *c_offset as i32;
            match part {
                CPart::Scalar(_) => {
                    let v = super::load_layout_value(&mut self.builder, value, offset, field);
                    super::store_layout_value(&mut self.builder, v, buffer, c_offset, field);
                }
                CPart::Nested(inner) => {
                    let ptr_ty = self.ptr_ty;
                    let child = self
                        .builder
                        .ins()
                        .load(ptr_ty, MemFlags::new(), value, offset);
                    let at = self.builder.ins().iadd_imm(buffer, i64::from(c_offset));
                    self.store_c_struct(inner, child, at)?;
                }
            }
        }
        Ok(())
    }

    /// A new Avocet record holding the C struct `record` read from `buffer`.
    fn load_c_struct(&mut self, record: &CRecord, buffer: Value) -> Result<Value, String> {
        let (ty, fields) = self.c_record_def(record)?;
        let layouts = avocet_hir::ValueLayouts::new(self.meta.structs);
        let size = layouts.record_layout(&ty)?.size as i64;
        let size = self.builder.ins().iconst(types::I64, size);
        let align = self.builder.ins().iconst(types::I64, 8);
        let call = self.builder.ins().call(self.rt.alloc, &[size, align]);
        let value = self.builder.inst_results(call)[0];
        for (index, ((c_offset, part), field)) in record.fields.iter().zip(&fields).enumerate() {
            let offset = layouts.field_offset(&ty, index)? as i32;
            let c_offset = *c_offset as i32;
            let v = match part {
                CPart::Scalar(_) => {
                    super::load_layout_value(&mut self.builder, buffer, c_offset, field)
                }
                CPart::Nested(inner) => {
                    let at = self.builder.ins().iadd_imm(buffer, i64::from(c_offset));
                    self.load_c_struct(inner, at)?
                }
            };
            super::store_layout_value(&mut self.builder, v, value, offset, field);
        }
        Ok(value)
    }

    /// Calls a C function with the platform C ABI, pinning `.as_c_str()` source strings and
    /// list arguments for the duration of the call. By-value structs are copied into C layout
    /// buffers and passed as [`CallPlan`] says (FFI-6).
    pub(super) fn translate_foreign_call(
        &mut self,
        func_ref: FuncRef,
        foreign: &ForeignFn,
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
        for (i, arg) in args.iter().enumerate() {
            let plan = foreign
                .plan
                .params
                .get(i)
                .ok_or_else(|| format!("too many arguments to C function '{}'", sig.name))?;
            if let ArgPlan::Struct(record, pass) = plan {
                let value = self.translate_expr(&arg.expr)?;
                if self.terminated {
                    return Ok(Value::from_u32(0));
                }
                let buffer = self.c_struct_buffer(record);
                self.store_c_struct(record, value, buffer)?;
                match pass {
                    StructPass::Regs {
                        pad,
                        pad_ty,
                        chunks,
                    } => {
                        for _ in 0..*pad {
                            let unused = if pad_ty.is_float() {
                                self.builder.ins().f64const(0.0)
                            } else {
                                self.builder.ins().iconst(types::I64, 0)
                            };
                            vals.push(unused);
                        }
                        for (ty, offset) in chunks {
                            let v = self
                                .builder
                                .ins()
                                .load(*ty, MemFlags::new(), buffer, *offset);
                            vals.push(v);
                        }
                    }
                    StructPass::Indirect | StructPass::Stack => vals.push(buffer),
                }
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

        let call = self.builder.ins().call(func_ref, &vals);
        let results = self.builder.inst_results(call).to_vec();

        for s in pinned.into_iter().rev() {
            self.builder.ins().call(self.rt.pin_exit, &[s]);
        }

        match &foreign.plan.ret {
            RetPlan::Sret(record) => {
                let buffer = sret.expect("the result buffer is the first argument");
                return self.load_c_struct(record, buffer);
            }
            RetPlan::Regs(record, chunks) => {
                let buffer = self.c_struct_buffer(record);
                for (value, (_, offset)) in results.iter().zip(chunks) {
                    self.builder
                        .ins()
                        .store(MemFlags::new(), *value, buffer, *offset);
                }
                return self.load_c_struct(record, buffer);
            }
            RetPlan::Void | RetPlan::Scalar(..) => {}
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
        let Some((func_ref, foreign)) = self
            .foreign_fn_refs
            .get(&(module.to_string(), name.to_string()))
            .cloned()
        else {
            return Err(format!(
                "C function '{name}' from '{module}' has no resolved prototype; check the header is on the include path"
            ));
        };
        self.translate_foreign_call(func_ref, &foreign, args)
            .map(Some)
    }
}
