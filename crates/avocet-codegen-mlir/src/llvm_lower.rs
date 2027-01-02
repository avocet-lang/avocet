//! MLIR `scf`/`memref`/`arith` → MLIR `llvm` Dialect & LLVM IR (`.ll`) Emitter + `-O3` Object
//! Compiler Bridge (Week 29, RFC-0003 §3–4).
//!
//! ## Capabilities
//!
//! 1. **MLIR `llvm` Dialect Emission (`emit_llvm_dialect_mlir`)**:
//!    - Emits `llvm.func` signatures carrying MVS-verified `{llvm.noalias}` / `{llvm.readonly}`
//!      attributes, `llvm.alloca`, `llvm.load`, `llvm.store`, `llvm.getelementptr`,
//!      `llvm.intr.assume`, and `avocet-rt` C-ABI calls.
//! 2. **Opaque-Pointer LLVM IR (`.ll`) Emission (`emit_llvm_ir`)**:
//!    - Lowers every function (including nested `scf.for` with `iter_args`/`phi` and `scf.if`
//!      regions) into flat, valid LLVM 17–20 opaque-pointer LLVM IR (`.ll`) with `noalias ptr`,
//!      `noalias readonly ptr`, `@llvm.assume`, and `avocet-rt` external declarations.
//! 3. **Built-in LLVM IR Structural Verifier (`verify_llvm_ir`)**:
//!    - Validates module headers, balanced braces, valid terminators on every basic block, and
//!      `noalias` attribute presence.
//! 4. **LLVM `-O3` Native Object Bridge (`compile_llvm_ir_to_object`)**:
//!    - Invokes `clang -O3 -c -x ir` (or `llc -O3 -filetype=obj`) when system LLVM tools are
//!      installed on the host/CI, or cleanly reports [`LlvmToolStatus::NotInstalled`] so callers
//!      can fall back smoothly on minimal offline hosts.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::dialect::{
    ArithFloatBinOp, ArithIntBinOp, MlirAttr, MlirFunc, MlirModule, MlirOp, MlirParam,
    MlirTerminator, MlirType, MlirValue, VectorReductionKind, format_mlir_sym,
};
use crate::hot_opt::func_has_bool_attr;
use crate::noalias::{
    NoAliasStats, apply_mvs_noalias_attributes, param_has_bool_attr, param_ownership,
};
use crate::trap_site::{TrapSite, trap_site};
use avocet_rt::aot::AotTrapKind;

/// Numbers the temporary files of this process. Names inside LLVM IR come from
/// [`LlvmIrEmitter::fresh`] instead: the object cache keys a module by its IR, which must not
/// depend on what the process emitted before.
static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn generic_int_attr(attrs: &[(String, MlirAttr)], name: &str) -> i64 {
    find_int_attr(attrs, name).unwrap_or(0)
}

pub(crate) fn find_int_attr(attrs: &[(String, MlirAttr)], name: &str) -> Option<i64> {
    attrs.iter().find_map(|(key, value)| match value {
        MlirAttr::Int(value) if key == name => Some(*value),
        _ => None,
    })
}

/// Whether operand `index` of a record or tuple construction is a field of size 0 (`()`). It
/// has no bytes: its offset may be the next field's or the record's size, so nothing is stored.
pub(crate) fn zero_sized_field(attrs: &[(String, MlirAttr)], index: usize) -> bool {
    find_int_attr(attrs, &format!("field_size_{index}")) == Some(0)
}

/// Whether a list operation's element is laid out at its own `stride` of 8 bytes, which the
/// word fast paths (`i64` stores at `index * 8`) assume. An element of size 0 (`()`) has
/// `stride` 1 and none of its bytes are read or written.
pub(crate) fn word_stride(attrs: &[(String, MlirAttr)]) -> bool {
    find_int_attr(attrs, "stride").is_none_or(|stride| stride == 8)
        && find_int_attr(attrs, "elem_size").is_none_or(|size| size == 8)
}

/// The number of a numeric type in the trap messages of the native and the WASM runtime.
pub(crate) fn numeric_type_code(ty: &str) -> i64 {
    match ty {
        "i8" => 1,
        "i16" => 2,
        "i32" => 3,
        "i64" => 4,
        "u8" => 5,
        "u16" => 6,
        "u32" => 7,
        "u64" => 8,
        "f32" => 9,
        "f64" => 10,
        _ => 0,
    }
}

/// Outcome of compiling LLVM IR (`.ll`) to a native `-O3` relocatable object file (`.o`/`.obj`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LlvmToolStatus {
    /// Compiled via system LLVM (`clang -O3` or `llc -O3`) into native machine code bytes.
    Compiled {
        tool: String,
        opt_level: String,
        object_bytes: Vec<u8>,
    },
    /// No system `clang` / `llc` binary was found on `PATH`.
    NotInstalled,
}

/// Full summary of lowering an `scf`/`memref` [`MlirModule`] through MVS `noalias` + `llvm`
/// dialect + LLVM IR (`.ll`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlvmEmitReport {
    pub noalias_stats: NoAliasStats,
    pub llvm_dialect_mlir: String,
    pub llvm_ir: String,
    pub assume_intrinsics: usize,
    pub bounds_traps: usize,
}

/// Maps an [`MlirType`] to its LLVM 17+ opaque-pointer IR type string
/// (`i1`, `i64`, `float`, `double`, `<16 x float>`, `<vscale x 4 x float>`, `ptr`, ...).
pub fn mlir_ty_to_llvm_ir(ty: &MlirType) -> Cow<'static, str> {
    match ty {
        MlirType::I1 => Cow::Borrowed("i1"),
        MlirType::I8 => Cow::Borrowed("i8"),
        MlirType::I16 => Cow::Borrowed("i16"),
        MlirType::I32 => Cow::Borrowed("i32"),
        MlirType::I64 | MlirType::Index => Cow::Borrowed("i64"),
        MlirType::I128 => Cow::Borrowed("i128"),
        MlirType::F32 => Cow::Borrowed("float"),
        MlirType::F64 => Cow::Borrowed("double"),
        MlirType::Vector {
            lanes,
            scalable,
            elem,
        } => {
            let e = mlir_ty_to_llvm_ir(elem);
            if *scalable {
                Cow::Owned(format!("<vscale x {lanes} x {e}>"))
            } else {
                Cow::Owned(format!("<{lanes} x {e}>"))
            }
        }
        MlirType::TensorDyn(_)
        | MlirType::MemRef0D(_)
        | MlirType::MemRefDyn(_)
        | MlirType::AvocetObj
        | MlirType::AvocetStr
        | MlirType::AvocetList
        | MlirType::AvocetReuseToken
        | MlirType::AvocetTaskHandle
        | MlirType::AvocetPtr => Cow::Borrowed("ptr"),
    }
}

fn llvm_align_for_ty(ty: &MlirType) -> usize {
    match ty {
        MlirType::I1 | MlirType::I8 => 1,
        MlirType::I16 => 2,
        MlirType::I32 | MlirType::F32 => 4,
        MlirType::Vector { elem, .. } => llvm_align_for_ty(elem),
        // The shared Avocet layout places wide IDs on an 8-byte boundary. LLVM permits
        // under-aligned i128 memory operations, so keep this consistent with record offsets.
        MlirType::I128 => 8,
        _ => 8,
    }
}

pub(crate) fn llvm_size_for_ty(ty: &MlirType) -> usize {
    match ty {
        MlirType::I1 | MlirType::I8 => 1,
        MlirType::I16 => 2,
        MlirType::I32 | MlirType::F32 => 4,
        MlirType::I64 | MlirType::Index | MlirType::F64 => 8,
        MlirType::I128 => 16,
        MlirType::Vector { lanes, elem, .. } => lanes.saturating_mul(llvm_size_for_ty(elem)),
        _ => 8,
    }
}

/// The LLVM type of a Cranelift `i128` (an arena `Id`) argument or result (Week 97). With
/// LLVM ABI extensions Cranelift passes it on Windows x64 as two consecutive words, where
/// LLVM's own `i128` goes by reference and returns in `xmm0`; elsewhere LLVM's `i128`
/// follows the rules Cranelift does (a SysV register pair or the stack, an AArch64 even
/// register pair except on Apple targets).
pub(crate) fn clif_i128_ty() -> &'static str {
    if host_llvm_triple() == "x86_64-pc-windows-msvc" {
        "{ i64, i64 }"
    } else {
        "i128"
    }
}

pub(crate) fn llvm_abi_ty(ty: &MlirType) -> Cow<'static, str> {
    if *ty == MlirType::I128 {
        Cow::Borrowed("{ i64, i64 }")
    } else {
        mlir_ty_to_llvm_ir(ty)
    }
}

pub(crate) fn emit_abi_unpack_i128(out: &mut String, result: &str, pair: &str) {
    let _ = writeln!(
        out,
        "  %{}.lo = extractvalue {{ i64, i64 }} {pair}, 0",
        result.trim_start_matches('%')
    );
    let _ = writeln!(
        out,
        "  %{}.hi = extractvalue {{ i64, i64 }} {pair}, 1",
        result.trim_start_matches('%')
    );
    let _ = writeln!(
        out,
        "  %{}.lo.wide = zext i64 %{}.lo to i128",
        result.trim_start_matches('%'),
        result.trim_start_matches('%')
    );
    let _ = writeln!(
        out,
        "  %{}.hi.wide = zext i64 %{}.hi to i128",
        result.trim_start_matches('%'),
        result.trim_start_matches('%')
    );
    let _ = writeln!(
        out,
        "  %{}.hi.shifted = shl i128 %{}.hi.wide, 64",
        result.trim_start_matches('%'),
        result.trim_start_matches('%')
    );
    let _ = writeln!(
        out,
        "  {result} = or i128 %{}.lo.wide, %{}.hi.shifted",
        result.trim_start_matches('%'),
        result.trim_start_matches('%')
    );
}

/// Defines `pair`, the `{ i64, i64 }` words of the `i128` `value`. The names of the steps derive
/// from `pair`, which is unique in its function.
pub(crate) fn emit_abi_pack_i128(out: &mut String, pair: &str, value: &str) {
    let lo = format!("{pair}.lo");
    let hi_wide = format!("{pair}.hi.wide");
    let hi = format!("{pair}.hi");
    let first = format!("{pair}.first");
    let _ = writeln!(out, "  {lo} = trunc i128 {value} to i64");
    let _ = writeln!(out, "  {hi_wide} = lshr i128 {value}, 64");
    let _ = writeln!(out, "  {hi} = trunc i128 {hi_wide} to i64");
    let _ = writeln!(
        out,
        "  {first} = insertvalue {{ i64, i64 }} zeroinitializer, i64 {lo}, 0"
    );
    let _ = writeln!(
        out,
        "  {pair} = insertvalue {{ i64, i64 }} {first}, i64 {hi}, 1"
    );
}

fn mlir_ty_to_llvm_dialect_ty(ty: &MlirType) -> Cow<'static, str> {
    match ty {
        MlirType::I1 => Cow::Borrowed("i1"),
        MlirType::I8 => Cow::Borrowed("i8"),
        MlirType::I16 => Cow::Borrowed("i16"),
        MlirType::I32 => Cow::Borrowed("i32"),
        MlirType::I64 | MlirType::Index => Cow::Borrowed("i64"),
        MlirType::I128 => Cow::Borrowed("i128"),
        MlirType::F32 => Cow::Borrowed("f32"),
        MlirType::F64 => Cow::Borrowed("f64"),
        MlirType::Vector { .. } => Cow::Owned(format!("{ty}")),
        _ => Cow::Borrowed("!llvm.ptr"),
    }
}

/// Formats the LLVM intrinsic vector suffix (e.g. `v16f32`, `nxv4f32`, `v4f64`, `nxv2i64`).
fn llvm_vec_intrinsic_suffix(vec_ty: &MlirType) -> String {
    match vec_ty {
        MlirType::Vector {
            lanes,
            scalable,
            elem,
        } => {
            let prefix = if *scalable { "nxv" } else { "v" };
            let esuf = match elem.as_ref() {
                MlirType::F32 => "f32",
                MlirType::F64 => "f64",
                MlirType::I8 => "i8",
                MlirType::I16 => "i16",
                MlirType::I32 => "i32",
                _ => "i64",
            };
            format!("{prefix}{lanes}{esuf}")
        }
        MlirType::F32 => "f32".to_string(),
        MlirType::F64 => "f64".to_string(),
        _ => "i64".to_string(),
    }
}

/// Applies MVS `noalias` attributes and emits BOTH MLIR `llvm` dialect IR and textual LLVM IR
/// (`.ll`) for the host target.
pub fn lower_to_llvm_ir(module: &mut MlirModule) -> Result<LlvmEmitReport, String> {
    lower_to_llvm_ir_for_target(module, host_llvm_triple(), None)
}

/// Applies MVS `noalias` attributes and emits BOTH MLIR `llvm` dialect IR and textual LLVM IR
/// (`.ll`) targeting an explicit LLVM triple and optional data layout (Week 39 cross-compilation).
pub fn lower_to_llvm_ir_for_target(
    module: &mut MlirModule,
    target_triple: &str,
    data_layout: Option<&str>,
) -> Result<LlvmEmitReport, String> {
    let noalias_stats = apply_mvs_noalias_attributes(module);
    let llvm_dialect_mlir = emit_llvm_dialect_mlir(module);
    let (llvm_ir, assume_intrinsics, bounds_traps) =
        emit_llvm_ir_for_target(module, target_triple, data_layout);
    verify_llvm_ir(&llvm_ir)?;
    Ok(LlvmEmitReport {
        noalias_stats,
        llvm_dialect_mlir,
        llvm_ir,
        assume_intrinsics,
        bounds_traps,
    })
}

/// Emits MLIR `llvm` dialect textual IR (`llvm.func` with `{llvm.noalias}` / `{llvm.readonly}`).
pub fn emit_llvm_dialect_mlir(module: &MlirModule) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "module {} {{", format_mlir_sym(&module.name));
    let _ = writeln!(out, "  llvm.func @avocet_alloc(i64, i64) -> !llvm.ptr");
    let _ = writeln!(out, "  llvm.func @avocet_dup(!llvm.ptr)");
    let _ = writeln!(out, "  llvm.func @avocet_drop(!llvm.ptr, i64, i64) -> i1");
    let _ = writeln!(
        out,
        "  llvm.func @avocet_drop_reuse(!llvm.ptr) -> !llvm.ptr"
    );
    let _ = writeln!(
        out,
        "  llvm.func @avocet_alloc_at(!llvm.ptr, i64, i64) -> !llvm.ptr"
    );
    let _ = writeln!(out, "  llvm.func @avocet_promote_atomic(!llvm.ptr)");
    let _ = writeln!(out, "  llvm.func @avocet_list_len(!llvm.ptr) -> i64");
    let _ = writeln!(out, "  llvm.func @avocet_par_alloc_list(i64) -> !llvm.ptr");
    let _ = writeln!(
        out,
        "  llvm.func @avocet_par_alloc_list_layout(i64, i64) -> !llvm.ptr"
    );
    let _ = writeln!(out, "  llvm.func @avocet_list_data(!llvm.ptr) -> !llvm.ptr");
    let _ = writeln!(out, "  llvm.func @avocet_aot_trap(i64)");
    let _ = writeln!(
        out,
        "  llvm.func @avocet_trap_list_bounds(i64, i64, i32, i32)"
    );
    let _ = writeln!(
        out,
        "  llvm.func @avocet_cow_record(!llvm.ptr, i64, i64) -> !llvm.ptr"
    );
    let _ = writeln!(
        out,
        "  llvm.func @avocet_cow_bytes(!llvm.ptr, i64, i64) -> !llvm.ptr"
    );
    let _ = writeln!(
        out,
        "  llvm.func @avocet_cow_layout(!llvm.ptr, i64, i64, !llvm.ptr, i64) -> !llvm.ptr"
    );
    let _ = writeln!(
        out,
        "  llvm.func @avocet_cow_list(!llvm.ptr, i64) -> !llvm.ptr"
    );

    let mut cow_tables = CowTables::new();
    for func in &module.functions {
        out.push('\n');
        let linkage = if func.is_private { "internal " } else { "" };
        let _ = write!(out, "  llvm.func {linkage}{}(", format_mlir_sym(&func.name));
        for (i, p) in func.params.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let pty = if param_ownership(p) == "mut" {
                Cow::Borrowed("!llvm.ptr")
            } else {
                mlir_ty_to_llvm_dialect_ty(&p.ty)
            };
            let _ = write!(out, "{}: {pty}", p.value);
            let mut pattrs = Vec::new();
            if param_has_bool_attr(p, "llvm.noalias") {
                pattrs.push("llvm.noalias");
            }
            if param_has_bool_attr(p, "llvm.readonly") {
                pattrs.push("llvm.readonly");
            }
            if !pattrs.is_empty() {
                let _ = write!(out, " {{{}}}", pattrs.join(", "));
            }
        }
        out.push(')');
        if let Some(ret) = &func.return_ty {
            let _ = write!(out, " -> {}", mlir_ty_to_llvm_dialect_ty(ret));
        }
        out.push_str(" {\n");
        let mut lbl_counter = 0usize;
        for (bb_idx, bb) in func.blocks.iter().enumerate() {
            if bb_idx > 0 {
                let _ = writeln!(out, "  ^{}:", bb.label);
            }
            emit_llvm_dialect_ops(&mut out, &bb.ops, &mut lbl_counter, &mut cow_tables);
            match &bb.terminator {
                MlirTerminator::Br { target } => {
                    let _ = writeln!(out, "    llvm.br ^{target}");
                }
                MlirTerminator::CondBr {
                    cond,
                    then_target,
                    else_target,
                } => {
                    let _ = writeln!(
                        out,
                        "    llvm.cond_br {cond}, ^{then_target}, ^{else_target}"
                    );
                }
                MlirTerminator::Return {
                    value: Some((v, ty)),
                } => {
                    let _ = writeln!(
                        out,
                        "    llvm.return {v} : {}",
                        mlir_ty_to_llvm_dialect_ty(ty)
                    );
                }
                MlirTerminator::Return { value: None } => {
                    out.push_str("    llvm.return\n");
                }
            }
        }
        out.push_str("  }\n");
    }
    // A symbol may be defined after its uses.
    for (offsets, symbol) in &cow_tables {
        let count = offsets.len();
        let values: Vec<String> = offsets.iter().map(u64::to_string).collect();
        let _ = writeln!(
            out,
            "  llvm.mlir.global private constant {symbol}(dense<[{}]> : tensor<{count}xi64>) : !llvm.array<{count} x i64>",
            values.join(", ")
        );
    }
    out.push_str("}\n");
    out
}

fn emit_llvm_dialect_ops(
    out: &mut String,
    ops: &[MlirOp],
    lbl_counter: &mut usize,
    cow_tables: &mut CowTables,
) {
    for op in ops {
        match op {
            MlirOp::ConstInt { result, value, ty } => {
                let _ = writeln!(
                    out,
                    "    {result} = llvm.mlir.constant({value} : {}) : {}",
                    mlir_ty_to_llvm_dialect_ty(ty),
                    mlir_ty_to_llvm_dialect_ty(ty)
                );
            }
            MlirOp::ConstIndex { result, value } => {
                let _ = writeln!(
                    out,
                    "    {result} = llvm.mlir.constant({value} : i64) : i64"
                );
            }
            MlirOp::ConstFloat { result, raw, ty } => {
                let l_ty = mlir_ty_to_llvm_dialect_ty(ty);
                let _ = writeln!(
                    out,
                    "    {result} = llvm.mlir.constant({raw} : {l_ty}) : {l_ty}"
                );
            }
            MlirOp::ConstBool { result, value } => {
                let _ = writeln!(out, "    {result} = llvm.mlir.constant({value}) : i1");
            }
            MlirOp::IndexCast { result, value, .. } => {
                let _ = writeln!(out, "    {result} = llvm.bitcast {value} : i64 to i64");
            }
            MlirOp::ArithIntBin {
                result,
                op,
                lhs,
                rhs,
                ty,
            } => {
                let l_op = match op {
                    ArithIntBinOp::AddI => "llvm.add",
                    ArithIntBinOp::SubI => "llvm.sub",
                    ArithIntBinOp::MulI => "llvm.mul",
                    ArithIntBinOp::DivSI => "llvm.sdiv",
                    ArithIntBinOp::RemSI => "llvm.srem",
                    ArithIntBinOp::AndI => "llvm.and",
                    ArithIntBinOp::OrI => "llvm.or",
                    ArithIntBinOp::XorI => "llvm.xor",
                    ArithIntBinOp::ShlI => "llvm.shl",
                    ArithIntBinOp::ShRSI => "llvm.ashr",
                    ArithIntBinOp::ShRUI => "llvm.lshr",
                };
                let _ = writeln!(
                    out,
                    "    {result} = {l_op} {lhs}, {rhs} : {}",
                    mlir_ty_to_llvm_dialect_ty(ty)
                );
            }
            MlirOp::ArithFloatBin {
                result,
                op,
                lhs,
                rhs,
                ty,
            } => {
                let l_op = match op {
                    ArithFloatBinOp::AddF => "llvm.fadd",
                    ArithFloatBinOp::SubF => "llvm.fsub",
                    ArithFloatBinOp::MulF => "llvm.fmul",
                    ArithFloatBinOp::DivF => "llvm.fdiv",
                };
                let _ = writeln!(
                    out,
                    "    {result} = {l_op} {lhs}, {rhs} : {}",
                    mlir_ty_to_llvm_dialect_ty(ty)
                );
            }
            MlirOp::CmpI {
                result,
                pred,
                lhs,
                rhs,
                ty,
            } => {
                let _ = writeln!(
                    out,
                    "    {result} = llvm.icmp \"{pred}\" {lhs}, {rhs} : {}",
                    mlir_ty_to_llvm_dialect_ty(ty)
                );
            }
            MlirOp::CmpF {
                result,
                pred,
                lhs,
                rhs,
                ty,
            } => {
                let _ = writeln!(
                    out,
                    "    {result} = llvm.fcmp \"{pred}\" {lhs}, {rhs} : {}",
                    mlir_ty_to_llvm_dialect_ty(ty)
                );
            }
            MlirOp::MemRefAlloca { result, elem_ty } => {
                let c1 = format!("c1_{}", *lbl_counter);
                *lbl_counter += 1;
                let _ = writeln!(out, "    %{c1} = llvm.mlir.constant(1 : i64) : i64");
                let _ = writeln!(
                    out,
                    "    {result} = llvm.alloca %{c1} x {} : (i64) -> !llvm.ptr",
                    mlir_ty_to_llvm_dialect_ty(elem_ty)
                );
            }
            MlirOp::MemRefAlloc {
                result,
                size,
                elem_ty,
            } => {
                if *elem_ty == MlirType::I64 {
                    let _ = writeln!(
                        out,
                        "    {result} = llvm.call @avocet_par_alloc_list({size}) : (i64) -> !llvm.ptr"
                    );
                } else {
                    let stride = llvm_size_for_ty(elem_ty)
                        .max(llvm_align_for_ty(elem_ty))
                        .max(1);
                    let _ = writeln!(
                        out,
                        "    {result} = llvm.call @avocet_par_alloc_list_layout({size}, {stride}) : (i64, i64) -> !llvm.ptr"
                    );
                }
            }
            MlirOp::MemRefDim { result, memref, .. } => {
                let _ = writeln!(
                    out,
                    "    {result} = llvm.call @avocet_list_len({memref}) : (!llvm.ptr) -> i64"
                );
            }
            MlirOp::MemRefLoad {
                result,
                memref,
                indices,
                elem_ty,
                ..
            } => {
                let l_elem = mlir_ty_to_llvm_dialect_ty(elem_ty);
                if let Some(idx) = indices.first() {
                    let gep = format!("gep_{}", *lbl_counter);
                    *lbl_counter += 1;
                    let _ = writeln!(
                        out,
                        "    %{gep} = llvm.getelementptr inbounds {memref}[{idx}] : (!llvm.ptr, i64) -> !llvm.ptr, {l_elem}"
                    );
                    let _ = writeln!(
                        out,
                        "    {result} = llvm.load %{gep} : !llvm.ptr -> {l_elem}"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "    {result} = llvm.load {memref} : !llvm.ptr -> {l_elem}"
                    );
                }
            }
            MlirOp::MemRefStore {
                value,
                memref,
                indices,
                elem_ty,
                ..
            } => {
                let l_elem = mlir_ty_to_llvm_dialect_ty(elem_ty);
                if let Some(idx) = indices.first() {
                    let gep = format!("gep_{}", *lbl_counter);
                    *lbl_counter += 1;
                    let _ = writeln!(
                        out,
                        "    %{gep} = llvm.getelementptr inbounds {memref}[{idx}] : (!llvm.ptr, i64) -> !llvm.ptr, {l_elem}"
                    );
                    let _ = writeln!(out, "    llvm.store {value}, %{gep} : {l_elem}, !llvm.ptr");
                } else {
                    let _ = writeln!(
                        out,
                        "    llvm.store {value}, {memref} : {l_elem}, !llvm.ptr"
                    );
                }
            }
            MlirOp::AvocetAssume { cond, .. } => {
                let _ = writeln!(out, "    \"llvm.intr.assume\"({cond}) : (i1) -> ()");
            }
            MlirOp::AvocetAssert { cond, .. } => {
                let _ = writeln!(out, "    \"avocet.assert\"({cond}) : (i1) -> ()");
            }
            MlirOp::AvocetDup { value, .. } => {
                let _ = writeln!(
                    out,
                    "    llvm.call @avocet_dup({value}) : (!llvm.ptr) -> ()"
                );
            }
            MlirOp::AvocetDrop { value, .. } => {
                let csz = format!("sz_{}", *lbl_counter);
                let cal = format!("al_{}", *lbl_counter);
                let drop_r = format!("dr_{}", *lbl_counter);
                *lbl_counter += 1;
                let _ = writeln!(out, "    %{csz} = llvm.mlir.constant(16 : i64) : i64");
                let _ = writeln!(out, "    %{cal} = llvm.mlir.constant(8 : i64) : i64");
                let _ = writeln!(
                    out,
                    "    %{drop_r} = llvm.call @avocet_drop({value}, %{csz}, %{cal}) : (!llvm.ptr, i64, i64) -> i1"
                );
            }
            MlirOp::AvocetDropReuse { result, value, .. } => {
                let _ = writeln!(
                    out,
                    "    {result} = llvm.call @avocet_drop_reuse({value}) : (!llvm.ptr) -> !llvm.ptr"
                );
            }
            MlirOp::AvocetAllocAt { result, token, .. } => {
                let csz = format!("sz_{}", *lbl_counter);
                let cal = format!("al_{}", *lbl_counter);
                *lbl_counter += 1;
                let _ = writeln!(out, "    %{csz} = llvm.mlir.constant(16 : i64) : i64");
                let _ = writeln!(out, "    %{cal} = llvm.mlir.constant(8 : i64) : i64");
                let tok = match token {
                    Some(t) => t.to_string(),
                    None => {
                        let null_v = format!("null_{}", *lbl_counter);
                        *lbl_counter += 1;
                        let _ = writeln!(out, "    %{null_v} = llvm.mlir.zero : !llvm.ptr");
                        format!("%{null_v}")
                    }
                };
                let _ = writeln!(
                    out,
                    "    {result} = llvm.call @avocet_alloc_at({tok}, %{csz}, %{cal}) : (!llvm.ptr, i64, i64) -> !llvm.ptr"
                );
            }
            MlirOp::AvocetPromoteAtomic { value, .. } => {
                let _ = writeln!(
                    out,
                    "    llvm.call @avocet_promote_atomic({value}) : (!llvm.ptr) -> ()"
                );
            }
            MlirOp::ScfIf {
                cond,
                then_ops,
                else_ops,
            } => {
                let id = *lbl_counter;
                *lbl_counter += 1;
                let _ = writeln!(out, "    llvm.cond_br {cond}, ^if_then_{id}, ^if_else_{id}");
                let _ = writeln!(out, "  ^if_then_{id}:");
                emit_llvm_dialect_ops(out, then_ops, lbl_counter, cow_tables);
                let _ = writeln!(out, "    llvm.br ^if_end_{id}");
                let _ = writeln!(out, "  ^if_else_{id}:");
                emit_llvm_dialect_ops(out, else_ops, lbl_counter, cow_tables);
                let _ = writeln!(out, "    llvm.br ^if_end_{id}");
                let _ = writeln!(out, "  ^if_end_{id}:");
            }
            MlirOp::ScfFor {
                iv,
                lower,
                upper,
                step,
                body_ops,
                ..
            } => {
                let id = *lbl_counter;
                *lbl_counter += 1;
                let _ = writeln!(out, "    llvm.br ^for_hdr_{id}({lower} : i64)");
                let _ = writeln!(out, "  ^for_hdr_{id}({iv}: i64):");
                let _ = writeln!(
                    out,
                    "    %for_cmp_{id} = llvm.icmp \"slt\" {iv}, {upper} : i64"
                );
                let _ = writeln!(
                    out,
                    "    llvm.cond_br %for_cmp_{id}, ^for_body_{id}, ^for_exit_{id}"
                );
                let _ = writeln!(out, "  ^for_body_{id}:");
                emit_llvm_dialect_ops(out, body_ops, lbl_counter, cow_tables);
                let _ = writeln!(out, "    %for_next_{id} = llvm.add {iv}, {step} : i64");
                let _ = writeln!(out, "    llvm.br ^for_hdr_{id}(%for_next_{id} : i64)");
                let _ = writeln!(out, "  ^for_exit_{id}:");
            }
            MlirOp::AffineFor {
                iv,
                lower,
                upper,
                step,
                body_ops,
                ..
            } => {
                let id = *lbl_counter;
                *lbl_counter += 1;
                let _ = writeln!(
                    out,
                    "    %aff_step_{id} = llvm.mlir.constant({step} : i64) : i64"
                );
                let _ = writeln!(out, "    llvm.br ^aff_hdr_{id}({lower} : i64)");
                let _ = writeln!(out, "  ^aff_hdr_{id}({iv}: i64):");
                let _ = writeln!(
                    out,
                    "    %aff_cmp_{id} = llvm.icmp \"slt\" {iv}, {upper} : i64"
                );
                let _ = writeln!(
                    out,
                    "    llvm.cond_br %aff_cmp_{id}, ^aff_body_{id}, ^aff_exit_{id}"
                );
                let _ = writeln!(out, "  ^aff_body_{id}:");
                emit_llvm_dialect_ops(out, body_ops, lbl_counter, cow_tables);
                let _ = writeln!(
                    out,
                    "    %aff_next_{id} = llvm.add {iv}, %aff_step_{id} : i64"
                );
                let _ = writeln!(out, "    llvm.br ^aff_hdr_{id}(%aff_next_{id} : i64)");
                let _ = writeln!(out, "  ^aff_exit_{id}:");
            }
            MlirOp::VectorBroadcast {
                result,
                scalar,
                scalar_ty,
                vec_ty,
            } => {
                let _ = writeln!(
                    out,
                    "    {result} = vector.broadcast {scalar} : {} to {vec_ty}",
                    mlir_ty_to_llvm_dialect_ty(scalar_ty)
                );
            }
            MlirOp::VectorLoad {
                result,
                memref,
                indices,
                vec_ty,
                ..
            } => {
                let elem_d = vec_ty
                    .element_type()
                    .map(mlir_ty_to_llvm_dialect_ty)
                    .unwrap_or(Cow::Borrowed("f32"));
                let gep = format!("vgep_{}", *lbl_counter);
                *lbl_counter += 1;
                if let Some(idx) = indices.first() {
                    let _ = writeln!(
                        out,
                        "    %{gep} = llvm.getelementptr inbounds {memref}[{idx}] : (!llvm.ptr, i64) -> !llvm.ptr, {elem_d}"
                    );
                    let _ = writeln!(
                        out,
                        "    {result} = llvm.load %{gep} : !llvm.ptr -> {vec_ty}"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "    {result} = llvm.load {memref} : !llvm.ptr -> {vec_ty}"
                    );
                }
            }
            MlirOp::VectorStore {
                value,
                memref,
                indices,
                vec_ty,
                ..
            } => {
                let elem_d = vec_ty
                    .element_type()
                    .map(mlir_ty_to_llvm_dialect_ty)
                    .unwrap_or(Cow::Borrowed("f32"));
                let gep = format!("vgep_{}", *lbl_counter);
                *lbl_counter += 1;
                if let Some(idx) = indices.first() {
                    let _ = writeln!(
                        out,
                        "    %{gep} = llvm.getelementptr inbounds {memref}[{idx}] : (!llvm.ptr, i64) -> !llvm.ptr, {elem_d}"
                    );
                    let _ = writeln!(out, "    llvm.store {value}, %{gep} : {vec_ty}, !llvm.ptr");
                } else {
                    let _ = writeln!(
                        out,
                        "    llvm.store {value}, {memref} : {vec_ty}, !llvm.ptr"
                    );
                }
            }
            MlirOp::VectorFma {
                result,
                lhs,
                rhs,
                acc,
                vec_ty,
            } => {
                let _ = writeln!(
                    out,
                    "    {result} = \"llvm.intr.fma\"({lhs}, {rhs}, {acc}) : ({vec_ty}, {vec_ty}, {vec_ty}) -> {vec_ty}"
                );
            }
            MlirOp::VectorReduction {
                result,
                kind,
                vector,
                vec_ty,
                elem_ty,
            } => {
                let _ = writeln!(
                    out,
                    "    {result} = vector.reduction <{kind}>, {vector} : {vec_ty} into {}",
                    mlir_ty_to_llvm_dialect_ty(elem_ty)
                );
            }
            MlirOp::VectorVscale { result } => {
                let _ = writeln!(out, "    {result} = llvm.intr.vscale() : i64");
            }
            MlirOp::AvocetGeneric {
                op_name,
                result,
                operands,
                attrs,
            } => {
                if op_name == "avocet.make_unique"
                    && let (Some((res, rty)), Some((val, _))) = (result, operands.first())
                    && mlir_ty_to_llvm_dialect_ty(rty) == "!llvm.ptr"
                {
                    if let Some(symbol) = descriptor_cow_symbol(attrs) {
                        let id = *lbl_counter;
                        *lbl_counter += 1;
                        let one = format!("%cow_one_{id}");
                        let slot = format!("%cow_slot_{id}");
                        let status = format!("%cow_status_{id}");
                        let _ = writeln!(out, "    {one} = llvm.mlir.constant(1 : i64) : i64");
                        let _ = writeln!(
                            out,
                            "    {slot} = llvm.alloca {one} x !llvm.ptr {{alignment = 8 : i64}} : (i64) -> !llvm.ptr"
                        );
                        let _ = writeln!(
                            out,
                            "    {status} = llvm.call @{symbol}({val}, {slot}) : (!llvm.ptr, !llvm.ptr) -> i32"
                        );
                        let _ = writeln!(
                            out,
                            "    {res} = llvm.load {slot} {{alignment = 8 : i64}} : !llvm.ptr -> !llvm.ptr"
                        );
                    } else {
                        let call = CowCall::new(attrs);
                        let mut operands = vec![val.to_string()];
                        for arg in &call.args {
                            let c = format!("%cow_{}", *lbl_counter);
                            *lbl_counter += 1;
                            let definition = match arg {
                                CowArg::Int(n) => format!("llvm.mlir.constant({n} : i64) : i64"),
                                CowArg::Offsets(offsets) => format!(
                                    "llvm.mlir.addressof {} : !llvm.ptr",
                                    cow_table(cow_tables, offsets).0
                                ),
                            };
                            let _ = writeln!(out, "    {c} = {definition}");
                            operands.push(c);
                        }
                        let _ = writeln!(
                            out,
                            "    {res} = llvm.call @{}({}) : ({}) -> !llvm.ptr",
                            call.symbol,
                            operands.join(", "),
                            call.param_tys("!llvm.ptr").join(", ")
                        );
                    }
                } else if op_name == "avocet.bounds_trap" && operands.len() == 2 {
                    let id = *lbl_counter;
                    *lbl_counter += 1;
                    for key in ["line", "col"] {
                        let n = generic_int_attr(attrs, key);
                        let _ = writeln!(
                            out,
                            "    %bc_{key}_{id} = llvm.mlir.constant({n} : i32) : i32"
                        );
                    }
                    let _ = writeln!(
                        out,
                        "    llvm.call @avocet_trap_list_bounds({}, {}, %bc_line_{id}, %bc_col_{id}) : (i64, i64, i32, i32) -> ()",
                        operands[0].0, operands[1].0
                    );
                } else if op_name == "avocet.bounds_trap" {
                    let c = format!("trap_id_{}", *lbl_counter);
                    *lbl_counter += 1;
                    let _ = writeln!(out, "    %{c} = llvm.mlir.constant(9001 : i64) : i64");
                    let _ = writeln!(out, "    llvm.call @avocet_aot_trap(%{c}) : (i64) -> ()");
                } else if let Some((res, rty)) = result {
                    let l_ty = mlir_ty_to_llvm_dialect_ty(rty);
                    let _ = writeln!(out, "    {res} = llvm.mlir.zero : {l_ty}");
                }
            }
            _ => {}
        }
    }
}

/// The copy-on-write function of a container that clones its values through a descriptor:
/// `fn(owned, out) -> status`.
fn descriptor_cow_symbol(attrs: &[(String, crate::MlirAttr)]) -> Option<&'static str> {
    match string_attr(attrs, "kind") {
        Some("map") => Some("avocet_map_cow_owned_v1"),
        Some("pool") => Some("avocet_arena_cow_owned_v1"),
        _ => None,
    }
}

/// The constant tables of heap field offsets that `avocet_cow_layout` calls name, by content.
type CowTables = BTreeMap<Vec<u64>, String>;

/// The symbol of the table of `offsets`, and whether this call added it.
fn cow_table(tables: &mut CowTables, offsets: &[u64]) -> (String, bool) {
    if let Some(symbol) = tables.get(offsets) {
        return (symbol.clone(), false);
    }
    let symbol = format!("@avocet.cow.offsets.{}", tables.len());
    tables.insert(offsets.to_vec(), symbol.clone());
    (symbol, true)
}

/// An argument of a copy-on-write runtime function after the object.
enum CowArg {
    Int(i64),
    /// The address of a constant table of `i64` byte offsets.
    Offsets(Vec<u64>),
}

/// The runtime function that `avocet.make_unique` calls for its layout attributes, with the
/// arguments that follow the object. Maps and pools use the status ABI of
/// [`descriptor_cow_symbol`].
struct CowCall {
    symbol: &'static str,
    args: Vec<CowArg>,
}

impl CowCall {
    fn new(attrs: &[(String, MlirAttr)]) -> Self {
        let attr = |name: &str| attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v);
        let int = |name: &str| CowArg::Int(generic_int_attr(attrs, name));
        if string_attr(attrs, "kind") == Some("list") {
            return Self {
                symbol: "avocet_cow_list",
                args: vec![CowArg::Int(i64::from(bool_attr(attrs, "elem_rc")))],
            };
        }
        // A record without heap fields, copied by its size (Week 97).
        if attr("cow_bytes").is_some() {
            return Self {
                symbol: "avocet_cow_bytes",
                args: vec![int("size"), int("align")],
            };
        }
        // A record or tuple whose heap fields a mask of 64 words cannot name.
        if attr("cow_words").is_none()
            && let Some(MlirAttr::StrArray(offsets)) = attr("rc_offsets")
        {
            let offsets: Vec<u64> = offsets
                .iter()
                .map(|offset| offset.parse().expect("'rc_offsets' holds byte offsets"))
                .collect();
            let count = CowArg::Int(offsets.len() as i64);
            return Self {
                symbol: "avocet_cow_layout",
                args: vec![int("size"), int("align"), CowArg::Offsets(offsets), count],
            };
        }
        // A record or tuple in its native layout of words (Week 97).
        Self {
            symbol: "avocet_cow_record",
            args: vec![int("cow_words"), int("cow_mask")],
        }
    }

    /// The parameter types, where `ptr` is the pointer type of the emitted dialect.
    fn param_tys(&self, ptr: &'static str) -> Vec<&'static str> {
        std::iter::once(ptr)
            .chain(self.args.iter().map(|arg| match arg {
                CowArg::Int(_) => "i64",
                CowArg::Offsets(_) => ptr,
            }))
            .collect()
    }
}

pub(crate) fn string_attr<'a>(attrs: &'a [(String, MlirAttr)], key: &str) -> Option<&'a str> {
    attrs.iter().find_map(|(name, attr)| match attr {
        MlirAttr::Str(value) if name == key => Some(value.as_str()),
        _ => None,
    })
}

pub(crate) fn bool_attr(attrs: &[(String, MlirAttr)], key: &str) -> bool {
    attrs
        .iter()
        .any(|(name, attr)| name == key && matches!(attr, MlirAttr::Bool(true)))
}

pub(crate) fn type_attr<'a>(attrs: &'a [(String, MlirAttr)], key: &str) -> Option<&'a MlirType> {
    attrs.iter().find_map(|(name, attr)| match attr {
        MlirAttr::Type(ty) if name == key => Some(ty),
        _ => None,
    })
}

enum LlvmMapReadMode {
    Index,
    Optional {
        runtime_fn: &'static str,
        value_signed: bool,
        niche_optional: bool,
    },
}

pub(crate) fn builtin_name(attrs: &[(String, MlirAttr)]) -> Option<&str> {
    string_attr(attrs, "callee")
}

/// The runtime function of a built-in `str` method, the LLVM types of its arguments after the
/// receiver, and its result (`i64`, `bool` returned as a word, a fresh `ptr` string, or a
/// fresh `list` of fresh strings), as Cranelift's native path calls them.
pub(crate) fn str_method_sig(
    method: &str,
) -> Option<(&'static str, &'static [&'static str], &'static str)> {
    Some(match method {
        "len" => ("avocet_str_len", &[], "i64"),
        "contains" => ("avocet_str_contains", &["ptr"], "bool"),
        "starts_with" => ("avocet_str_starts_with", &["ptr"], "bool"),
        "ends_with" => ("avocet_str_ends_with", &["ptr"], "bool"),
        "compare" => ("avocet_str_cmp", &["ptr"], "i64"),
        "trim" => ("avocet_str_trim", &[], "ptr"),
        "trim_start" => ("avocet_str_trim_start", &[], "ptr"),
        "trim_end" => ("avocet_str_trim_end", &[], "ptr"),
        "to_upper" => ("avocet_str_to_upper", &[], "ptr"),
        "to_lower" => ("avocet_str_to_lower", &[], "ptr"),
        "replace" => ("avocet_str_replace", &["ptr", "ptr"], "ptr"),
        "repeat" => ("avocet_str_repeat", &["i64"], "ptr"),
        "slice" => ("avocet_str_slice", &["i64", "i64"], "ptr"),
        "pad_left" => ("avocet_str_pad_left", &["i64", "ptr"], "ptr"),
        "pad_right" => ("avocet_str_pad_right", &["i64", "ptr"], "ptr"),
        "chars" => ("avocet_str_chars", &[], "list"),
        "split" => ("avocet_str_split", &["ptr"], "list"),
        "lines" => ("avocet_str_lines", &[], "list"),
        "__find" => ("avocet_str_find", &["ptr"], "i64"),
        "__is_int" => ("avocet_str_is_int", &[], "bool"),
        "__to_int" => ("avocet_str_to_int", &[], "i64"),
        "__is_float" => ("avocet_str_is_float", &[], "bool"),
        "__to_float" => ("avocet_str_to_float", &[], "double"),
        "__fmt" => ("avocet_fmt_str", &["ptr"], "ptr"),
        _ => return None,
    })
}

/// `AotTrapKind::DivisionByZero.with_id(0)`: `E3020` without a source location.
const DIVISION_BY_ZERO_TRAP: i64 = 3020 << 32;
/// `AotTrapKind::IntegerOverflow.with_id(0)`: `E3021` without a source location.
const INTEGER_OVERFLOW_TRAP: i64 = 3021 << 32;
/// `AotTrapKind::Invariant`: `E3014`, a struct invariant that does not hold.
const INVARIANT_TRAP: i64 = 3014 << 32;

/// Runtime trap code of an unmet `requires` (`E3012`), as `AotTrapKind::Precondition`.
const PRECONDITION_TRAP: i64 = 3012 << 32;
const POSTCONDITION_TRAP: i64 = 3013 << 32;

pub(crate) fn numeric_cast_target(attrs: &[(String, MlirAttr)]) -> Option<avocet_hir::Ty> {
    use avocet_hir::Ty;
    let unsigned = attrs
        .iter()
        .any(|(k, v)| k == "unsigned" && *v == MlirAttr::Bool(true));
    let target = attrs.iter().find_map(|(k, v)| match (k.as_str(), v) {
        ("target", MlirAttr::Type(ty)) => Some(ty),
        _ => None,
    })?;
    Some(match (target, unsigned) {
        (MlirType::I8, false) => Ty::I8,
        (MlirType::I8, true) => Ty::U8,
        (MlirType::I16, false) => Ty::I16,
        (MlirType::I16, true) => Ty::U16,
        (MlirType::I32, false) => Ty::I32,
        (MlirType::I32, true) => Ty::U32,
        (MlirType::I64, false) => Ty::I64,
        (MlirType::I64, true) => Ty::U64,
        (MlirType::F32, false) => Ty::F32,
        (MlirType::F64, false) => Ty::F64,
        _ => return None,
    })
}

/// The LLVM type of a C scalar with its extension attribute (`signext`, `zeroext` or none),
/// as Cranelift's `clif_c_type` classifies it; `None` for `void` and by-value structs.
fn c_llvm_ty(ct: &avocet_ffi::CType) -> Option<(&'static str, &'static str)> {
    use avocet_ffi::CType;
    Some(match ct {
        CType::Bool
        | CType::Char {
            signed: Some(false),
        } => ("i8", "zeroext"),
        CType::Char { .. } => ("i8", "signext"),
        CType::Int { bits: 8, signed } => ("i8", if *signed { "signext" } else { "zeroext" }),
        CType::Int { bits: 16, signed } => ("i16", if *signed { "signext" } else { "zeroext" }),
        CType::Int { bits: 32, .. } => ("i32", ""),
        CType::Int { .. } => ("i64", ""),
        CType::Float => ("float", ""),
        CType::Double => ("double", ""),
        CType::Ptr { .. } | CType::Fn(_) => ("ptr", ""),
        CType::Unknown(k) if k == "fn_ptr" => ("ptr", ""),
        _ => return None,
    })
}

/// The LLVM type and natural alignment of a C ABI piece.
fn c_piece_ty(scalar: avocet_ffi::avocet_abi::Scalar) -> (&'static str, u64) {
    use avocet_ffi::avocet_abi::Scalar;
    match scalar {
        Scalar::I8 => ("i8", 1),
        Scalar::I16 => ("i16", 2),
        Scalar::I32 => ("i32", 4),
        Scalar::I64 => ("i64", 8),
        Scalar::F32 => ("float", 4),
        Scalar::F64 => ("double", 8),
        Scalar::Ptr => ("ptr", 8),
    }
}

/// The LLVM parameter types of a by-value C struct passed as `class` (Week 96).
fn c_struct_param_types(
    class: &avocet_ffi::avocet_abi::ArgClass,
    record: &avocet_ffi::CRecord,
) -> String {
    use avocet_ffi::avocet_abi::ArgClass;
    match class {
        ArgClass::Expand {
            pad,
            pad_scalar,
            pieces,
        } => std::iter::repeat_n(c_piece_ty(*pad_scalar).0, *pad)
            .chain(pieces.iter().map(|p| c_piece_ty(p.scalar).0))
            .collect::<Vec<_>>()
            .join(", "),
        ArgClass::Memory => format!("ptr byval([{} x i8]) align 8", record.buffer_size()),
        ArgClass::Indirect | ArgClass::Direct(..) => "ptr".into(),
    }
}

/// The LLVM return type of a struct result in registers: the piece, or a literal struct.
fn c_pieces_ret_type(pieces: &[avocet_ffi::avocet_abi::Piece]) -> String {
    match pieces {
        [one] => c_piece_ty(one.scalar).0.to_string(),
        _ => format!(
            "{{ {} }}",
            pieces
                .iter()
                .map(|p| c_piece_ty(p.scalar).0)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// The integer type that copies a field of `size` bytes.
fn int_of_size(size: u64) -> Option<&'static str> {
    Some(match size {
        1 => "i8",
        2 => "i16",
        4 => "i32",
        8 => "i64",
        _ => return None,
    })
}

/// ` signext` after a parameter type, or nothing.
fn c_ext_suffix(ext: &str) -> String {
    if ext.is_empty() {
        String::new()
    } else {
        format!(" {ext}")
    }
}

fn c_signed(ct: &avocet_ffi::CType) -> bool {
    matches!(
        ct,
        avocet_ffi::CType::Int { signed: true, .. }
            | avocet_ffi::CType::Char {
                signed: None | Some(true)
            }
    )
}

/// The adapter of a closure of the function `target` (Week 95), defined by
/// `native_release::native_release_ir`.
pub(crate) fn closure_adapter_symbol(target: &str) -> String {
    format_llvm_sym(&format!("avocet.closure.{target}"))
}

/// The LLVM type of a Cranelift word of a value of MLIR type `ty`.
fn clif_word_ty(ty: &MlirType) -> &'static str {
    match ty {
        MlirType::F64 => "double",
        MlirType::F32 => "float",
        _ => "i64",
    }
}

pub(crate) fn native_user_symbol(name: &str) -> String {
    format_llvm_sym(&format!("avocet_native_{name}"))
}

/// Emits flat, compilable LLVM 17–20 opaque-pointer LLVM IR (`.ll`) with MVS `noalias`
/// parameter attributes, `@llvm.assume`, and `avocet-rt` external runtime declarations.
///
/// Returns `(llvm_ir_text, assume_count, bounds_trap_count)`.
pub fn emit_llvm_ir(module: &MlirModule) -> (String, usize, usize) {
    emit_llvm_ir_for_target(module, host_llvm_triple(), None)
}

/// Emits flat, compilable LLVM 17–20 opaque-pointer LLVM IR (`.ll`) targeting an explicit
/// `target_triple` and optional `data_layout` (`x86_64-*`, `aarch64-*`, `riscv64-*`, `wasm32-*`).
pub fn emit_llvm_ir_for_target(
    module: &MlirModule,
    target_triple: &str,
    data_layout: Option<&str>,
) -> (String, usize, usize) {
    emit_llvm_module(module, target_triple, data_layout, false)
}

/// TBAA tag of a list header field access: length, capacity or element-buffer pointer
/// (RFC-0012). Header bytes are never accessed with [`LIST_ELEM_TBAA`].
const LIST_HEADER_TBAA: &str = ", !tbaa !9001";
/// TBAA tag of a list element-buffer access (RFC-0012).
const LIST_ELEM_TBAA: &str = ", !tbaa !9002";
/// The TBAA nodes the two tags name, emitted once by a module that uses them.
const LIST_TBAA_NODES: &str = "!9000 = !{!\"avocet tbaa\"}\n!9003 = !{!\"list.header\", !9000, i64 0}\n!9004 = !{!\"list.elem\", !9000, i64 0}\n!9001 = !{!9003, !9003, i64 0}\n!9002 = !{!9004, !9004, i64 0}\n";
/// Branch-weight metadata marking the first target as the overwhelming fast path
/// (used for FBIP reuse checks, COW unique fast paths, and non-trapping checks).
const LIKELY_BRANCH_PROF: &str = ", !prof !9010";
/// Branch-weight metadata node named by [`LIKELY_BRANCH_PROF`], emitted once by a module
/// that references it.
const LIKELY_BRANCH_PROF_NODE: &str = "!9010 = !{!\"branch_weights\", i32 2000, i32 1}\n";
/// Branch-weight metadata marking the first target as cold (used for bounds-check traps).
const UNLIKELY_BRANCH_PROF: &str = ", !prof !9011";
/// Branch-weight metadata node named by [`UNLIKELY_BRANCH_PROF`], emitted once by a module
/// that references it.
const UNLIKELY_BRANCH_PROF_NODE: &str = "!9011 = !{!\"branch_weights\", i32 1, i32 2000}\n";
/// Common LLVM declaration for the cold `noreturn` AOT trap runtime entry point.
const DECL_AOT_TRAP: &str = "declare void @avocet_aot_trap(i64) noreturn cold";

pub(crate) fn emit_llvm_module(
    module: &MlirModule,
    target_triple: &str,
    data_layout: Option<&str>,
    executable: bool,
) -> (String, usize, usize) {
    let mut emitter = LlvmIrEmitter::new(module);
    emitter.executable = executable;
    emitter.c_abi = avocet_ffi::avocet_abi::Target::from_triple(target_triple);
    let body = emitter.emit_module(module);
    let mut full = String::new();
    let _ = writeln!(full, "; ModuleID = '{}'", module.name);
    let _ = writeln!(full, "source_filename = \"{}.avo\"", module.name);
    if let Some(dl) = data_layout {
        let _ = writeln!(full, "target datalayout = \"{dl}\"");
    }
    let _ = writeln!(full, "target triple = \"{target_triple}\"");
    full.push('\n');

    // Emit external declarations for all referenced LLVM intrinsics and `avocet-rt` C-ABI symbols.
    for decl in &emitter.decls {
        let _ = writeln!(full, "{decl}");
    }
    for global in &emitter.globals {
        let _ = writeln!(full, "{global}");
    }
    if !emitter.decls.is_empty() {
        full.push('\n');
    }
    full.push_str(&body);
    let has_tbaa = body.contains(LIST_HEADER_TBAA) || body.contains(LIST_ELEM_TBAA);
    let has_prof = body.contains(LIKELY_BRANCH_PROF);
    let has_unlikely_prof = body.contains(UNLIKELY_BRANCH_PROF);
    if has_tbaa || has_prof || has_unlikely_prof {
        full.push('\n');
        if has_tbaa {
            full.push_str(LIST_TBAA_NODES);
        }
        if has_prof {
            full.push_str(LIKELY_BRANCH_PROF_NODE);
        }
        if has_unlikely_prof {
            full.push_str(UNLIKELY_BRANCH_PROF_NODE);
        }
    }
    (full, emitter.assume_count, emitter.bounds_trap_count)
}

pub(crate) fn host_llvm_triple() -> &'static str {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "x86_64-pc-windows-msvc"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "arm64-apple-darwin"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "x86_64-apple-darwin"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-unknown-linux-gnu"
    } else if cfg!(all(target_os = "linux", target_arch = "riscv64")) {
        "riscv64-unknown-linux-gnu"
    } else {
        "x86_64-unknown-linux-gnu"
    }
}

#[derive(Clone, Debug)]
enum LlvmCallSite {
    Param {
        value: String,
        ty: String,
    },
    AsyncFrame {
        offset: i64,
        ty: String,
        align: usize,
    },
}

fn find_str_attr(attrs: &[(String, MlirAttr)], key: &str) -> Option<String> {
    attrs.iter().find_map(|(k, v)| match (k.as_str(), v) {
        (k, MlirAttr::Str(s)) if k == key => Some(s.clone()),
        _ => None,
    })
}

fn escape_llvm_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if (0x20..=0x7e).contains(&b) && b != b'"' && b != b'\\' {
            out.push(b as char);
        } else {
            let _ = write!(out, "\\{b:02X}");
        }
    }
    out
}

struct LlvmIrEmitter {
    decls: BTreeSet<String>,
    globals: Vec<String>,
    /// Scanners and sizers of the release layouts (`lower::release_layout`) emitted so far.
    dtors: HashMap<String, String>,
    map_descriptors: HashMap<String, String>,
    /// The `ClosureEnvV1` constants, by definition.
    closure_envs: HashMap<String, String>,
    cow_tables: CowTables,
    /// Fixed-size `alloca`s of the current function, placed in its entry block so a stack
    /// object built in a loop reuses one frame slot.
    entry_allocas: String,
    executable: bool,
    /// The C calling convention of the target triple, for by-value C structs (Week 96).
    c_abi: Option<avocet_ffi::avocet_abi::Target>,
    fn_sigs: HashMap<String, (Vec<String>, String)>,
    tmp_seq: usize,
    /// The position of the operation being emitted, for a numeric trap.
    trap_site: TrapSite,
    /// Active `$call_site` source inside a `std` body function (`None` for user functions).
    call_site: Option<LlvmCallSite>,
    /// Source file name of the active `$call_site`-bearing function.
    source_file: Option<String>,
    /// Deduplicated `.rodata` globals for `std` source file names (`file -> @.cs_file_N`).
    call_site_file_globals: HashMap<String, String>,
    /// Deduplicated `.rodata` globals for `TrapSite { line, col }` (`(line, col) -> @.cs_site_N`).
    call_site_pos_globals: HashMap<(u32, u32), String>,
    assume_count: usize,
    bounds_trap_count: usize,
    in_async_poll: bool,
    async_state_offset: i64,
    async_exit_none: bool,
    task_adapters: usize,
    /// MLIR `i1` values in the current function whose `CondBr` favors the `then` branch
    /// (currently `avocet.token_is_valid` from `SwitchReuse`).
    likely_conds: HashSet<String>,
}

impl LlvmIrEmitter {
    fn new(module: &MlirModule) -> Self {
        let mut fn_sigs = HashMap::new();
        for f in &module.functions {
            let ptys: Vec<String> = f
                .params
                .iter()
                .map(|p| {
                    if param_ownership(p) == "mut" {
                        "ptr".to_string()
                    } else {
                        llvm_abi_ty(&p.ty).into_owned()
                    }
                })
                .collect();
            let rty = f
                .return_ty
                .as_ref()
                .map_or_else(|| "void".to_string(), |t| llvm_abi_ty(t).into_owned());
            fn_sigs.insert(f.name.clone(), (ptys, rty));
        }
        Self {
            decls: BTreeSet::new(),
            globals: Vec::new(),
            dtors: HashMap::new(),
            map_descriptors: HashMap::new(),
            closure_envs: HashMap::new(),
            cow_tables: CowTables::new(),
            entry_allocas: String::new(),
            executable: false,
            c_abi: None,
            fn_sigs,
            tmp_seq: 0,
            trap_site: (0, 0),
            call_site: None,
            source_file: None,
            call_site_file_globals: HashMap::new(),
            call_site_pos_globals: HashMap::new(),
            assume_count: 0,
            bounds_trap_count: 0,
            in_async_poll: false,
            async_state_offset: 8,
            async_exit_none: false,
            task_adapters: 0,
            likely_conds: HashSet::new(),
        }
    }

    /// A register name not used before in this module.
    fn fresh(&mut self, prefix: &str) -> String {
        let id = self.tmp_seq;
        self.tmp_seq += 1;
        format!("%{prefix}{id}")
    }

    /// Emit a module-lifetime descriptor for a concrete representation stored in a Map or a
    /// `std.arena` pool. Boxed values
    /// retain their top-level owner when cloned and use the shared release-layout machinery
    /// to release active nested payloads.
    fn map_value_descriptor(&mut self, size: usize, align: usize, layout: &str) -> String {
        let key = format!("v1:{size}:{align}:{layout}");
        if let Some(symbol) = self.map_descriptors.get(&key) {
            return symbol.clone();
        }
        let index = self.map_descriptors.len();
        let descriptor = format!("@avocet.map.descriptor.{index}");
        let (clone_fn, drop_fn) = if layout == "w" {
            ("null".to_string(), "null".to_string())
        } else {
            self.decls.insert("declare void @avocet_dup(ptr)".into());
            let clone_fn = format!("@avocet.map.clone.{index}");
            let drop_fn = format!("@avocet.map.drop.{index}");
            self.globals.push(format!(
                "define internal i32 {clone_fn}(ptr %dst, ptr %src) {{\nentry:\n  %value = load ptr, ptr %src, align 8\n  call void @avocet_dup(ptr %value)\n  store ptr %value, ptr %dst, align 8\n  ret i32 0\n}}"
            ));
            let mut drop_body = String::new();
            self.emit_drop_value(&mut drop_body, "%value", layout);
            self.globals.push(format!(
                "define internal void {drop_fn}(ptr %slot) {{\nentry:\n  %value = load ptr, ptr %slot, align 8\n{drop_body}  ret void\n}}"
            ));
            (clone_fn, drop_fn)
        };
        self.globals.push(format!(
            "{descriptor} = internal constant {{ i32, i32, i64, i64, ptr, ptr }} {{ i32 1, i32 0, i64 {size}, i64 {align}, ptr {clone_fn}, ptr {drop_fn} }}, align 8"
        ));
        self.map_descriptors.insert(key, descriptor.clone());
        descriptor
    }

    /// Declares the runtime function of a [`CowCall`] and returns the call, in which `$v`
    /// stands for the object.
    fn cow_call(&mut self, attrs: &[(String, MlirAttr)]) -> String {
        let cow = CowCall::new(attrs);
        let tys = cow.param_tys("ptr");
        let CowCall { symbol, args } = &cow;
        self.decls
            .insert(format!("declare ptr @{symbol}({})", tys.join(", ")));
        let mut call = format!("@{symbol}(ptr $v");
        for arg in args {
            let _ = match arg {
                CowArg::Int(n) => write!(call, ", i64 {n}"),
                CowArg::Offsets(offsets) => {
                    let (table, added) = cow_table(&mut self.cow_tables, offsets);
                    if added {
                        let values: Vec<String> = offsets
                            .iter()
                            .map(|offset| format!("i64 {offset}"))
                            .collect();
                        self.globals.push(format!(
                            "{table} = private unnamed_addr constant [{} x i64] [{}], align 8",
                            offsets.len(),
                            values.join(", ")
                        ));
                    }
                    write!(call, ", ptr {table}")
                }
            };
        }
        call.push(')');
        call
    }

    /// The `ClosureEnvV1` constant of a closure with `count` captures, described by the
    /// attributes of its `avocet.closure_new`.
    fn closure_env(&mut self, count: usize, attrs: &[(String, MlirAttr)]) -> String {
        let captures: Vec<String> = (0..count)
            .map(|index| {
                let int = |name: &str| generic_int_attr(attrs, &format!("{name}_{index}"));
                let descriptor = self.map_value_descriptor(
                    int("value_size").max(0) as usize,
                    int("value_align").max(1) as usize,
                    string_attr(attrs, &format!("value_release_{index}")).unwrap_or("w"),
                );
                let flags = if bool_attr(attrs, &format!("pinned_{index}")) {
                    avocet_rt::CAPTURE_PINNED
                } else {
                    0
                };
                format!(
                    "{{ ptr, i64, i64 }} {{ ptr {descriptor}, i64 {}, i64 {flags} }}",
                    int("field_offset")
                )
            })
            .collect();
        let ty = format!("{{ i32, i32, i64, [{count} x {{ ptr, i64, i64 }}] }}");
        let constant = format!(
            "internal constant {ty} {{ i32 1, i32 {count}, i64 {}, [{count} x {{ ptr, i64, i64 }}] [{}] }}, align 8",
            generic_int_attr(attrs, "size"),
            captures.join(", ")
        );
        let next = format!("@avocet.closure.env.{}", self.closure_envs.len());
        let symbol = self
            .closure_envs
            .entry(constant.clone())
            .or_insert_with(|| next.clone())
            .clone();
        if symbol == next {
            self.globals.push(format!("{symbol} = {constant}"));
        }
        symbol
    }

    fn emit_module(&mut self, module: &MlirModule) -> String {
        let mut out = String::new();
        for (idx, func) in module.functions.iter().enumerate() {
            // A Release function without a body is compiled by Cranelift (Week 93).
            if self.executable && func.blocks.is_empty() {
                continue;
            }
            if idx > 0 {
                out.push('\n');
            }
            self.emit_func(&mut out, func);
        }
        out
    }

    fn emit_async_func(&mut self, out: &mut String, func: &MlirFunc) {
        let sym = native_user_symbol(&func.name);
        let poll_sym =
            if let Some(inner) = sym.strip_prefix("@\"").and_then(|s| s.strip_suffix('"')) {
                format!("@\"{inner}__poll\"")
            } else {
                format!("{sym}__poll")
            };
        let frame_bytes = generic_int_attr(&func.attrs, "avocet.async_frame_bytes").max(16);
        let state_offset = generic_int_attr(&func.attrs, "avocet.async_state_offset").max(8);
        let ret_ty = func
            .return_ty
            .as_ref()
            .map_or(Cow::Borrowed("void"), llvm_abi_ty);

        self.decls.insert(
            "declare void @llvm.memset.p0.i64(ptr nocapture writeonly, i8, i64, i1 immarg)".into(),
        );
        self.decls
            .insert("declare i64 @avocet_task_run(i64, i64)".into());

        // 1. Synchronous-ABI wrapper: allocates the coroutine frame, copies parameters, and
        //    drives the poll state machine via `avocet_task_run`.
        let _ = write!(out, "define internal {ret_ty} {sym}(");
        for (i, p) in func.params.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let pty = llvm_abi_ty(&p.ty);
            if p.ty == MlirType::I128 {
                let _ = write!(out, "{pty} %{}.abi", p.value.0);
            } else {
                let _ = write!(out, "{pty} {}", format_llvm_val(&p.value));
            }
        }
        out.push_str(") {\nentry:\n");
        let _ = writeln!(
            out,
            "  %frame = alloca [{frame_bytes} x i8], align 8\n  call void @llvm.memset.p0.i64(ptr align 8 %frame, i8 0, i64 {frame_bytes}, i1 false)"
        );
        for (i, p) in func.params.iter().enumerate() {
            let Some(offset) =
                find_int_attr(&func.attrs, &format!("avocet.async_param_offset_{i}"))
            else {
                continue;
            };
            let val = if p.ty == MlirType::I128 {
                let unpacked = format_llvm_val(&p.value);
                emit_abi_unpack_i128(out, &unpacked, &format!("%{}.abi", p.value.0));
                unpacked
            } else {
                format_llvm_val(&p.value)
            };
            let pty_ir = mlir_ty_to_llvm_ir(&p.ty);
            let align = llvm_align_for_ty(&p.ty);
            let _ = writeln!(
                out,
                "  %param_slot_{i} = getelementptr i8, ptr %frame, i64 {offset}\n  store {pty_ir} {val}, ptr %param_slot_{i}, align {align}"
            );
        }
        let _ = writeln!(
            out,
            "  %poll_word = ptrtoint ptr {poll_sym} to i64\n  %frame_word = ptrtoint ptr %frame to i64\n  %completed = call i64 @avocet_task_run(i64 %poll_word, i64 %frame_word)"
        );
        if let Some(rty) = &func.return_ty {
            let rty_ir = mlir_ty_to_llvm_ir(rty);
            let align = llvm_align_for_ty(rty);
            let zero = llvm_zero_literal(&rty_ir);
            let _ = writeln!(
                out,
                "  %raw_ret = load {rty_ir}, ptr %frame, align {align}\n  %ok = icmp ne i64 %completed, 0\n  %sel_ret = select i1 %ok, {rty_ir} %raw_ret, {rty_ir} {zero}"
            );
            if *rty == MlirType::I128 {
                emit_abi_pack_i128(out, "%abi_ret", "%sel_ret");
                out.push_str("  ret { i64, i64 } %abi_ret\n");
            } else {
                let _ = writeln!(out, "  ret {rty_ir} %sel_ret");
            }
        } else {
            out.push_str("  ret void\n");
        }
        out.push_str("}\n\n");

        // 2. Coroutine poll function `define internal i64 @<sym>__poll(ptr %frame)`.
        let mut frame_slots: Vec<(String, i64)> = Vec::new();
        let mut sleep_states: Vec<i64> = Vec::new();
        for bb in &func.blocks {
            for op in &bb.ops {
                if let MlirOp::AvocetGeneric {
                    op_name,
                    result,
                    attrs,
                    ..
                } = op
                {
                    if op_name == "avocet.async_slot"
                        && let Some((res, _)) = result
                        && let Some(off) = find_int_attr(attrs, "async_slot_offset")
                    {
                        frame_slots.push((format_llvm_val(res), off));
                    } else if op_name == "avocet.task_sleep_ms"
                        && let Some(state) = find_int_attr(attrs, "state")
                    {
                        sleep_states.push(state);
                    }
                }
            }
        }

        let first_label = func.blocks.first().map_or("bb0", |bb| bb.label.as_str());
        let _ = writeln!(out, "define internal i64 {poll_sym}(ptr %frame) {{");
        let body_start = out.len();
        self.entry_allocas.clear();
        let _ = writeln!(
            out,
            "async_entry:\n  %async_state_ptr = getelementptr i8, ptr %frame, i64 {state_offset}\n  %async_state = load i64, ptr %async_state_ptr, align 8"
        );
        for (slot, off) in &frame_slots {
            let _ = writeln!(out, "  {slot} = getelementptr i8, ptr %frame, i64 {off}");
        }
        // The body names the place of a `mut` argument by its parameter.
        for (i, p) in func.params.iter().enumerate() {
            if func_has_bool_attr(func, &format!("avocet.async_param_ref_{i}"))
                && let Some(offset) =
                    find_int_attr(&func.attrs, &format!("avocet.async_param_offset_{i}"))
            {
                let _ = writeln!(
                    out,
                    "  %param_ref_{i} = getelementptr i8, ptr %frame, i64 {offset}\n  {} = load ptr, ptr %param_ref_{i}, align 8",
                    format_llvm_val(&p.value)
                );
            }
        }
        let _ = write!(out, "  switch i64 %async_state, label %{first_label} [");
        for state in &sleep_states {
            let _ = write!(out, " i64 {state}, label %async_resume_{state}");
        }
        out.push_str(" ]\n");

        let prev_poll = self.in_async_poll;
        let prev_state_off = self.async_state_offset;
        let prev_call_site = self.call_site.take();
        let prev_source_file = self.source_file.take();
        self.in_async_poll = true;
        self.async_state_offset = state_offset;
        self.async_exit_none = false;
        if let Some(idx) = find_int_attr(&func.attrs, "avocet.call_site_param")
            && let Some(p) = func.params.get(idx as usize)
            && let Some(offset) =
                find_int_attr(&func.attrs, &format!("avocet.async_param_offset_{idx}"))
        {
            self.call_site = Some(LlvmCallSite::AsyncFrame {
                offset,
                ty: mlir_ty_to_llvm_ir(&p.ty).into_owned(),
                align: llvm_align_for_ty(&p.ty),
            });
            self.source_file = find_str_attr(&func.attrs, "avocet.source_file");
        }

        let mut value_remap: HashMap<String, String> = HashMap::new();
        for bb in &func.blocks {
            self.async_exit_none = false;
            let _ = writeln!(out, "{}:", bb.label);
            let mut cur_label = bb.label.clone();
            self.emit_ops(out, &bb.ops, &mut cur_label, &mut value_remap);
            self.emit_terminator(out, &bb.terminator, &value_remap);
        }

        self.in_async_poll = prev_poll;
        self.async_state_offset = prev_state_off;
        self.call_site = prev_call_site;
        self.source_file = prev_source_file;
        self.async_exit_none = false;

        if !self.entry_allocas.is_empty()
            && let Some(label_end) = out[body_start..].find('\n')
        {
            let allocas = std::mem::take(&mut self.entry_allocas);
            out.insert_str(body_start + label_end + 1, &allocas);
        }
        out.push_str("}\n");
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_task_await(
        &mut self,
        out: &mut String,
        res: &MlirValue,
        res_ty: &MlirType,
        handle: &MlirValue,
        dup_result: bool,
        cur_label: &mut String,
        remap: &HashMap<String, String>,
    ) {
        self.decls
            .insert("declare i64 @avocet_task_await_words(i64, i64)".into());
        self.decls
            .insert("declare void @avocet_task_restore_trap(i64)".into());
        self.decls
            .insert("declare i64 @avocet_task_current_cancelled()".into());
        self.decls.insert(DECL_AOT_TRAP.into());

        let slot = self.fresh("await_slot");
        let _ = writeln!(self.entry_allocas, "  {slot} = alloca [2 x i64], align 8");

        let h = self.resolve_val(handle, remap);
        let h_word = self.fresh("await_h");
        let slot_word = self.fresh("await_out");
        let completed = self.fresh("await_done");
        let trap_ptr = self.fresh("await_trap_ptr");
        let trap = self.fresh("await_trap");
        let trapped = self.fresh("await_trapped");
        let is_done = self.fresh("await_ok");
        let cur_cancel = self.fresh("await_cur_cancel");
        let is_cur_cancel = self.fresh("await_is_cur_cancel");
        let raw_val = self.fresh("await_raw");
        let joined_word = self.fresh("await_word");

        let check_lbl = self
            .fresh("await_check")
            .trim_start_matches('%')
            .to_string();
        let abort_lbl = self
            .fresh("await_abort")
            .trim_start_matches('%')
            .to_string();
        let ready_lbl = self
            .fresh("await_ready")
            .trim_start_matches('%')
            .to_string();
        let cancel_lbl = self
            .fresh("await_cancelled")
            .trim_start_matches('%')
            .to_string();
        let unexpected_lbl = self
            .fresh("await_unexpected")
            .trim_start_matches('%')
            .to_string();
        let joined_lbl = self
            .fresh("await_joined")
            .trim_start_matches('%')
            .to_string();

        let _ = writeln!(
            out,
            "  {h_word} = ptrtoint ptr {h} to i64\n  {slot_word} = ptrtoint ptr {slot} to i64\n  {completed} = call i64 @avocet_task_await_words(i64 {h_word}, i64 {slot_word})\n  {trap_ptr} = getelementptr i8, ptr {slot}, i64 8\n  {trap} = load i64, ptr {trap_ptr}, align 8\n  call void @avocet_task_restore_trap(i64 {trap})\n  {trapped} = icmp ne i64 {trap}, 0\n  br i1 {trapped}, label %{abort_lbl}, label %{check_lbl}\n{abort_lbl}:\n  call void @avocet_aot_trap(i64 1)\n  unreachable\n{check_lbl}:\n  {is_done} = icmp ne i64 {completed}, 0\n  br i1 {is_done}, label %{ready_lbl}, label %{cancel_lbl}\n{cancel_lbl}:\n  {cur_cancel} = call i64 @avocet_task_current_cancelled()\n  {is_cur_cancel} = icmp ne i64 {cur_cancel}, 0\n  br i1 {is_cur_cancel}, label %{joined_lbl}, label %{unexpected_lbl}\n{unexpected_lbl}:\n  call void @avocet_aot_trap(i64 1)\n  unreachable\n{ready_lbl}:\n  {raw_val} = load i64, ptr {slot}, align 8",
        );
        if dup_result {
            self.decls.insert("declare void @avocet_dup(ptr)".into());
            let dup_ptr = self.fresh("await_dup_ptr");
            let _ = writeln!(
                out,
                "  {dup_ptr} = inttoptr i64 {raw_val} to ptr\n  call void @avocet_dup(ptr {dup_ptr})"
            );
        }
        let _ = writeln!(
            out,
            "  br label %{joined_lbl}\n{joined_lbl}:\n  {joined_word} = phi i64 [ {raw_val}, %{ready_lbl} ], [ 0, %{cancel_lbl} ]"
        );
        let res_ir = format_llvm_val(res);
        let target_ir = mlir_ty_to_llvm_ir(res_ty);
        match target_ir.as_ref() {
            "i64" => {
                let _ = writeln!(out, "  {res_ir} = add i64 {joined_word}, 0");
            }
            "ptr" => {
                let _ = writeln!(out, "  {res_ir} = inttoptr i64 {joined_word} to ptr");
            }
            "i1" => {
                let _ = writeln!(out, "  {res_ir} = icmp ne i64 {joined_word}, 0");
            }
            "i8" | "i16" | "i32" => {
                let _ = writeln!(out, "  {res_ir} = trunc i64 {joined_word} to {target_ir}");
            }
            "double" => {
                let _ = writeln!(out, "  {res_ir} = bitcast i64 {joined_word} to double");
            }
            "float" => {
                let bits = self.fresh("await_f32");
                let _ = writeln!(
                    out,
                    "  {bits} = trunc i64 {joined_word} to i32\n  {res_ir} = bitcast i32 {bits} to float"
                );
            }
            _ => {
                let zero = llvm_zero_literal(&target_ir);
                let _ = writeln!(
                    out,
                    "  {res_ir} = select i1 true, {target_ir} {zero}, {target_ir} {zero}"
                );
            }
        }
        *cur_label = joined_lbl;
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_task_spawn_or_timeout(
        &mut self,
        out: &mut String,
        is_timeout: bool,
        res: &MlirValue,
        res_ty: &MlirType,
        operands: &[(MlirValue, MlirType)],
        attrs: &[(String, MlirAttr)],
        cur_label: &mut String,
        remap: &HashMap<String, String>,
    ) {
        let Some((first_val, _)) = operands.first() else {
            return;
        };
        let captures = &operands[1..];
        let Some(target) = string_attr(attrs, "target") else {
            return;
        };
        let result_release = string_attr(attrs, "result_release").unwrap_or("w");
        let capture_releases: Vec<String> = attrs
            .iter()
            .find_map(|(k, v)| match v {
                MlirAttr::StrArray(arr) if k == "capture_releases" => Some(arr.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let result_is_result = bool_attr(attrs, "result_is_result");
        let dup_result = bool_attr(attrs, "dup_result");
        let timeout_variant = find_int_attr(attrs, "timeout_variant").unwrap_or(-1);

        let adapter_id = self.task_adapters;
        self.task_adapters += 1;
        let poll_adapter = format!("@__avocet_task_poll_{adapter_id}");
        let cleanup_adapter = format!("@__avocet_task_cleanup_{adapter_id}");

        let target_sym = native_user_symbol(target);
        let (target_param_tys, target_ret_ir) = self
            .fn_sigs
            .get(target)
            .cloned()
            .unwrap_or_else(|| (vec!["i64".to_string(); captures.len()], "i64".to_string()));

        self.decls
            .insert("declare i64 @avocet_task_last_run_completed()".into());
        self.decls
            .insert("declare i64 @avocet_task_take_trap()".into());
        self.decls
            .insert("declare void @avocet_task_cancel_siblings()".into());
        self.decls
            .insert("declare i64 @avocet_task_spawn_words(i64, i64, i64, i64, i64)".into());

        // Emit poll adapter into `self.globals`.
        let mut poll_ir = String::new();
        let _ = writeln!(
            poll_ir,
            "define internal i64 {poll_adapter}(ptr %frame) {{\nentry:"
        );
        let mut call_args = Vec::with_capacity(captures.len());
        for (i, param_ir) in target_param_tys.iter().enumerate().take(captures.len()) {
            let off = 16 + 8 * i;
            let _ = writeln!(
                poll_ir,
                "  %cap_ptr_{i} = getelementptr i8, ptr %frame, i64 {off}\n  %cap_w_{i} = load i64, ptr %cap_ptr_{i}, align 8"
            );
            let arg = match param_ir.as_str() {
                "i64" => format!("%cap_w_{i}"),
                "ptr" => {
                    let _ = writeln!(poll_ir, "  %cap_v_{i} = inttoptr i64 %cap_w_{i} to ptr");
                    format!("%cap_v_{i}")
                }
                "i1" => {
                    let _ = writeln!(poll_ir, "  %cap_v_{i} = icmp ne i64 %cap_w_{i}, 0");
                    format!("%cap_v_{i}")
                }
                "i8" | "i16" | "i32" => {
                    let _ = writeln!(poll_ir, "  %cap_v_{i} = trunc i64 %cap_w_{i} to {param_ir}");
                    format!("%cap_v_{i}")
                }
                "double" => {
                    let _ = writeln!(poll_ir, "  %cap_v_{i} = bitcast i64 %cap_w_{i} to double");
                    format!("%cap_v_{i}")
                }
                "float" => {
                    let _ = writeln!(
                        poll_ir,
                        "  %cap_f32_{i} = trunc i64 %cap_w_{i} to i32\n  %cap_v_{i} = bitcast i32 %cap_f32_{i} to float"
                    );
                    format!("%cap_v_{i}")
                }
                _ => format!("%cap_w_{i}"),
            };
            call_args.push(format!("{param_ir} {arg}"));
        }
        let args_str = call_args.join(", ");
        let res_word = if target_ret_ir == "void" {
            let _ = writeln!(poll_ir, "  call void {target_sym}({args_str})");
            "0".to_string()
        } else {
            let _ = writeln!(
                poll_ir,
                "  %call_res = call {target_ret_ir} {target_sym}({args_str})"
            );
            match target_ret_ir.as_str() {
                "i64" => "%call_res".to_string(),
                "ptr" => {
                    poll_ir.push_str("  %res_word = ptrtoint ptr %call_res to i64\n");
                    "%res_word".to_string()
                }
                "i1" | "i8" | "i16" | "i32" => {
                    let _ = writeln!(
                        poll_ir,
                        "  %res_word = zext {target_ret_ir} %call_res to i64"
                    );
                    "%res_word".to_string()
                }
                "double" => {
                    poll_ir.push_str("  %res_word = bitcast double %call_res to i64\n");
                    "%res_word".to_string()
                }
                "float" => {
                    poll_ir.push_str(
                        "  %res_f32 = bitcast float %call_res to i32\n  %res_word = zext i32 %res_f32 to i64\n",
                    );
                    "%res_word".to_string()
                }
                _ => "0".to_string(),
            }
        };
        let _ = writeln!(
            poll_ir,
            "  %completed = call i64 @avocet_task_last_run_completed()\n  %trap = call i64 @avocet_task_take_trap()\n  store i64 {res_word}, ptr %frame, align 8\n  %trap_slot = getelementptr i8, ptr %frame, i64 8\n  store i64 %trap, ptr %trap_slot, align 8\n  %trapped = icmp ne i64 %trap, 0"
        );
        if result_is_result {
            let _ = writeln!(
                poll_ir,
                "  br i1 %trapped, label %failed, label %check_res\ncheck_res:\n  %nonnull = icmp ne i64 {res_word}, 0\n  br i1 %nonnull, label %inspect, label %done\ninspect:\n  %res_ptr = inttoptr i64 {res_word} to ptr\n  %tag = load i64, ptr %res_ptr, align 8\n  %is_err = icmp eq i64 %tag, 1\n  br i1 %is_err, label %failed, label %done"
            );
        } else {
            poll_ir.push_str("  br i1 %trapped, label %failed, label %done\n");
        }
        poll_ir.push_str(
            "failed:\n  call void @avocet_task_cancel_siblings()\n  br label %done\ndone:\n  %is_ok = icmp ne i64 %completed, 0\n  %status = select i1 %is_ok, i64 0, i64 -1\n  ret i64 %status\n}",
        );
        self.globals.push(poll_ir);

        // Emit cleanup adapter into `self.globals`.
        let mut cleanup_ir = String::new();
        let _ = writeln!(
            cleanup_ir,
            "define internal void {cleanup_adapter}(ptr %frame) {{\nentry:"
        );
        let mut drop_idx = 0usize;
        if result_release != "w" {
            let mut drop_body = String::new();
            self.emit_drop_value(&mut drop_body, "%drop_res", result_release);
            let _ = writeln!(
                cleanup_ir,
                "  %drop_res = load ptr, ptr %frame, align 8\n  %drop_res_nn = icmp ne ptr %drop_res, null\n  br i1 %drop_res_nn, label %drop_{drop_idx}, label %after_{drop_idx}\ndrop_{drop_idx}:\n{drop_body}  br label %after_{drop_idx}\nafter_{drop_idx}:"
            );
            drop_idx += 1;
        }
        for (i, rel) in capture_releases.iter().enumerate() {
            if rel != "w" {
                let off = 16 + 8 * i;
                let mut drop_body = String::new();
                self.emit_drop_value(&mut drop_body, &format!("%drop_cap_{i}"), rel);
                let _ = writeln!(
                    cleanup_ir,
                    "  %cap_dptr_{i} = getelementptr i8, ptr %frame, i64 {off}\n  %drop_cap_{i} = load ptr, ptr %cap_dptr_{i}, align 8\n  %cap_nn_{i} = icmp ne ptr %drop_cap_{i}, null\n  br i1 %cap_nn_{i}, label %drop_{drop_idx}, label %after_{drop_idx}\ndrop_{drop_idx}:\n{drop_body}  br label %after_{drop_idx}\nafter_{drop_idx}:"
                );
                drop_idx += 1;
            }
        }
        cleanup_ir.push_str("  ret void\n}");
        self.globals.push(cleanup_ir);

        // Pack captures into a stack word array at the call site.
        let count = captures.len();
        let caps_word = if count == 0 {
            "0".to_string()
        } else {
            let arr = self.fresh("task_caps");
            let _ = writeln!(
                self.entry_allocas,
                "  {arr} = alloca [{count} x i64], align 8"
            );
            for (i, (v, ty)) in captures.iter().enumerate() {
                let val = self.resolve_val(v, remap);
                let word = self.emit_bits_word(out, &val, ty);
                let slot = self.fresh("task_cap_slot");
                let _ = writeln!(
                    out,
                    "  {slot} = getelementptr [{count} x i64], ptr {arr}, i64 0, i64 {i}\n  store i64 {word}, ptr {slot}, align 8"
                );
            }
            let addr = self.fresh("task_caps_word");
            let _ = writeln!(out, "  {addr} = ptrtoint ptr {arr} to i64");
            addr
        };

        let poll_word = self.fresh("task_poll_word");
        let cleanup_word = self.fresh("task_cleanup_word");
        let _ = writeln!(
            out,
            "  {poll_word} = ptrtoint ptr {poll_adapter} to i64\n  {cleanup_word} = ptrtoint ptr {cleanup_adapter} to i64"
        );

        let first = self.resolve_val(first_val, remap);
        if !is_timeout {
            let scope_word = self.fresh("task_scope_word");
            let handle_word = self.fresh("task_handle_word");
            let res_ir = format_llvm_val(res);
            let _ = writeln!(
                out,
                "  {scope_word} = ptrtoint ptr {first} to i64\n  {handle_word} = call i64 @avocet_task_spawn_words(i64 {scope_word}, i64 {poll_word}, i64 {cleanup_word}, i64 {caps_word}, i64 {count})\n  {res_ir} = inttoptr i64 {handle_word} to ptr"
            );
            return;
        }

        // `task.__timeout$<target>(ms, captures...)`
        self.decls
            .insert("declare i64 @avocet_task_scope_enter()".into());
        self.decls
            .insert("declare i64 @avocet_task_scope_close(i64)".into());
        self.decls
            .insert("declare void @avocet_task_restore_trap(i64)".into());
        self.decls
            .insert("declare i64 @avocet_task_timeout_words(i64, i64, i64, i64)".into());
        self.decls
            .insert("declare i64 @avocet_task_timeout_message()".into());
        self.decls
            .insert("declare ptr @avocet_tagged_new1(i64, i64)".into());

        let out_slot = self.fresh("timeout_out");
        let _ = writeln!(
            self.entry_allocas,
            "  {out_slot} = alloca [2 x i64], align 8"
        );

        let scope = self.fresh("timeout_scope");
        let handle = self.fresh("timeout_handle");
        let out_p1 = self.fresh("timeout_out1");
        let out_word = self.fresh("timeout_out_w");
        let ready = self.fresh("timeout_ready");
        let val_word = self.fresh("timeout_val_w");
        let trap = self.fresh("timeout_trap");
        let is_ready = self.fresh("timeout_is_ready");

        let ok_lbl = self.fresh("timeout_ok").trim_start_matches('%').to_string();
        let exp_lbl = self
            .fresh("timeout_expired")
            .trim_start_matches('%')
            .to_string();
        let done_lbl = self
            .fresh("timeout_done")
            .trim_start_matches('%')
            .to_string();

        let _ = writeln!(
            out,
            "  {scope} = call i64 @avocet_task_scope_enter()\n  {handle} = call i64 @avocet_task_spawn_words(i64 {scope}, i64 {poll_word}, i64 {cleanup_word}, i64 {caps_word}, i64 {count})\n  store i64 0, ptr {out_slot}, align 8\n  {out_p1} = getelementptr i8, ptr {out_slot}, i64 8\n  store i64 0, ptr {out_p1}, align 8\n  {out_word} = ptrtoint ptr {out_slot} to i64\n  {ready} = call i64 @avocet_task_timeout_words(i64 {scope}, i64 {handle}, i64 {first}, i64 {out_word})\n  {val_word} = load i64, ptr {out_slot}, align 8"
        );
        if dup_result {
            self.decls.insert("declare void @avocet_dup(ptr)".into());
            let dup_p = self.fresh("timeout_dup_p");
            let _ = writeln!(
                out,
                "  {dup_p} = inttoptr i64 {val_word} to ptr\n  call void @avocet_dup(ptr {dup_p})"
            );
        }
        let _ = writeln!(
            out,
            "  {trap} = call i64 @avocet_task_scope_close(i64 {scope})\n  call void @avocet_task_restore_trap(i64 {trap})\n  {is_ready} = icmp ne i64 {ready}, 0\n  br i1 {is_ready}, label %{ok_lbl}, label %{exp_lbl}\n{ok_lbl}:"
        );
        let ok_val = if result_is_result {
            let p = self.fresh("timeout_ok_ptr");
            let _ = writeln!(out, "  {p} = inttoptr i64 {val_word} to ptr");
            p
        } else {
            let p = self.fresh("timeout_ok_box");
            let _ = writeln!(
                out,
                "  {p} = call ptr @avocet_tagged_new1(i64 0, i64 {val_word})"
            );
            p
        };
        let _ = writeln!(out, "  br label %{done_lbl}\n{exp_lbl}:");
        let msg_word = self.fresh("timeout_msg");
        let _ = writeln!(
            out,
            "  {msg_word} = call i64 @avocet_task_timeout_message()"
        );
        let err_payload = if timeout_variant >= 0 {
            let var_box = self.fresh("timeout_var_box");
            let var_word = self.fresh("timeout_var_w");
            let _ = writeln!(
                out,
                "  {var_box} = call ptr @avocet_tagged_new1(i64 {timeout_variant}, i64 {msg_word})\n  {var_word} = ptrtoint ptr {var_box} to i64"
            );
            var_word
        } else {
            msg_word
        };
        let err_box = self.fresh("timeout_err_box");
        let _ = writeln!(
            out,
            "  {err_box} = call ptr @avocet_tagged_new1(i64 1, i64 {err_payload})\n  br label %{done_lbl}\n{done_lbl}:"
        );
        let res_ir = format_llvm_val(res);
        let target_ir = mlir_ty_to_llvm_ir(res_ty);
        if target_ir == "ptr" {
            let _ = writeln!(
                out,
                "  {res_ir} = phi ptr [ {ok_val}, %{ok_lbl} ], [ {err_box}, %{exp_lbl} ]"
            );
        } else {
            let p = self.fresh("timeout_phi");
            let _ = writeln!(
                out,
                "  {p} = phi ptr [ {ok_val}, %{ok_lbl} ], [ {err_box}, %{exp_lbl} ]\n  {res_ir} = ptrtoint ptr {p} to i64"
            );
        }
        *cur_label = done_lbl;
    }

    fn emit_func(&mut self, out: &mut String, func: &MlirFunc) {
        self.likely_conds.clear();
        if self.executable && func_has_bool_attr(func, "avocet.async") {
            self.emit_async_func(out, func);
            return;
        }
        let linkage = if self.executable || func.is_private {
            "internal "
        } else {
            ""
        };
        let ret_ty = func
            .return_ty
            .as_ref()
            .map_or(Cow::Borrowed("void"), llvm_abi_ty);

        let _ = write!(
            out,
            "define {linkage}{ret_ty} {}(",
            if self.executable {
                native_user_symbol(&func.name)
            } else {
                format_llvm_sym(&func.name)
            }
        );
        let mut mut_scalar_params: Vec<(usize, &MlirParam)> = Vec::new();
        for (i, p) in func.params.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let is_mut = param_ownership(p) == "mut";
            let pty = if is_mut {
                Cow::Borrowed("ptr")
            } else {
                llvm_abi_ty(&p.ty)
            };
            let _ = write!(out, "{pty}");
            if !self.executable && param_has_bool_attr(p, "llvm.noalias") {
                out.push_str(" noalias");
            }
            if !self.executable && param_has_bool_attr(p, "llvm.readonly") {
                out.push_str(" readonly");
            }
            if is_mut && mlir_ty_to_llvm_ir(&p.ty).as_ref() != "ptr" {
                // Rename incoming pointer parameter to `%argN.ptr` and load `%argN` at entry!
                let _ = write!(out, " %{}.ptr", p.value.0);
                mut_scalar_params.push((i, p));
            } else if p.ty == MlirType::I128 {
                let _ = write!(out, " %{}.abi", p.value.0);
            } else {
                let _ = write!(out, " {}", format_llvm_val(&p.value));
            }
        }
        out.push(')');
        if func_has_bool_attr(func, "llvm.alwaysinline") {
            out.push_str(" alwaysinline");
        } else if func_has_bool_attr(func, "llvm.inlinehint") {
            out.push_str(" inlinehint");
        }
        if func_has_bool_attr(func, "llvm.nounwind") {
            out.push_str(" nounwind");
        }
        if !self.executable && func_has_bool_attr(func, "llvm.pure_leaf") {
            out.push_str(" willreturn");
        }
        out.push_str(" {\n");
        let body_start = out.len();
        self.entry_allocas.clear();

        let prev_call_site = self.call_site.take();
        let prev_source_file = self.source_file.take();
        if let Some(idx) = find_int_attr(&func.attrs, "avocet.call_site_param")
            && let Some(p) = func.params.get(idx as usize)
        {
            self.call_site = Some(LlvmCallSite::Param {
                value: format_llvm_val(&p.value),
                ty: llvm_abi_ty(&p.ty).into_owned(),
            });
            self.source_file = find_str_attr(&func.attrs, "avocet.source_file");
        }

        let mut value_remap: HashMap<String, String> = HashMap::new();

        for (bb_idx, bb) in func.blocks.iter().enumerate() {
            let _ = writeln!(out, "{}:", bb.label);
            if bb_idx == 0 {
                for p in &func.params {
                    if param_ownership(p) != "mut" && p.ty == MlirType::I128 {
                        emit_abi_unpack_i128(
                            out,
                            &format_llvm_val(&p.value),
                            &format!("%{}.abi", p.value.0),
                        );
                    }
                }
                for (_, p) in &mut_scalar_params {
                    let elem_ty = mlir_ty_to_llvm_ir(&p.ty);
                    let align = llvm_align_for_ty(&p.ty);
                    let _ = writeln!(
                        out,
                        "  {} = load {elem_ty}, ptr %{}.ptr, align {align}",
                        format_llvm_val(&p.value),
                        p.value.0
                    );
                }
            }
            let mut cur_label = bb.label.clone();
            self.emit_ops(out, &bb.ops, &mut cur_label, &mut value_remap);
            self.emit_terminator(out, &bb.terminator, &value_remap);
        }
        self.call_site = prev_call_site;
        self.source_file = prev_source_file;
        if !self.entry_allocas.is_empty()
            && let Some(label_end) = out[body_start..].find('\n')
        {
            let allocas = std::mem::take(&mut self.entry_allocas);
            out.insert_str(body_start + label_end + 1, &allocas);
        }

        out.push_str("}\n");
    }

    fn resolve_val(&self, v: &MlirValue, remap: &HashMap<String, String>) -> String {
        remap
            .get(&v.0)
            .cloned()
            .unwrap_or_else(|| format_llvm_val(v))
    }

    /// Map equality (DESIGN-FE-003): equal lengths, then every left entry's key is looked up
    /// in the right Map without cloning, and the two borrowed values compare by the primitive
    /// comparison `value_kind` or by a call to the generated equality function `value_fn`.
    #[allow(clippy::too_many_arguments)]
    fn emit_map_eq(
        &mut self,
        out: &mut String,
        cur_label: &mut String,
        value_kind: Option<&str>,
        value_fn: Option<&str>,
        left: &str,
        right: &str,
        negate: bool,
    ) -> Option<String> {
        let fn_sig = match (value_kind, value_fn) {
            (Some(_), _) => None,
            (None, Some(name)) => Some(self.fn_sigs.get(name)?.clone()),
            (None, None) => return None,
        };
        self.decls.insert("declare i64 @avocet_map_len(ptr)".into());
        self.decls
            .insert("declare i32 @avocet_map_iter_begin_v1(ptr, ptr)".into());
        self.decls
            .insert("declare i32 @avocet_map_iter_next_v1(ptr, ptr, ptr, ptr, ptr, ptr)".into());
        self.decls
            .insert("declare void @avocet_map_iter_end_v1(ptr)".into());
        self.decls.insert(
            "declare i32 @avocet_map_lookup_borrowed_v1(ptr, i64, ptr, i64, ptr, ptr)".into(),
        );
        let left_len = self.fresh("map_eq_left_len");
        let right_len = self.fresh("map_eq_right_len");
        let same_len = self.fresh("map_eq_same_len");
        let iter_state = self.fresh("map_eq_iter_state");
        let key_word_slot = self.fresh("map_eq_key_word_slot");
        let key_bytes_slot = self.fresh("map_eq_key_bytes_slot");
        let key_len_slot = self.fresh("map_eq_key_len_slot");
        let left_value_slot = self.fresh("map_eq_left_value_slot");
        let right_value_slot = self.fresh("map_eq_right_value_slot");
        let found_slot = self.fresh("map_eq_found_slot");
        for (slot, ty) in [
            (&iter_state, "[64 x i8]"),
            (&key_word_slot, "i64"),
            (&key_bytes_slot, "ptr"),
            (&key_len_slot, "i64"),
            (&left_value_slot, "ptr"),
            (&right_value_slot, "ptr"),
            (&found_slot, "i8"),
        ] {
            let _ = writeln!(self.entry_allocas, "  {slot} = alloca {ty}, align 8");
        }
        let start = self
            .fresh("map_eq_start")
            .trim_start_matches('%')
            .to_string();
        let head = self
            .fresh("map_eq_head")
            .trim_start_matches('%')
            .to_string();
        let lookup_label = self
            .fresh("map_eq_lookup")
            .trim_start_matches('%')
            .to_string();
        let compare_label = self
            .fresh("map_eq_compare")
            .trim_start_matches('%')
            .to_string();
        let done = self
            .fresh("map_eq_done")
            .trim_start_matches('%')
            .to_string();
        let mismatch = self
            .fresh("map_eq_mismatch")
            .trim_start_matches('%')
            .to_string();
        let len_mismatch = self
            .fresh("map_eq_len_mismatch")
            .trim_start_matches('%')
            .to_string();
        let merge = self
            .fresh("map_eq_merge")
            .trim_start_matches('%')
            .to_string();
        let iter_ptr = self.fresh("map_eq_iter_ptr");
        let key_word_ptr = self.fresh("map_eq_key_word_ptr");
        let key_bytes_ptr = self.fresh("map_eq_key_bytes_ptr");
        let key_len_ptr = self.fresh("map_eq_key_len_ptr");
        let left_value_ptr = self.fresh("map_eq_left_value_ptr");
        let right_value_ptr = self.fresh("map_eq_right_value_ptr");
        let found_ptr = self.fresh("map_eq_found_ptr");
        let begin_status = self.fresh("map_eq_begin_status");
        let next_status = self.fresh("map_eq_next_status");
        let found_iter = self.fresh("map_eq_found_iter");
        let has_entry = self.fresh("map_eq_has_entry");
        let key_word = self.fresh("map_eq_key_word");
        let key_bytes = self.fresh("map_eq_key_bytes");
        let key_len = self.fresh("map_eq_key_len");
        let lookup_status = self.fresh("map_eq_lookup_status");
        let found_lookup = self.fresh("map_eq_found_lookup");
        let found_key = self.fresh("map_eq_found_key");
        let left_slot = self.fresh("map_eq_left_slot");
        let right_slot = self.fresh("map_eq_right_slot");
        let bool_equal = self.fresh("map_eq_value_bool");
        let result = self.fresh("map_eq_result");
        let _ = writeln!(
            out,
            "  {left_len} = call i64 @avocet_map_len(ptr {left})\n  {right_len} = call i64 @avocet_map_len(ptr {right})\n  {same_len} = icmp eq i64 {left_len}, {right_len}\n  br i1 {same_len}, label %{start}, label %{len_mismatch}\n{start}:\n  {iter_ptr} = getelementptr [64 x i8], ptr {iter_state}, i64 0, i64 0\n  {key_word_ptr} = getelementptr i64, ptr {key_word_slot}, i64 0\n  {key_bytes_ptr} = getelementptr ptr, ptr {key_bytes_slot}, i64 0\n  {key_len_ptr} = getelementptr i64, ptr {key_len_slot}, i64 0\n  {left_value_ptr} = getelementptr ptr, ptr {left_value_slot}, i64 0\n  {right_value_ptr} = getelementptr ptr, ptr {right_value_slot}, i64 0\n  {found_ptr} = getelementptr i8, ptr {found_slot}, i64 0\n  {begin_status} = call i32 @avocet_map_iter_begin_v1(ptr {left}, ptr {iter_ptr})\n  br label %{head}\n{head}:\n  {next_status} = call i32 @avocet_map_iter_next_v1(ptr {iter_ptr}, ptr {key_word_ptr}, ptr {key_bytes_ptr}, ptr {key_len_ptr}, ptr {left_value_ptr}, ptr {found_ptr})\n  {found_iter} = load i8, ptr {found_ptr}, align 1\n  {has_entry} = icmp ne i8 {found_iter}, 0\n  br i1 {has_entry}, label %{lookup_label}, label %{done}\n{lookup_label}:\n  {key_word} = load i64, ptr {key_word_ptr}, align 8\n  {key_bytes} = load ptr, ptr {key_bytes_ptr}, align 8\n  {key_len} = load i64, ptr {key_len_ptr}, align 8\n  {lookup_status} = call i32 @avocet_map_lookup_borrowed_v1(ptr {right}, i64 {key_word}, ptr {key_bytes}, i64 {key_len}, ptr {right_value_ptr}, ptr {found_ptr})\n  {found_lookup} = load i8, ptr {found_ptr}, align 1\n  {found_key} = icmp ne i8 {found_lookup}, 0\n  br i1 {found_key}, label %{compare_label}, label %{mismatch}\n{compare_label}:\n  {left_slot} = load ptr, ptr {left_value_ptr}, align 8\n  {right_slot} = load ptr, ptr {right_value_ptr}, align 8",
        );
        *cur_label = compare_label.clone();
        let equal = self.fresh("map_eq_value_equal");
        match (value_kind, value_fn, fn_sig) {
            (Some("unit"), _, _) => {
                let _ = writeln!(out, "  br label %{head}");
            }
            (Some("id"), _, _) => {
                let words: Vec<String> = [
                    "left_first",
                    "right_first",
                    "left_second_ptr",
                    "right_second_ptr",
                    "left_second",
                    "right_second",
                    "first_equal",
                    "second_equal",
                ]
                .iter()
                .map(|name| self.fresh(&format!("map_eq_identity_{name}")))
                .collect();
                let [lf, rf, lsp, rsp, ls, rs, fe, se] = words.as_slice() else {
                    unreachable!()
                };
                let _ = writeln!(
                    out,
                    "  {lf} = load i64, ptr {left_slot}, align 8\n  {rf} = load i64, ptr {right_slot}, align 8\n  {lsp} = getelementptr i8, ptr {left_slot}, i64 8\n  {rsp} = getelementptr i8, ptr {right_slot}, i64 8\n  {ls} = load i64, ptr {lsp}, align 8\n  {rs} = load i64, ptr {rsp}, align 8\n  {fe} = icmp eq i64 {lf}, {rf}\n  {se} = icmp eq i64 {ls}, {rs}\n  {equal} = and i1 {fe}, {se}\n  br i1 {equal}, label %{head}, label %{mismatch}"
                );
            }
            (Some(kind), _, _) => {
                let scalar_ty = match kind {
                    "i8" | "i16" | "i32" | "i64" => kind,
                    "f32" => "float",
                    "f64" => "double",
                    "str" => "ptr",
                    _ => return None,
                };
                let left_scalar = self.fresh("map_eq_left_scalar");
                let right_scalar = self.fresh("map_eq_right_scalar");
                let _ = writeln!(
                    out,
                    "  {left_scalar} = load {scalar_ty}, ptr {left_slot}, align 1\n  {right_scalar} = load {scalar_ty}, ptr {right_slot}, align 1"
                );
                if kind == "str" {
                    self.decls
                        .insert("declare i64 @avocet_str_eq(ptr, ptr)".into());
                    let word = self.fresh("map_eq_str_word");
                    let _ = writeln!(
                        out,
                        "  {word} = call i64 @avocet_str_eq(ptr {left_scalar}, ptr {right_scalar})\n  {equal} = icmp ne i64 {word}, 0"
                    );
                } else if matches!(kind, "f32" | "f64") {
                    let _ = writeln!(
                        out,
                        "  {equal} = fcmp oeq {scalar_ty} {left_scalar}, {right_scalar}"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "  {equal} = icmp eq {scalar_ty} {left_scalar}, {right_scalar}"
                    );
                }
                let _ = writeln!(out, "  br i1 {equal}, label %{head}, label %{mismatch}");
            }
            (None, Some(name), Some((params, ret))) => {
                let mut args = Vec::with_capacity(2);
                for (slot, param) in [&left_slot, &right_slot].into_iter().zip(&params) {
                    let arg = self.fresh("map_eq_value");
                    if param == "{ i64, i64 }" {
                        let (lo, hi_ptr, hi, half) = (
                            self.fresh("map_eq_pair_lo"),
                            self.fresh("map_eq_pair_hi_ptr"),
                            self.fresh("map_eq_pair_hi"),
                            self.fresh("map_eq_pair_half"),
                        );
                        let _ = writeln!(
                            out,
                            "  {lo} = load i64, ptr {slot}, align 8\n  {hi_ptr} = getelementptr i8, ptr {slot}, i64 8\n  {hi} = load i64, ptr {hi_ptr}, align 8\n  {half} = insertvalue {{ i64, i64 }} undef, i64 {lo}, 0\n  {arg} = insertvalue {{ i64, i64 }} {half}, i64 {hi}, 1"
                        );
                    } else {
                        let _ = writeln!(out, "  {arg} = load {param}, ptr {slot}, align 8");
                    }
                    args.push(format!("{param} {arg}"));
                }
                let symbol = if self.executable {
                    native_user_symbol(name)
                } else {
                    format_llvm_sym(name)
                };
                let call = self.fresh("map_eq_value_call");
                let _ = writeln!(out, "  {call} = call {ret} {symbol}({})", args.join(", "));
                if ret == "i1" {
                    let _ = writeln!(out, "  {equal} = or i1 {call}, false");
                } else {
                    let _ = writeln!(out, "  {equal} = icmp ne {ret} {call}, 0");
                }
                let _ = writeln!(out, "  br i1 {equal}, label %{head}, label %{mismatch}");
            }
            _ => return None,
        }
        let _ = writeln!(
            out,
            "{done}:\n  call void @avocet_map_iter_end_v1(ptr {iter_ptr})\n  br label %{merge}\n{mismatch}:\n  call void @avocet_map_iter_end_v1(ptr {iter_ptr})\n  br label %{merge}\n{len_mismatch}:\n  br label %{merge}\n{merge}:\n  {bool_equal} = phi i1 [ true, %{done} ], [ false, %{mismatch} ], [ false, %{len_mismatch} ]"
        );
        *cur_label = merge;
        if negate {
            let _ = writeln!(out, "  {result} = xor i1 {bool_equal}, true");
        } else {
            let _ = writeln!(out, "  {result} = or i1 {bool_equal}, false");
        }
        Some(result)
    }

    fn emit_ops(
        &mut self,
        out: &mut String,
        ops: &[MlirOp],
        cur_label: &mut String,
        remap: &mut HashMap<String, String>,
    ) {
        for op in ops {
            self.trap_site = trap_site(op);
            match op {
                MlirOp::ConstInt { result, value, ty } => {
                    let ity = mlir_ty_to_llvm_ir(ty);
                    let _ = writeln!(out, "  {} = add {ity} 0, {value}", format_llvm_val(result));
                }
                MlirOp::ConstIndex { result, value } => {
                    let _ = writeln!(out, "  {} = add i64 0, {value}", format_llvm_val(result));
                }
                MlirOp::ConstFloat { result, raw, ty } => {
                    let result = format_llvm_val(result);
                    if *ty == MlirType::F32
                        && let Ok(value) = raw.replace('_', "").parse::<f32>()
                    {
                        let _ =
                            writeln!(out, "  {result} = bitcast i32 {} to float", value.to_bits());
                    } else if *ty == MlirType::F64
                        && let Ok(value) = raw.replace('_', "").parse::<f64>()
                    {
                        let _ = writeln!(
                            out,
                            "  {result} = bitcast i64 {} to double",
                            value.to_bits()
                        );
                    } else {
                        let fty = mlir_ty_to_llvm_ir(ty);
                        let lit = format_llvm_float(raw);
                        let _ = writeln!(out, "  {result} = fadd {fty} 0.0, {lit}");
                    }
                }
                MlirOp::ConstBool { result, value } => {
                    let b = if *value { "true" } else { "false" };
                    let _ = writeln!(out, "  {} = or i1 false, {b}", format_llvm_val(result));
                }
                MlirOp::IndexCast { result, value, .. } => {
                    let src = self.resolve_val(value, remap);
                    let _ = writeln!(out, "  {} = add i64 {src}, 0", format_llvm_val(result));
                }
                MlirOp::ArithIntBin {
                    result,
                    op,
                    lhs,
                    rhs,
                    ty,
                } => {
                    let lop = match op {
                        ArithIntBinOp::AddI => "add",
                        ArithIntBinOp::SubI => "sub",
                        ArithIntBinOp::MulI => "mul",
                        ArithIntBinOp::DivSI => "sdiv",
                        ArithIntBinOp::RemSI => "srem",
                        ArithIntBinOp::AndI => "and",
                        ArithIntBinOp::OrI => "or",
                        ArithIntBinOp::XorI => "xor",
                        ArithIntBinOp::ShlI => "shl",
                        ArithIntBinOp::ShRSI => "ashr",
                        ArithIntBinOp::ShRUI => "lshr",
                    };
                    let l = self.resolve_val(lhs, remap);
                    let r = self.resolve_val(rhs, remap);
                    let ity = mlir_ty_to_llvm_ir(ty);
                    if self.executable
                        && *ty == MlirType::I64
                        && matches!(op, ArithIntBinOp::DivSI | ArithIntBinOp::RemSI)
                    {
                        let is_rem = *op == ArithIntBinOp::RemSI;
                        self.emit_checked_idiv(out, result, &l, &r, is_rem, cur_label);
                        continue;
                    }
                    let _ = writeln!(out, "  {} = {lop} {ity} {l}, {r}", format_llvm_val(result));
                }
                MlirOp::ArithFloatBin {
                    result,
                    op,
                    lhs,
                    rhs,
                    ty,
                } => {
                    let lop = match op {
                        ArithFloatBinOp::AddF => "fadd",
                        ArithFloatBinOp::SubF => "fsub",
                        ArithFloatBinOp::MulF => "fmul",
                        ArithFloatBinOp::DivF => "fdiv",
                    };
                    let l = self.resolve_val(lhs, remap);
                    let r = self.resolve_val(rhs, remap);
                    let fty = mlir_ty_to_llvm_ir(ty);
                    let _ = writeln!(out, "  {} = {lop} {fty} {l}, {r}", format_llvm_val(result));
                }
                MlirOp::CmpI {
                    result,
                    pred,
                    lhs,
                    rhs,
                    ty,
                } => {
                    let l = self.resolve_val(lhs, remap);
                    let r = self.resolve_val(rhs, remap);
                    let ity = mlir_ty_to_llvm_ir(ty);
                    let _ = writeln!(
                        out,
                        "  {} = icmp {pred} {ity} {l}, {r}",
                        format_llvm_val(result)
                    );
                }
                MlirOp::CmpF {
                    result,
                    pred,
                    lhs,
                    rhs,
                    ty,
                } => {
                    let l = self.resolve_val(lhs, remap);
                    let r = self.resolve_val(rhs, remap);
                    let fty = mlir_ty_to_llvm_ir(ty);
                    // A float `!=` holds for NaN operands, as Cranelift's `fcmp ne` does.
                    let pred = if self.executable && *pred == crate::dialect::CmpFPred::One {
                        "une".to_string()
                    } else {
                        pred.to_string()
                    };
                    let _ = writeln!(
                        out,
                        "  {} = fcmp {pred} {fty} {l}, {r}",
                        format_llvm_val(result)
                    );
                }
                MlirOp::MemRefAlloca { result, elem_ty } => {
                    let ety = mlir_ty_to_llvm_ir(elem_ty);
                    let align = llvm_align_for_ty(elem_ty);
                    let _ = writeln!(
                        out,
                        "  {} = alloca {ety}, align {align}",
                        format_llvm_val(result)
                    );
                }
                MlirOp::MemRefAlloc {
                    result,
                    size,
                    elem_ty,
                } => {
                    let sz = self.resolve_val(size, remap);
                    if *elem_ty == MlirType::I64 {
                        self.decls
                            .insert("declare ptr @avocet_par_alloc_list(i64)".to_string());
                        let _ = writeln!(
                            out,
                            "  {} = call ptr @avocet_par_alloc_list(i64 {sz})",
                            format_llvm_val(result)
                        );
                    } else {
                        self.decls
                            .insert("declare ptr @avocet_par_alloc_list_layout(i64, i64)".into());
                        let elem_size = llvm_size_for_ty(elem_ty).max(1);
                        let stride = elem_size.max(llvm_align_for_ty(elem_ty));
                        let _ = writeln!(
                            out,
                            "  {} = call ptr @avocet_par_alloc_list_layout(i64 {sz}, i64 {stride})",
                            format_llvm_val(result)
                        );
                    }
                }
                MlirOp::MemRefDim { result, memref, .. } => {
                    let m = self.resolve_val(memref, remap);
                    let field = self.fresh("list_len_ptr");
                    let len_offset = avocet_rt::AVOCET_LIST_LEN_OFFSET;
                    let _ = writeln!(
                        out,
                        "  {field} = getelementptr i8, ptr {m}, i64 {len_offset}\n  {} = load i64, ptr {field}, align 8{LIST_HEADER_TBAA}",
                        format_llvm_val(result)
                    );
                }
                MlirOp::MemRefLoad {
                    result,
                    memref,
                    indices,
                    elem_ty,
                    ..
                } => {
                    let m = self.resolve_val(memref, remap);
                    let ety = mlir_ty_to_llvm_ir(elem_ty);
                    let align = llvm_align_for_ty(elem_ty);
                    if let Some(idx) = indices.first() {
                        let iv = self.resolve_val(idx, remap);
                        if self.executable || *elem_ty == MlirType::I64 {
                            let stride = llvm_size_for_ty(elem_ty).max(align);
                            self.emit_list_load_inline(out, result, &m, &iv, elem_ty, stride);
                        } else {
                            self.decls.insert(
                                "declare void @avocet_list_get_bytes(ptr, i64, ptr, i64)".into(),
                            );
                            let size = llvm_size_for_ty(elem_ty).max(1);
                            let slot = self.fresh("list_load");
                            let _ = writeln!(
                                self.entry_allocas,
                                "  {slot} = alloca {ety}, align {align}"
                            );
                            let _ = writeln!(
                                out,
                                "  call void @avocet_list_get_bytes(ptr {m}, i64 {iv}, ptr {slot}, i64 {size})"
                            );
                            let _ = writeln!(
                                out,
                                "  {} = load {ety}, ptr {slot}, align {align}",
                                format_llvm_val(result)
                            );
                        }
                    } else {
                        let _ = writeln!(
                            out,
                            "  {} = load {ety}, ptr {m}, align {align}",
                            format_llvm_val(result)
                        );
                    }
                }
                MlirOp::MemRefStore {
                    value,
                    memref,
                    indices,
                    elem_ty,
                    ..
                } => {
                    let v = self.resolve_val(value, remap);
                    let m = self.resolve_val(memref, remap);
                    let ety = mlir_ty_to_llvm_ir(elem_ty);
                    let align = llvm_align_for_ty(elem_ty);
                    if let Some(idx) = indices.first() {
                        let iv = self.resolve_val(idx, remap);
                        if self.executable || *elem_ty == MlirType::I64 {
                            let data_offset = avocet_rt::AVOCET_LIST_DATA_OFFSET;
                            let stride = llvm_size_for_ty(elem_ty).max(align);
                            let data_field = self.fresh("list_data_ptr");
                            let data = self.fresh("list_data");
                            let offset = self.fresh("list_offset");
                            let elem = self.fresh("list_elem");
                            let _ = writeln!(
                                out,
                                "  {data_field} = getelementptr i8, ptr {m}, i64 {data_offset}\n  {data} = load ptr, ptr {data_field}, align 8{LIST_HEADER_TBAA}\n  {offset} = mul i64 {iv}, {stride}\n  {elem} = getelementptr i8, ptr {data}, i64 {offset}\n  store {ety} {v}, ptr {elem}, align {align}{LIST_ELEM_TBAA}"
                            );
                        } else {
                            self.decls.insert(
                                "declare void @avocet_list_set_bytes(ptr, i64, ptr, i64)".into(),
                            );
                            let size = llvm_size_for_ty(elem_ty).max(1);
                            let slot = self.fresh("list_store");
                            let _ = writeln!(
                                self.entry_allocas,
                                "  {slot} = alloca {ety}, align {align}"
                            );
                            let _ = writeln!(out, "  store {ety} {v}, ptr {slot}, align {align}");
                            let _ = writeln!(
                                out,
                                "  call void @avocet_list_set_bytes(ptr {m}, i64 {iv}, ptr {slot}, i64 {size})"
                            );
                        }
                    } else {
                        let _ = writeln!(out, "  store {ety} {v}, ptr {m}, align {align}");
                    }
                }
                MlirOp::MemRefDealloc { memref, .. } => {
                    self.decls
                        .insert("declare i1 @avocet_list_drop(ptr)".to_string());
                    let m = self.resolve_val(memref, remap);
                    let tmp = self.fresh("dealloc");
                    let _ = writeln!(out, "  {tmp} = call i1 @avocet_list_drop(ptr {m})");
                }
                MlirOp::AvocetAssume { cond, .. } => {
                    if self.executable {
                        self.emit_runtime_check(out, cond, PRECONDITION_TRAP | 1, cur_label, remap);
                    }
                    self.decls
                        .insert("declare void @llvm.assume(i1)".to_string());
                    let c = self.resolve_val(cond, remap);
                    let _ = writeln!(out, "  call void @llvm.assume(i1 {c})");
                    self.assume_count += 1;
                }
                MlirOp::AvocetAssert {
                    cond,
                    contract_kind,
                    ..
                } => {
                    // A struct invariant raises `E3014`, as Cranelift's check does (Week 97).
                    let trap = match contract_kind.as_str() {
                        "integer_overflow" => INTEGER_OVERFLOW_TRAP,
                        "division_by_zero" => DIVISION_BY_ZERO_TRAP,
                        "requires" => PRECONDITION_TRAP | 1,
                        "ensures" => POSTCONDITION_TRAP | 1,
                        kind if kind.starts_with("invariant:") => INVARIANT_TRAP | 1,
                        _ => 1,
                    };
                    self.emit_runtime_check(out, cond, trap, cur_label, remap);
                }
                MlirOp::AvocetDup { value, .. } => {
                    self.decls
                        .insert("declare void @avocet_dup(ptr)".to_string());
                    let v = self.resolve_val(value, remap);
                    let _ = writeln!(out, "  call void @avocet_dup(ptr {v})");
                }
                MlirOp::AvocetDrop {
                    value,
                    ty,
                    payload_size,
                    payload_align,
                    ..
                } => {
                    let v = self.resolve_val(value, remap);
                    let tmp = self.fresh("drop");
                    if let Some(symbol) = match ty {
                        MlirType::AvocetStr => Some("avocet_str_drop"),
                        // A list of scalars at any stride, `[Id<T>]` included (Week 97), frees
                        // its buffer (Week 95).
                        MlirType::MemRefDyn(elem) | MlirType::TensorDyn(elem)
                            if matches!(
                                **elem,
                                MlirType::I1
                                    | MlirType::I8
                                    | MlirType::I16
                                    | MlirType::I32
                                    | MlirType::I64
                                    | MlirType::I128
                                    | MlirType::F32
                                    | MlirType::F64
                            ) =>
                        {
                            Some("avocet_list_drop")
                        }
                        _ => None,
                    } {
                        self.decls.insert(format!("declare i1 @{symbol}(ptr)"));
                        let _ = writeln!(out, "  {tmp} = call i1 @{symbol}(ptr {v})");
                        continue;
                    }
                    self.decls
                        .insert("declare i1 @avocet_drop(ptr, i64, i64)".to_string());
                    let size = (*payload_size).max(1);
                    let align = (*payload_align).max(1);
                    let _ = writeln!(
                        out,
                        "  {tmp} = call i1 @avocet_drop(ptr {v}, i64 {size}, i64 {align})"
                    );
                }
                MlirOp::AvocetDropReuse {
                    result,
                    value,
                    payload_size,
                    payload_align,
                    ..
                } => {
                    let v = self.resolve_val(value, remap);
                    let layout = (*payload_size, *payload_align);
                    self.emit_drop_reuse_inline(out, result, &v, layout, cur_label);
                }
                MlirOp::AvocetAllocAt {
                    result,
                    token,
                    fields,
                    layout_attrs,
                    ..
                } => {
                    let tok = token
                        .as_ref()
                        .map_or_else(|| "null".to_string(), |t| self.resolve_val(t, remap));
                    let size = generic_int_attr(layout_attrs, "size").max(1);
                    let align = generic_int_attr(layout_attrs, "align").max(1);
                    let result_name = format_llvm_val(result);
                    if token.is_some() {
                        // Every non-null reuse token from `drop_reuse` (inline `header == 0`
                        // fast path or `avocet_drop_reuse[_sized]` slow path) already has a
                        // zeroed thread-local unpinned header, so we omit rewriting `-8(%tok)`.
                        let _ = writeln!(
                            out,
                            "  {result_name} = select i1 true, ptr {tok}, ptr {tok}"
                        );
                    } else {
                        self.decls
                            .insert("declare ptr @avocet_alloc_at(ptr, i64, i64)".to_string());
                        let _ = writeln!(
                            out,
                            "  {result_name} = call ptr @avocet_alloc_at(ptr null, i64 {size}, i64 {align})"
                        );
                    }
                    for (index, (_, value, ty)) in fields.iter().enumerate() {
                        if zero_sized_field(layout_attrs, index) {
                            continue;
                        }
                        let offset =
                            generic_int_attr(layout_attrs, &format!("field_offset_{index}"));
                        let value = self.resolve_val(value, remap);
                        let lty = mlir_ty_to_llvm_ir(ty);
                        let align = llvm_align_for_ty(ty);
                        let ptr = self.fresh("alloc_at_field");
                        let _ = writeln!(
                            out,
                            "  {ptr} = getelementptr i8, ptr {}, i64 {offset}\n  store {lty} {value}, ptr {ptr}, align {align}",
                            format_llvm_val(result)
                        );
                    }
                }
                MlirOp::AvocetPromoteAtomic { value, table, .. } if !table.is_empty() => {
                    self.decls
                        .insert("declare i64 @avocet_promote_value(ptr, ptr)".to_string());
                    let words: Vec<_> = table.iter().map(|word| format!("i64 {word}")).collect();
                    let constant = format!(
                        "internal constant [{} x i64] [{}], align 8",
                        words.len(),
                        words.join(", ")
                    );
                    let symbol = match self.dtors.get(&constant) {
                        Some(symbol) => symbol.clone(),
                        None => {
                            let symbol = format!("@avocet.capture.{}", self.dtors.len());
                            self.globals.push(format!("{symbol} = {constant}"));
                            self.dtors.insert(constant, symbol.clone());
                            symbol
                        }
                    };
                    let v = self.resolve_val(value, remap);
                    let promoted = self.fresh("promoted");
                    let _ = writeln!(
                        out,
                        "  {promoted} = call i64 @avocet_promote_value(ptr {v}, ptr {symbol})"
                    );
                }
                MlirOp::AvocetPromoteAtomic { value, .. } => {
                    self.decls
                        .insert("declare void @avocet_promote_atomic(ptr)".to_string());
                    let v = self.resolve_val(value, remap);
                    let _ = writeln!(out, "  call void @avocet_promote_atomic(ptr {v})");
                }
                MlirOp::FuncCall {
                    result,
                    callee,
                    args,
                } => {
                    let symbol = if self.executable {
                        native_user_symbol(callee)
                    } else {
                        format_llvm_sym(callee)
                    };
                    let mut arg_strs = Vec::with_capacity(args.len());
                    let param_tys = self.fn_sigs.get(callee).map(|(p, _)| p.clone());
                    for (index, (v, ty)) in args.iter().enumerate() {
                        let value = self.resolve_val(v, remap);
                        let param = param_tys.as_ref().and_then(|p| p.get(index));
                        if *ty != MlirType::I128 && param.is_some_and(|p| p == "{ i64, i64 }") {
                            // `none` for an `Id<T>?` parameter: the zero handle (Week 97).
                            arg_strs.push("{ i64, i64 } zeroinitializer".to_string());
                        } else if *ty == MlirType::I128 {
                            let pair = self.fresh("abi_arg");
                            emit_abi_pack_i128(out, &pair, &value);
                            arg_strs.push(format!("{{ i64, i64 }} {pair}"));
                        } else {
                            arg_strs.push(format!("{} {value}", mlir_ty_to_llvm_ir(ty)));
                        }
                    }
                    let expected_ret: String = self
                        .fn_sigs
                        .get(callee)
                        .map(|(_, r)| r.clone())
                        .unwrap_or_else(|| {
                            result
                                .as_ref()
                                .map_or_else(|| "void".into(), |(_, t)| llvm_abi_ty(t).into_owned())
                        });
                    match result {
                        Some((res, ty)) if expected_ret != "void" => {
                            if *ty == MlirType::I128 {
                                let pair = self.fresh("abi_ret");
                                let _ = writeln!(
                                    out,
                                    "  {pair} = call {expected_ret} {}({})",
                                    symbol,
                                    arg_strs.join(", ")
                                );
                                emit_abi_unpack_i128(out, &format_llvm_val(res), &pair);
                            } else {
                                let _ = writeln!(
                                    out,
                                    "  {} = call {expected_ret} {}({})",
                                    format_llvm_val(res),
                                    symbol,
                                    arg_strs.join(", ")
                                );
                            }
                        }
                        _ => {
                            let _ = writeln!(out, "  call void {symbol}({})", arg_strs.join(", "));
                        }
                    }
                }
                MlirOp::ScfIf {
                    cond,
                    then_ops,
                    else_ops,
                } => {
                    let c = self.resolve_val(cond, remap);
                    let id = self.tmp_seq;
                    self.tmp_seq += 1;
                    let then_lbl = format!("if_then_{id}");
                    let else_lbl = format!("if_else_{id}");
                    let end_lbl = format!("if_end_{id}");
                    if else_ops.is_empty() {
                        let then_traps = then_ops.last().is_some_and(|op| {
                            matches!(
                                op,
                                MlirOp::AvocetGeneric { op_name, .. }
                                    if op_name == "avocet.bounds_trap" || op_name == "avocet.trap"
                            )
                        });
                        let prof = if then_traps { UNLIKELY_BRANCH_PROF } else { "" };
                        let _ = writeln!(
                            out,
                            "  br i1 {c}, label %{then_lbl}, label %{end_lbl}{prof}"
                        );
                        let _ = writeln!(out, "{then_lbl}:");
                        let mut tl = then_lbl;
                        self.emit_ops(out, then_ops, &mut tl, remap);
                        if then_traps {
                            let _ = writeln!(out, "  unreachable");
                        } else {
                            let _ = writeln!(out, "  br label %{end_lbl}");
                        }
                    } else {
                        let _ = writeln!(out, "  br i1 {c}, label %{then_lbl}, label %{else_lbl}");
                        let _ = writeln!(out, "{then_lbl}:");
                        let mut tl = then_lbl;
                        self.emit_ops(out, then_ops, &mut tl, remap);
                        let _ = writeln!(out, "  br label %{end_lbl}");
                        let _ = writeln!(out, "{else_lbl}:");
                        let mut el = else_lbl;
                        self.emit_ops(out, else_ops, &mut el, remap);
                        let _ = writeln!(out, "  br label %{end_lbl}");
                    }
                    let _ = writeln!(out, "{end_lbl}:");
                    *cur_label = end_lbl;
                }
                MlirOp::ScfFor {
                    results,
                    iv,
                    lower,
                    upper,
                    step,
                    iter_args,
                    body_ops,
                    yield_vals,
                } => {
                    let id = self.tmp_seq;
                    self.tmp_seq += 1;
                    let entry_pred = cur_label.clone();
                    let hdr_lbl = format!("for_hdr_{id}");
                    let body_lbl = format!("for_body_{id}");
                    let latch_lbl = format!("for_latch_{id}");
                    let exit_lbl = format!("for_exit_{id}");

                    let lb = self.resolve_val(lower, remap);
                    let ub = self.resolve_val(upper, remap);
                    let st = self.resolve_val(step, remap);
                    let iv_name = format_llvm_val(iv);
                    let iv_next = format!("%for_iv_next_{id}");

                    // Pre-resolve initial iter_arg values before entering the header.
                    let resolved_inits: Vec<String> = iter_args
                        .iter()
                        .map(|(_, init_v, _)| self.resolve_val(init_v, remap))
                        .collect();

                    let _ = writeln!(out, "  br label %{hdr_lbl}");
                    let _ = writeln!(out, "{hdr_lbl}:");
                    let _ = writeln!(
                        out,
                        "  {iv_name} = phi i64 [ {lb}, %{entry_pred} ], [ {iv_next}, %{latch_lbl} ]"
                    );
                    for (idx, (arg_v, _, ty)) in iter_args.iter().enumerate() {
                        let lty = mlir_ty_to_llvm_ir(ty);
                        let yv = format!("%for_yield_{id}_{idx}");
                        let _ = writeln!(
                            out,
                            "  {} = phi {lty} [ {}, %{entry_pred} ], [ {yv}, %{latch_lbl} ]",
                            format_llvm_val(arg_v),
                            resolved_inits[idx]
                        );
                    }
                    let cmp = format!("%for_cmp_{id}");
                    let _ = writeln!(out, "  {cmp} = icmp slt i64 {iv_name}, {ub}");
                    let _ = writeln!(out, "  br i1 {cmp}, label %{body_lbl}, label %{exit_lbl}");

                    let _ = writeln!(out, "{body_lbl}:");
                    let mut bl = body_lbl;
                    self.emit_ops(out, body_ops, &mut bl, remap);
                    let _ = writeln!(out, "  br label %{latch_lbl}");

                    let _ = writeln!(out, "{latch_lbl}:");
                    for (idx, (value, ty)) in yield_vals.iter().enumerate() {
                        let value = self.resolve_val(value, remap);
                        let ty = mlir_ty_to_llvm_ir(ty);
                        let _ = writeln!(
                            out,
                            "  %for_yield_{id}_{idx} = select i1 true, {ty} {value}, {ty} {value}"
                        );
                    }
                    let _ = writeln!(out, "  {iv_next} = add nsw i64 {iv_name}, {st}");
                    let _ = writeln!(out, "  br label %{hdr_lbl}");

                    let _ = writeln!(out, "{exit_lbl}:");
                    // Bind loop results to header phi values (valid at exit!).
                    for (idx, (res_v, _)) in results.iter().enumerate() {
                        remap.insert(res_v.0.clone(), format_llvm_val(&iter_args[idx].0));
                    }
                    *cur_label = exit_lbl;
                }
                MlirOp::AffineFor {
                    results,
                    iv,
                    lower,
                    upper,
                    step,
                    iter_args,
                    body_ops,
                    yield_vals,
                } => {
                    let id = self.tmp_seq;
                    self.tmp_seq += 1;
                    let entry_pred = cur_label.clone();
                    let hdr_lbl = format!("aff_hdr_{id}");
                    let body_lbl = format!("aff_body_{id}");
                    let latch_lbl = format!("aff_latch_{id}");
                    let exit_lbl = format!("aff_exit_{id}");

                    let lb = self.resolve_val(lower, remap);
                    let ub = self.resolve_val(upper, remap);
                    let iv_name = format_llvm_val(iv);
                    let iv_next = format!("%aff_iv_next_{id}");

                    let resolved_inits: Vec<String> = iter_args
                        .iter()
                        .map(|(_, init_v, _)| self.resolve_val(init_v, remap))
                        .collect();

                    let _ = writeln!(out, "  br label %{hdr_lbl}");
                    let _ = writeln!(out, "{hdr_lbl}:");
                    let _ = writeln!(
                        out,
                        "  {iv_name} = phi i64 [ {lb}, %{entry_pred} ], [ {iv_next}, %{latch_lbl} ]"
                    );
                    for (idx, (arg_v, _, ty)) in iter_args.iter().enumerate() {
                        let lty = mlir_ty_to_llvm_ir(ty);
                        let yv = format_llvm_val(&yield_vals[idx].0);
                        let _ = writeln!(
                            out,
                            "  {} = phi {lty} [ {}, %{entry_pred} ], [ {yv}, %{latch_lbl} ]",
                            format_llvm_val(arg_v),
                            resolved_inits[idx]
                        );
                    }
                    let cmp = format!("%aff_cmp_{id}");
                    let _ = writeln!(out, "  {cmp} = icmp slt i64 {iv_name}, {ub}");
                    let _ = writeln!(out, "  br i1 {cmp}, label %{body_lbl}, label %{exit_lbl}");

                    let _ = writeln!(out, "{body_lbl}:");
                    let mut bl = body_lbl;
                    self.emit_ops(out, body_ops, &mut bl, remap);
                    let _ = writeln!(out, "  br label %{latch_lbl}");

                    let _ = writeln!(out, "{latch_lbl}:");
                    let _ = writeln!(out, "  {iv_next} = add nsw i64 {iv_name}, {step}");
                    let _ = writeln!(out, "  br label %{hdr_lbl}");

                    let _ = writeln!(out, "{exit_lbl}:");
                    for (idx, (res_v, _)) in results.iter().enumerate() {
                        remap.insert(res_v.0.clone(), format_llvm_val(&iter_args[idx].0));
                    }
                    *cur_label = exit_lbl;
                }
                MlirOp::VectorBroadcast {
                    result,
                    scalar,
                    scalar_ty,
                    vec_ty,
                } => {
                    let s = self.resolve_val(scalar, remap);
                    let sty = mlir_ty_to_llvm_ir(scalar_ty);
                    let vty = mlir_ty_to_llvm_ir(vec_ty);
                    let mask_ty = match vec_ty {
                        MlirType::Vector {
                            lanes, scalable, ..
                        } => {
                            if *scalable {
                                format!("<vscale x {lanes} x i32>")
                            } else {
                                format!("<{lanes} x i32>")
                            }
                        }
                        _ => "<4 x i32>".to_string(),
                    };
                    let ins = self.fresh("vsplat_ins");
                    let _ = writeln!(
                        out,
                        "  {ins} = insertelement {vty} poison, {sty} {s}, i64 0"
                    );
                    let _ = writeln!(
                        out,
                        "  {} = shufflevector {vty} {ins}, {vty} poison, {mask_ty} zeroinitializer",
                        format_llvm_val(result)
                    );
                }
                MlirOp::VectorLoad {
                    result,
                    memref,
                    indices,
                    vec_ty,
                    ..
                } => {
                    let m = self.resolve_val(memref, remap);
                    self.decls
                        .insert("declare ptr @avocet_list_data(ptr)".into());
                    let data = self.fresh("list_data");
                    let _ = writeln!(out, "  {data} = call ptr @avocet_list_data(ptr {m})");
                    let vty = mlir_ty_to_llvm_ir(vec_ty);
                    let elem_ty = vec_ty.element_type().unwrap_or(&MlirType::F32);
                    let ety = mlir_ty_to_llvm_ir(elem_ty);
                    let align = llvm_align_for_ty(elem_ty);
                    if let Some(idx) = indices.first() {
                        let iv = self.resolve_val(idx, remap);
                        let gep = self.fresh("vgep");
                        let _ = writeln!(
                            out,
                            "  {gep} = getelementptr inbounds {ety}, ptr {data}, i64 {iv}"
                        );
                        let _ = writeln!(
                            out,
                            "  {} = load {vty}, ptr {gep}, align {align}",
                            format_llvm_val(result)
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "  {} = load {vty}, ptr {data}, align {align}",
                            format_llvm_val(result)
                        );
                    }
                }
                MlirOp::VectorStore {
                    value,
                    memref,
                    indices,
                    vec_ty,
                    ..
                } => {
                    let v = self.resolve_val(value, remap);
                    let m = self.resolve_val(memref, remap);
                    self.decls
                        .insert("declare ptr @avocet_list_data(ptr)".into());
                    let data = self.fresh("list_data");
                    let _ = writeln!(out, "  {data} = call ptr @avocet_list_data(ptr {m})");
                    let vty = mlir_ty_to_llvm_ir(vec_ty);
                    let elem_ty = vec_ty.element_type().unwrap_or(&MlirType::F32);
                    let ety = mlir_ty_to_llvm_ir(elem_ty);
                    let align = llvm_align_for_ty(elem_ty);
                    if let Some(idx) = indices.first() {
                        let iv = self.resolve_val(idx, remap);
                        let gep = self.fresh("vgep");
                        let _ = writeln!(
                            out,
                            "  {gep} = getelementptr inbounds {ety}, ptr {data}, i64 {iv}"
                        );
                        let _ = writeln!(out, "  store {vty} {v}, ptr {gep}, align {align}");
                    } else {
                        let _ = writeln!(out, "  store {vty} {v}, ptr {data}, align {align}");
                    }
                }
                MlirOp::VectorFma {
                    result,
                    lhs,
                    rhs,
                    acc,
                    vec_ty,
                } => {
                    let vty = mlir_ty_to_llvm_ir(vec_ty);
                    let suf = llvm_vec_intrinsic_suffix(vec_ty);
                    self.decls.insert(format!(
                        "declare {vty} @llvm.fma.{suf}({vty}, {vty}, {vty})"
                    ));
                    let l = self.resolve_val(lhs, remap);
                    let r = self.resolve_val(rhs, remap);
                    let a = self.resolve_val(acc, remap);
                    let _ = writeln!(
                        out,
                        "  {} = call {vty} @llvm.fma.{suf}({vty} {l}, {vty} {r}, {vty} {a})",
                        format_llvm_val(result)
                    );
                }
                MlirOp::VectorReduction {
                    result,
                    kind,
                    vector,
                    vec_ty,
                    elem_ty,
                } => {
                    let vty = mlir_ty_to_llvm_ir(vec_ty);
                    let ety = mlir_ty_to_llvm_ir(elem_ty);
                    let suf = llvm_vec_intrinsic_suffix(vec_ty);
                    let v = self.resolve_val(vector, remap);
                    let is_float = matches!(elem_ty, MlirType::F32 | MlirType::F64);
                    if is_float {
                        let (intr, start) = match kind {
                            VectorReductionKind::Mul => ("fmul", "1.0"),
                            _ => ("fadd", "-0.0"),
                        };
                        self.decls.insert(format!(
                            "declare {ety} @llvm.vector.reduce.{intr}.{suf}({ety}, {vty})"
                        ));
                        let _ = writeln!(
                            out,
                            "  {} = call {ety} @llvm.vector.reduce.{intr}.{suf}({ety} {start}, {vty} {v})",
                            format_llvm_val(result)
                        );
                    } else {
                        let intr = match kind {
                            VectorReductionKind::Mul => "mul",
                            VectorReductionKind::Min => "smin",
                            VectorReductionKind::Max => "smax",
                            VectorReductionKind::Add => "add",
                        };
                        self.decls.insert(format!(
                            "declare {ety} @llvm.vector.reduce.{intr}.{suf}({vty})"
                        ));
                        let _ = writeln!(
                            out,
                            "  {} = call {ety} @llvm.vector.reduce.{intr}.{suf}({vty} {v})",
                            format_llvm_val(result)
                        );
                    }
                }
                MlirOp::VectorVscale { result } => {
                    self.decls
                        .insert("declare i64 @llvm.vscale.i64()".to_string());
                    let _ = writeln!(
                        out,
                        "  {} = call i64 @llvm.vscale.i64()",
                        format_llvm_val(result)
                    );
                }
                MlirOp::AvocetGeneric {
                    op_name,
                    result,
                    operands,
                    attrs,
                } => match op_name.as_str() {
                    "avocet.float_neg" => {
                        if let (Some((res, ty)), [(value, _)]) = (result, operands.as_slice())
                            && matches!(ty, MlirType::F32 | MlirType::F64)
                        {
                            let fty = mlir_ty_to_llvm_ir(ty);
                            let value = self.resolve_val(value, remap);
                            let _ =
                                writeln!(out, "  {} = fneg {fty} {value}", format_llvm_val(res));
                        }
                    }
                    "avocet.float_abs" | "avocet.float_sqrt" | "avocet.float_minmax" => {
                        if let (Some((res, ty)), operands) = (result, operands.as_slice()) {
                            let intrinsic = match (op_name.as_str(), ty, operands.len()) {
                                ("avocet.float_abs", MlirType::F32, 1) => "fabs",
                                ("avocet.float_abs", MlirType::F64, 1) => "fabs",
                                ("avocet.float_sqrt", MlirType::F32 | MlirType::F64, 1) => "sqrt",
                                ("avocet.float_minmax", MlirType::F32, 2)
                                | ("avocet.float_minmax", MlirType::F64, 2) => {
                                    if attrs
                                        .iter()
                                        .any(|(k, v)| k == "is_max" && *v == MlirAttr::Bool(true))
                                    {
                                        "maximum"
                                    } else {
                                        "minimum"
                                    }
                                }
                                _ => continue,
                            };
                            let suffix = if *ty == MlirType::F32 { "f32" } else { "f64" };
                            let fty = mlir_ty_to_llvm_ir(ty);
                            let name = format!("llvm.{intrinsic}.{suffix}");
                            let args = operands
                                .iter()
                                .map(|(v, _)| self.resolve_val(v, remap))
                                .collect::<Vec<_>>();
                            let arg_types = std::iter::repeat_n(fty.as_ref(), args.len())
                                .collect::<Vec<_>>()
                                .join(", ");
                            self.decls
                                .insert(format!("declare {fty} @{name}({arg_types})"));
                            let _ = writeln!(
                                out,
                                "  {} = call {fty} @{name}({})",
                                format_llvm_val(res),
                                args.iter()
                                    .map(|v| format!("{fty} {v}"))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            );
                        }
                    }
                    "avocet.checked_int" => {
                        if let (Some((res, _)), [(lhs, _), (rhs, _)]) =
                            (result, operands.as_slice())
                        {
                            let operation = attrs
                                .iter()
                                .find_map(|(key, value)| match value {
                                    MlirAttr::Str(v) if key == "operation" => Some(v.as_str()),
                                    _ => None,
                                })
                                .expect("checked integer operation");
                            let signed = attrs.iter().any(|(key, value)| {
                                key == "signed" && *value == MlirAttr::Bool(true)
                            });
                            let lhs = self.resolve_val(lhs, remap);
                            let rhs = self.resolve_val(rhs, remap);
                            self.emit_checked_int(
                                out, res, &lhs, &rhs, operation, signed, cur_label,
                            );
                        }
                    }
                    "avocet.checked_shift" => {
                        if let (Some((res, _)), [(lhs, _), (rhs, _)]) =
                            (result, operands.as_slice())
                        {
                            let attr = |name: &str| {
                                attrs
                                    .iter()
                                    .find_map(|(key, value)| {
                                        (key == name).then_some(match value {
                                            MlirAttr::Str(value) => value.as_str(),
                                            _ => "",
                                        })
                                    })
                                    .unwrap_or("")
                            };
                            let operation = attr("operation");
                            let value_ty = attr("value_type");
                            let count_ty = attr("count_type");
                            let width = generic_int_attr(attrs, "width") as u32;
                            let lhs = self.resolve_val(lhs, remap);
                            let rhs = self.resolve_val(rhs, remap);
                            self.emit_checked_shift(
                                out, res, &lhs, &rhs, operation, value_ty, count_ty, width,
                                cur_label,
                            );
                        }
                    }
                    "avocet.checked_clamp" => {
                        if let (Some((res, result_ty)), [(value, value_ty), (lo, _), (hi, _)]) =
                            (result, operands.as_slice())
                        {
                            let value_type = attrs
                                .iter()
                                .find_map(|(key, value)| match value {
                                    MlirAttr::Str(ty) if key == "value_type" => Some(ty.as_str()),
                                    _ => None,
                                })
                                .unwrap_or("");
                            let value = self.resolve_val(value, remap);
                            let lo = self.resolve_val(lo, remap);
                            let hi = self.resolve_val(hi, remap);
                            let bounds_proven_valid = attrs.iter().any(|(key, value)| {
                                key == "bounds_proven_valid" && *value == MlirAttr::Bool(true)
                            });
                            self.emit_checked_clamp(
                                out,
                                res,
                                result_ty,
                                &value,
                                &lo,
                                &hi,
                                value_ty,
                                value_type,
                                bounds_proven_valid,
                                cur_label,
                            );
                        }
                    }
                    "avocet.index_get" => {
                        if let (Some((res, ty)), [(list, _), (index, _)]) =
                            (result, operands.as_slice())
                        {
                            let list = self.resolve_val(list, remap);
                            let index = self.resolve_val(index, remap);
                            let stride = generic_int_attr(attrs, "stride");
                            let size = generic_int_attr(attrs, "elem_size");
                            if self.executable
                                && size == llvm_size_for_ty(ty) as i64
                                && stride == size
                            {
                                self.emit_list_load_inline(
                                    out,
                                    res,
                                    &list,
                                    &index,
                                    ty,
                                    stride as usize,
                                );
                                continue;
                            }
                            if *ty == MlirType::I64 {
                                self.decls
                                    .insert("declare i64 @avocet_list_get(ptr, i64)".into());
                                let _ = writeln!(
                                    out,
                                    "  {} = call i64 @avocet_list_get(ptr {list}, i64 {index})",
                                    format_llvm_val(res)
                                );
                                continue;
                            }
                            self.decls.insert(
                                "declare void @avocet_list_get_bytes(ptr, i64, ptr, i64)".into(),
                            );
                            let ty_ir = mlir_ty_to_llvm_ir(ty);
                            let align = llvm_align_for_ty(ty);
                            let size = generic_int_attr(attrs, "elem_size").max(0) as usize;
                            let size = if size == 0 {
                                llvm_size_for_ty(ty)
                            } else {
                                size
                            };
                            let slot = self.fresh("list_get");
                            let _ = writeln!(
                                self.entry_allocas,
                                "  {slot} = alloca {ty_ir}, align {align}"
                            );
                            let _ = writeln!(
                                out,
                                "  call void @avocet_list_get_bytes(ptr {list}, i64 {index}, ptr {slot}, i64 {size})"
                            );
                            let _ = writeln!(
                                out,
                                "  {} = load {ty_ir}, ptr {slot}, align {align}",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.c_strlen" | "avocet.str_from_c" => {
                        if let (Some((res, _)), [(view, _)]) = (result, operands.as_slice()) {
                            let view = self.resolve_val(view, remap);
                            let (symbol, ret) = if op_name == "avocet.c_strlen" {
                                ("avocet_c_strlen", "i64")
                            } else {
                                ("avocet_str_from_c", "ptr")
                            };
                            self.decls.insert(format!("declare {ret} @{symbol}(ptr)"));
                            let _ = writeln!(
                                out,
                                "  {} = call {ret} @{symbol}(ptr {view})",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.pool_new" if self.executable => {
                        if let (Some((res, _)), [(cap, _)]) = (result, operands.as_slice()) {
                            let cap = self.resolve_val(cap, remap);
                            self.emit_pool_new(out, res, &cap, attrs, cur_label);
                        }
                    }
                    "avocet.id_part" if self.executable => {
                        if let (Some((res, _)), [(id, _)]) = (result, operands.as_slice()) {
                            let id = self.resolve_val(id, remap);
                            let shift = if string_attr(attrs, "field") == Some("generation") {
                                32
                            } else {
                                0
                            };
                            let (high, word) = (self.fresh("id_shift"), self.fresh("id_word"));
                            let _ = writeln!(
                                out,
                                "  {high} = lshr i128 {id}, {shift}\n  {word} = trunc i128 {high} to i64\n  {} = and i64 {word}, 4294967295",
                                format_llvm_val(res)
                            );
                        }
                    }
                    op if self.executable && op.starts_with("avocet.pool.") => {
                        let resolved: Vec<(String, MlirType)> = operands
                            .iter()
                            .map(|(v, ty)| (self.resolve_val(v, remap), ty.clone()))
                            .collect();
                        let result = result.as_ref().map(|(r, t)| (r, t));
                        self.emit_pool_op(
                            out,
                            &op["avocet.pool.".len()..],
                            result,
                            &resolved,
                            attrs,
                            cur_label,
                        );
                    }
                    "avocet.map_len" if self.executable => {
                        if let (Some((res, _)), [(map, _)]) = (result, operands.as_slice()) {
                            self.decls.insert("declare i64 @avocet_map_len(ptr)".into());
                            let map = self.resolve_val(map, remap);
                            let _ = writeln!(
                                out,
                                "  {} = call i64 @avocet_map_len(ptr {map})",
                                format_llvm_val(res)
                            );
                        }
                    }
                    // A map literal: the map takes the keys and values MIR moves into it.
                    "avocet.map" if self.executable => {
                        if let Some((res, _)) = result {
                            self.decls
                                .insert("declare i32 @avocet_map_new_v1(i32, ptr, ptr)".into());
                            let map = format_llvm_val(res);
                            let key_kind = generic_int_attr(attrs, "key_kind");
                            let value_size = generic_int_attr(attrs, "value_size").max(0) as usize;
                            let value_align =
                                generic_int_attr(attrs, "value_align").max(1) as usize;
                            let value_release = string_attr(attrs, "value_release").unwrap_or("w");
                            let descriptor =
                                self.map_value_descriptor(value_size, value_align, value_release);
                            let slot = self.fresh("map_out");
                            let status = self.fresh("map_new_status");
                            let key_kind_i32 = self.fresh("map_key_kind");
                            let _ = writeln!(self.entry_allocas, "  {slot} = alloca ptr, align 8");
                            let _ = writeln!(
                                out,
                                "  {key_kind_i32} = trunc i64 {key_kind} to i32\n  {status} = call i32 @avocet_map_new_v1(i32 {key_kind_i32}, ptr {descriptor}, ptr {slot})"
                            );
                            let succeeded = self.fresh("map_new_ok");
                            let _ = writeln!(out, "  {succeeded} = icmp eq i32 {status}, 0");
                            self.emit_trap_unless(
                                out,
                                &succeeded,
                                avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
                                cur_label,
                            );
                            let _ = writeln!(out, "  {map} = load ptr, ptr {slot}, align 8");
                            for pair in operands.chunks(2) {
                                let [(key, key_ty), (value, value_ty)] = pair else {
                                    continue;
                                };
                                let key = self.resolve_val(key, remap);
                                let value = self.resolve_val(value, remap);
                                let value_ty = type_attr(attrs, "value_ty").unwrap_or(value_ty);
                                self.emit_map_insert_owned(
                                    out,
                                    &map,
                                    &key,
                                    key_ty,
                                    &value,
                                    value_ty,
                                    value_size,
                                    value_align,
                                    cur_label,
                                );
                            }
                        }
                    }
                    "avocet.map_get" if self.executable => {
                        if let (Some((res, ty)), [(map, _), (key, key_ty)]) =
                            (result, operands.as_slice())
                        {
                            let map = self.resolve_val(map, remap);
                            let key = self.resolve_val(key, remap);
                            let value_ty = type_attr(attrs, "value_ty").unwrap_or(ty);
                            let value_size = generic_int_attr(attrs, "value_size").max(0) as usize;
                            let value_align =
                                generic_int_attr(attrs, "value_align").max(1) as usize;
                            self.emit_map_read(
                                out,
                                res,
                                &map,
                                &key,
                                key_ty,
                                value_ty,
                                value_size,
                                value_align,
                                LlvmMapReadMode::Index,
                                cur_label,
                            );
                        }
                    }
                    "avocet.map_lookup_borrowed" if self.executable => {
                        if let (Some((res, ty)), [(map, _), (key, key_ty)]) =
                            (result, operands.as_slice())
                        {
                            let map = self.resolve_val(map, remap);
                            let key = self.resolve_val(key, remap);
                            let value_ty = type_attr(attrs, "value_ty").unwrap_or(ty);
                            let value_size = generic_int_attr(attrs, "value_size").max(0) as usize;
                            let value_align =
                                generic_int_attr(attrs, "value_align").max(1) as usize;
                            self.emit_map_lookup_borrowed(
                                out,
                                res,
                                &map,
                                &key,
                                key_ty,
                                value_ty,
                                value_size,
                                value_align,
                                cur_label,
                            );
                        }
                    }
                    "avocet.map_try_get" | "avocet.map_remove" if self.executable => {
                        if let (Some((res, result_ty)), [(map, _), (key, key_ty)]) =
                            (result, operands.as_slice())
                        {
                            let map = self.resolve_val(map, remap);
                            let key = self.resolve_val(key, remap);
                            let value_ty =
                                type_attr(attrs, "value_ty").unwrap_or(&MlirType::AvocetObj);
                            let value_size = generic_int_attr(attrs, "value_size").max(0) as usize;
                            let value_align =
                                generic_int_attr(attrs, "value_align").max(1) as usize;
                            let value_signed = bool_attr(attrs, "value_signed");
                            let niche_optional =
                                bool_attr(attrs, "niche_optional") || *result_ty == MlirType::I128;
                            let runtime_fn = if op_name == "avocet.map_try_get" {
                                "avocet_map_get_owned_v1"
                            } else {
                                "avocet_map_remove_owned_v1"
                            };
                            self.emit_map_read(
                                out,
                                res,
                                &map,
                                &key,
                                key_ty,
                                value_ty,
                                value_size,
                                value_align,
                                LlvmMapReadMode::Optional {
                                    runtime_fn,
                                    value_signed,
                                    niche_optional,
                                },
                                cur_label,
                            );
                        }
                    }
                    "avocet.map_contains" if self.executable => {
                        if let (Some((res, _)), [(map, _), (key, key_ty)]) =
                            (result, operands.as_slice())
                        {
                            self.decls
                                .insert("declare i64 @avocet_map_contains_v1(ptr, i64)".into());
                            let map = self.resolve_val(map, remap);
                            let key = self.resolve_val(key, remap);
                            let key = self.emit_bits_word(out, &key, key_ty);
                            let found = self.fresh("map_contains_found");
                            let _ = writeln!(
                                out,
                                "  {found} = call i64 @avocet_map_contains_v1(ptr {map}, i64 {key})\n  {} = icmp ne i64 {found}, 0",
                                format_llvm_val(res)
                            );
                        }
                    }
                    // `map.keys()`: a new owned list; string keys are fresh strings it owns.
                    "avocet.map_iter_storage" if self.executable => {
                        if let Some((res, _)) = result {
                            let bytes = crate::lower::MAP_CURSOR_BYTES;
                            let _ = writeln!(
                                self.entry_allocas,
                                "  {} = alloca [{bytes} x i8], align 8",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.map_iter_begin" | "avocet.map_iter_next" | "avocet.map_iter_end"
                        if self.executable =>
                    {
                        self.emit_map_iteration_step(
                            out, op_name, result, operands, cur_label, remap,
                        );
                    }
                    "avocet.map_iter_key" if self.executable => {
                        if let (Some((res, key_ty)), [(cursor, _)]) = (result, operands.as_slice())
                        {
                            let cursor = self.resolve_val(cursor, remap);
                            let res = format_llvm_val(res);
                            if *key_ty == MlirType::AvocetStr {
                                self.decls
                                    .insert("declare ptr @avocet_map_iter_str_key_v1(ptr)".into());
                                let key_bytes = self.map_cursor_output(out, &cursor, 1);
                                let bytes = self.fresh("map_iter_key_bytes");
                                let _ = writeln!(
                                    out,
                                    "  {bytes} = load ptr, ptr {key_bytes}, align 8
  {res} = call ptr @avocet_map_iter_str_key_v1(ptr {bytes})"
                                );
                            } else {
                                let key_word = self.map_cursor_output(out, &cursor, 0);
                                if *key_ty == MlirType::I1 {
                                    let word = self.fresh("map_iter_key_word");
                                    let _ = writeln!(
                                        out,
                                        "  {word} = load i64, ptr {key_word}, align 8
  {res} = icmp ne i64 {word}, 0"
                                    );
                                } else {
                                    let _ = writeln!(
                                        out,
                                        "  {res} = load i64, ptr {key_word}, align 8"
                                    );
                                }
                            }
                        }
                    }
                    "avocet.map_iter_value" if self.executable => {
                        if let (Some((res, ty)), [(cursor, _)]) = (result, operands.as_slice()) {
                            let cursor = self.resolve_val(cursor, remap);
                            let slot = self.map_cursor_output(out, &cursor, 3);
                            let size = generic_int_attr(attrs, "value_size") as usize;
                            let align = generic_int_attr(attrs, "value_align") as usize;
                            self.emit_borrowed_map_slot_load(out, res, ty, size, align, &slot);
                        }
                    }
                    "avocet.map_keys" if self.executable => {
                        if let (Some((res, _)), [(map, _)]) = (result, operands.as_slice()) {
                            self.decls
                                .insert("declare ptr @avocet_map_keys_v1(ptr, i64)".into());
                            let map = self.resolve_val(map, remap);
                            let stride = generic_int_attr(attrs, "stride");
                            let _ = writeln!(
                                out,
                                "  {} = call ptr @avocet_map_keys_v1(ptr {map}, i64 {stride})",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.map_insert" => {
                        if let [(map, _), (key, key_ty), (value, value_ty)] = operands.as_slice() {
                            let map = self.resolve_val(map, remap);
                            let key = self.resolve_val(key, remap);
                            let value = self.resolve_val(value, remap);
                            if bool_attr(attrs, "key_str") {
                                self.decls.insert("declare void @avocet_dup(ptr)".into());
                                let _ = writeln!(out, "  call void @avocet_dup(ptr {key})");
                            }
                            let value_ty = type_attr(attrs, "value_ty").unwrap_or(value_ty);
                            let value_size = generic_int_attr(attrs, "value_size").max(0) as usize;
                            let value_align =
                                generic_int_attr(attrs, "value_align").max(1) as usize;
                            self.emit_map_insert_owned(
                                out,
                                &map,
                                &key,
                                key_ty,
                                &value,
                                value_ty,
                                value_size,
                                value_align,
                                cur_label,
                            );
                        }
                    }
                    "avocet.index_set" => {
                        if let [(list, _), (index, _), (value, ty)] = operands.as_slice() {
                            let list = self.resolve_val(list, remap);
                            let index = self.resolve_val(index, remap);
                            let value = self.resolve_val(value, remap);
                            // The list takes the owned element and returns the one it
                            // displaces, released here (Week 97).
                            if let Some(layout) = string_attr(attrs, "release") {
                                self.decls.insert(
                                    "declare i64 @avocet_list_replace(ptr, i64, i64)".into(),
                                );
                                let word = self.fresh("elem");
                                let old = self.fresh("displaced");
                                let old_ptr = self.fresh("displaced");
                                let _ = writeln!(
                                    out,
                                    "  {word} = ptrtoint ptr {value} to i64\n  {old} = call i64 @avocet_list_replace(ptr {list}, i64 {index}, i64 {word})\n  {old_ptr} = inttoptr i64 {old} to ptr"
                                );
                                self.emit_drop_value(out, &old_ptr, layout);
                                continue;
                            }
                            if *ty == MlirType::I64 {
                                self.decls
                                    .insert("declare void @avocet_list_set(ptr, i64, i64)".into());
                                let _ = writeln!(
                                    out,
                                    "  call void @avocet_list_set(ptr {list}, i64 {index}, i64 {value})"
                                );
                                continue;
                            }
                            self.decls.insert(
                                "declare void @avocet_list_set_bytes(ptr, i64, ptr, i64)".into(),
                            );
                            let ty_ir = mlir_ty_to_llvm_ir(ty);
                            let align = llvm_align_for_ty(ty);
                            let size = generic_int_attr(attrs, "elem_size").max(0) as usize;
                            let size = if size == 0 {
                                llvm_size_for_ty(ty)
                            } else {
                                size
                            };
                            let slot = self.fresh("list_set");
                            let _ = writeln!(
                                self.entry_allocas,
                                "  {slot} = alloca {ty_ir}, align {align}"
                            );
                            let _ =
                                writeln!(out, "  store {ty_ir} {value}, ptr {slot}, align {align}");
                            let _ = writeln!(
                                out,
                                "  call void @avocet_list_set_bytes(ptr {list}, i64 {index}, ptr {slot}, i64 {size})"
                            );
                        }
                    }
                    "avocet.list_move" if self.executable => {
                        if let [(dst, _), (dst_index, _), (src, _), (src_index, _)] =
                            operands.as_slice()
                        {
                            let dst = self.resolve_val(dst, remap);
                            let dst_index = self.resolve_val(dst_index, remap);
                            let src = self.resolve_val(src, remap);
                            let src_index = self.resolve_val(src_index, remap);
                            if !bool_attr(attrs, "in_bounds") {
                                let line = generic_int_attr(attrs, "line");
                                let col = generic_int_attr(attrs, "col");
                                for (list, index) in [(&dst, &dst_index), (&src, &src_index)] {
                                    let len_ptr = self.fresh("move_len_ptr");
                                    let len = self.fresh("move_len");
                                    let valid = self.fresh("move_bounds");
                                    let ok = self.fresh("move_bounds_ok");
                                    let fail = self.fresh("move_bounds_fail");
                                    let trap = self.list_bounds_trap_call(index, &len, line, col);
                                    let _ = writeln!(
                                        out,
                                        "  {len_ptr} = getelementptr i8, ptr {list}, i64 {}\n  {len} = load i64, ptr {len_ptr}, align 8{LIST_HEADER_TBAA}\n  {valid} = icmp ult i64 {index}, {len}\n  br i1 {valid}, label {ok}, label {fail}\n{}:\n  {trap}\n  unreachable\n{}:",
                                        avocet_rt::AVOCET_LIST_LEN_OFFSET,
                                        fail.trim_start_matches('%'),
                                        ok.trim_start_matches('%')
                                    );
                                    *cur_label = ok;
                                }
                                self.bounds_trap_count += 2;
                            }
                            let dst_data_field = self.fresh("move_dst_data_ptr");
                            let dst_data = self.fresh("move_dst_data");
                            let dst_offset = self.fresh("move_dst_offset");
                            let dst_elem = self.fresh("move_dst_elem");
                            let src_data_field = self.fresh("move_src_data_ptr");
                            let src_data = self.fresh("move_src_data");
                            let src_offset = self.fresh("move_src_offset");
                            let src_elem = self.fresh("move_src_elem");
                            let word = self.fresh("move_word");
                            let _ = writeln!(
                                out,
                                "  {src_data_field} = getelementptr i8, ptr {src}, i64 {}\n  {src_data} = load ptr, ptr {src_data_field}, align 8{LIST_HEADER_TBAA}\n  {src_offset} = mul i64 {src_index}, 8\n  {src_elem} = getelementptr i8, ptr {src_data}, i64 {src_offset}\n  {word} = load i64, ptr {src_elem}, align 8{LIST_ELEM_TBAA}\n  {dst_data_field} = getelementptr i8, ptr {dst}, i64 {}\n  {dst_data} = load ptr, ptr {dst_data_field}, align 8{LIST_HEADER_TBAA}\n  {dst_offset} = mul i64 {dst_index}, 8\n  {dst_elem} = getelementptr i8, ptr {dst_data}, i64 {dst_offset}\n  store i64 {word}, ptr {dst_elem}, align 8{LIST_ELEM_TBAA}",
                                avocet_rt::AVOCET_LIST_DATA_OFFSET,
                                avocet_rt::AVOCET_LIST_DATA_OFFSET
                            );
                        }
                    }
                    "arith.select" if self.executable => {
                        if let (Some((res, ty)), [(cond, _), (yes, _), (no, _)]) =
                            (result, operands.as_slice())
                        {
                            let cond = self.resolve_val(cond, remap);
                            let yes = self.resolve_val(yes, remap);
                            let no = self.resolve_val(no, remap);
                            let ty = mlir_ty_to_llvm_ir(ty);
                            let _ = writeln!(
                                out,
                                "  {} = select i1 {cond}, {ty} {yes}, {ty} {no}",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.numeric_convert"
                        if self.executable && numeric_cast_target(attrs).is_some() =>
                    {
                        if let (Some((res, res_ty)), [(value, from)]) =
                            (result, operands.as_slice())
                        {
                            let v = self.resolve_val(value, remap);
                            // `time.secs_f64` is the one conversion that does not trap.
                            if attrs.iter().any(|(key, _)| key == "saturating") {
                                self.decls
                                    .insert("declare i64 @llvm.fptosi.sat.i64.f64(double)".into());
                                let _ = writeln!(
                                    out,
                                    "  {} = call i64 @llvm.fptosi.sat.i64.f64(double {v})",
                                    format_llvm_val(res)
                                );
                                continue;
                            }
                            let target =
                                numeric_cast_target(attrs).expect("validated numeric target");
                            let from_u64 = attrs.iter().any(|(key, value)| {
                                key == "from_u64" && matches!(value, MlirAttr::Bool(true))
                            });
                            self.emit_numeric_cast(
                                out,
                                (res, res_ty),
                                (&v, from),
                                &target,
                                from_u64,
                                cur_label,
                            );
                        }
                    }
                    "avocet.cmp_eq"
                        if self.executable
                            && matches!(
                                operands.as_slice(),
                                [(_, MlirType::AvocetStr), (_, MlirType::AvocetStr)]
                            ) =>
                    {
                        if let (Some((res, _)), [(left, _), (right, _)]) =
                            (result, operands.as_slice())
                        {
                            let l = self.resolve_val(left, remap);
                            let r = self.resolve_val(right, remap);
                            let op = string_attr(attrs, "op").unwrap_or("Eq");
                            let (symbol, pred) = match op {
                                "Eq" => ("avocet_str_eq", "ne"),
                                "Ne" => ("avocet_str_eq", "eq"),
                                "Lt" => ("avocet_str_cmp", "slt"),
                                "Le" => ("avocet_str_cmp", "sle"),
                                "Gt" => ("avocet_str_cmp", "sgt"),
                                _ => ("avocet_str_cmp", "sge"),
                            };
                            self.decls
                                .insert(format!("declare i64 @{symbol}(ptr, ptr)"));
                            let word = self.fresh("str_cmp");
                            let _ = writeln!(
                                out,
                                "  {word} = call i64 @{symbol}(ptr {l}, ptr {r})\n  {} = icmp {pred} i64 {word}, 0",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.none_eq"
                        if self.executable
                            && let (
                                Some((res, _)),
                                [(value, value_ty @ (MlirType::AvocetObj | MlirType::I128))],
                            ) = (result, operands.as_slice()) =>
                    {
                        let value = self.resolve_val(value, remap);
                        let pred = if bool_attr(attrs, "negate") {
                            "ne"
                        } else {
                            "eq"
                        };
                        if *value_ty == MlirType::I128 {
                            let _ = writeln!(
                                out,
                                "  {} = icmp {pred} i128 {value}, 0",
                                format_llvm_val(res)
                            );
                        } else {
                            let _ = writeln!(
                                out,
                                "  {} = icmp {pred} ptr {value}, null",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.map_eq"
                        if self.executable
                            && let (Some((res, _)), [(left, _), (right, _)]) =
                                (result, operands.as_slice()) =>
                    {
                        let left = self.resolve_val(left, remap);
                        let right = self.resolve_val(right, remap);
                        let Some(eq) = self.emit_map_eq(
                            out,
                            cur_label,
                            string_attr(attrs, "value_kind"),
                            string_attr(attrs, "value_fn"),
                            &left,
                            &right,
                            bool_attr(attrs, "negate"),
                        ) else {
                            continue;
                        };
                        let _ = writeln!(out, "  {} = or i1 {eq}, false", format_llvm_val(res));
                    }
                    "avocet.call_builtin"
                        if self.executable
                            && matches!(builtin_name(attrs), Some("Some" | "Ok" | "Err")) =>
                    {
                        // `Some`/`Ok`/`Err` own their argument: a 16-byte `[tag, word]` box
                        // (`avocet_tagged_new1`) or 24-byte `[tag, payload0, payload1]` box
                        // (`avocet_tagged_alloc(tag, 2)`).
                        if let (Some((res, _)), [(value, ty)]) = (result, operands.as_slice()) {
                            let v = self.resolve_val(value, remap);
                            let tag = i64::from(builtin_name(attrs) != Some("Ok"));
                            let box_size = attrs
                                .iter()
                                .find_map(|(k, attr)| match (k.as_str(), attr) {
                                    ("box_size", MlirAttr::Int(n)) => Some(*n),
                                    _ => None,
                                })
                                .unwrap_or(if *ty == MlirType::I128 { 24 } else { 16 });
                            let res_ir = format_llvm_val(res);
                            self.emit_tagged_box_new(out, &res_ir, box_size, tag, &v, ty);
                        }
                    }
                    "avocet.try_is_ok" if self.executable => {
                        if let (Some((res, _)), [(value, ty)]) = (result, operands.as_slice()) {
                            let v = self.resolve_val(value, remap);
                            let res = format_llvm_val(res);
                            if *ty == MlirType::I128 {
                                let _ = writeln!(out, "  {res} = icmp ne i128 {v}, 0");
                            } else if bool_attr(attrs, "optional") {
                                let _ = writeln!(out, "  {res} = icmp ne ptr {v}, null");
                            } else {
                                let tag = self.fresh("tag");
                                let _ = writeln!(
                                    out,
                                    "  {tag} = load i64, ptr {v}, align 8\n  {res} = icmp eq i64 {tag}, 0"
                                );
                            }
                        }
                    }
                    "avocet.variant_tag" | "avocet.variant_field" | "avocet.unwrap_try"
                        if self.executable =>
                    {
                        if let (Some((res, ty)), [(value, _)]) = (result, operands.as_slice()) {
                            let v = self.resolve_val(value, remap);
                            let offset = match op_name.as_str() {
                                "avocet.variant_tag" => 0,
                                "avocet.variant_field" => generic_int_attr(attrs, "offset"),
                                _ => 8,
                            };
                            self.emit_word_load(out, res, ty, &v, offset);
                            if op_name == "avocet.unwrap_try"
                                && let Some(layout) = string_attr(attrs, "box_layout")
                                && bool_attr(attrs, "payload_rc")
                            {
                                self.decls.insert("declare void @avocet_dup(ptr)".into());
                                let _ = writeln!(
                                    out,
                                    "  call void @avocet_dup(ptr {})",
                                    format_llvm_val(res)
                                );
                                self.emit_drop_value(out, &v, layout);
                            }
                        }
                    }
                    "avocet.propagate_try" if self.executable => {
                        if let (Some((res, ty)), [(value, _)]) = (result, operands.as_slice()) {
                            let lty = mlir_ty_to_llvm_ir(ty);
                            if bool_attr(attrs, "optional") {
                                let v = llvm_zero_literal(&lty);
                                let _ = writeln!(
                                    out,
                                    "  {} = select i1 true, {lty} {v}, {lty} {v}",
                                    format_llvm_val(res)
                                );
                            } else if let (Some(dst_size), Some(source_layout), Some(err_ty)) = (
                                attrs.iter().find_map(|(k, attr)| match (k.as_str(), attr) {
                                    ("target_box_size", MlirAttr::Int(n)) => Some(*n),
                                    _ => None,
                                }),
                                string_attr(attrs, "source_layout"),
                                type_attr(attrs, "err_ty"),
                            ) {
                                let v = self.resolve_val(value, remap);
                                let err_name = self.fresh("prop_err");
                                let err_val =
                                    MlirValue(err_name.trim_start_matches('%').to_string());
                                self.emit_word_load(out, &err_val, err_ty, &v, 8);
                                let err_ir = format_llvm_val(&err_val);
                                if bool_attr(attrs, "err_rc") {
                                    self.decls.insert("declare void @avocet_dup(ptr)".into());
                                    let _ = writeln!(out, "  call void @avocet_dup(ptr {err_ir})");
                                }
                                self.emit_drop_value(out, &v, source_layout);
                                let res_ir = format_llvm_val(res);
                                self.emit_tagged_box_new(
                                    out, &res_ir, dst_size, 1, &err_ir, err_ty,
                                );
                            } else {
                                let v = self.resolve_val(value, remap);
                                let _ = writeln!(
                                    out,
                                    "  {} = select i1 true, {lty} {v}, {lty} {v}",
                                    format_llvm_val(res)
                                );
                            }
                        }
                    }
                    "avocet.drop_value" => {
                        if let ([(value, _)], Some(layout)) =
                            (operands.as_slice(), string_attr(attrs, "layout"))
                        {
                            let v = self.resolve_val(value, remap);
                            self.emit_drop_value(out, &v, layout);
                        }
                    }
                    // A reused record releases the heap fields its new value does not keep
                    // (Week 97); a null token reuses nothing.
                    "avocet.reuse_release" => {
                        let fields = string_attr(attrs, "fields")
                            .and_then(|f| serde_json::from_str::<Vec<(usize, String)>>(f).ok());
                        if let ([(token, _)], Some(fields)) = (operands.as_slice(), fields) {
                            let tok = self.resolve_val(token, remap);
                            let reused = self.fresh("reused");
                            let id = self.tmp_seq;
                            self.tmp_seq += 1;
                            let (release, done) =
                                (format!("reuse_release_{id}"), format!("reuse_done_{id}"));
                            let _ = writeln!(
                                out,
                                "  {reused} = icmp ne ptr {tok}, null\n  br i1 {reused}, label %{release}, label %{done}\n{release}:"
                            );
                            for (offset, layout) in &fields {
                                let (slot, child) =
                                    (self.fresh("reuse_slot"), self.fresh("reuse_old"));
                                let _ = writeln!(
                                    out,
                                    "  {slot} = getelementptr i8, ptr {tok}, i64 {offset}\n  {child} = load ptr, ptr {slot}, align 8"
                                );
                                self.emit_drop_value(out, &child, layout);
                            }
                            let _ = writeln!(out, "  br label %{done}\n{done}:");
                            *cur_label = done;
                        }
                    }
                    "avocet.utf8_byte" | "avocet.utf8_char" => {
                        if let (Some((res, _)), [(text, _), (index, _)]) =
                            (result, operands.as_slice())
                        {
                            let text = self.resolve_val(text, remap);
                            let index = self.resolve_val(index, remap);
                            let res = format_llvm_val(res);
                            if op_name == "avocet.utf8_byte" {
                                let data = self.fresh("utf8_data");
                                let address = self.fresh("utf8_address");
                                let byte = self.fresh("utf8_byte");
                                let _ = writeln!(
                                    out,
                                    "  {data} = getelementptr i8, ptr {text}, i64 8\n  {address} = getelementptr i8, ptr {data}, i64 {index}\n  {byte} = load i8, ptr {address}, align 1\n  {res} = zext i8 {byte} to i64"
                                );
                            } else {
                                self.decls
                                    .insert("declare ptr @avocet_str_utf8_char(ptr, i64)".into());
                                let _ = writeln!(
                                    out,
                                    "  {res} = call ptr @avocet_str_utf8_char(ptr {text}, i64 {index})"
                                );
                            }
                        }
                    }
                    "avocet.str_method" => {
                        let method = string_attr(attrs, "method").unwrap_or_default();
                        if let (Some((res, _)), Some((symbol, params, ret))) =
                            (result, str_method_sig(method))
                        {
                            let ret_ir = match ret {
                                "bool" => "i64",
                                "list" => "ptr",
                                _ => ret,
                            };
                            let mut decl_params = vec!["ptr"];
                            decl_params.extend_from_slice(params);
                            self.decls.insert(format!(
                                "declare {ret_ir} @{symbol}({})",
                                decl_params.join(", ")
                            ));
                            let args: Vec<String> = operands
                                .iter()
                                .zip(&decl_params)
                                .map(|((v, _), ty)| format!("{ty} {}", self.resolve_val(v, remap)))
                                .collect();
                            let res = format_llvm_val(res);
                            if ret == "bool" {
                                let word = self.fresh("str_word");
                                let _ = writeln!(
                                    out,
                                    "  {word} = call i64 @{symbol}({})\n  {res} = icmp ne i64 {word}, 0",
                                    args.join(", ")
                                );
                            } else {
                                let _ = writeln!(
                                    out,
                                    "  {res} = call {ret_ir} @{symbol}({})",
                                    args.join(", ")
                                );
                            }
                        }
                    }
                    // `parts.join(sep)` over `[str]`: a fresh string; both operands are borrowed.
                    "avocet.str_join" => {
                        if let (Some((res, _)), [(list, _), (sep, _)]) =
                            (result, operands.as_slice())
                        {
                            self.decls
                                .insert("declare ptr @avocet_str_join(ptr, ptr)".into());
                            let list = self.resolve_val(list, remap);
                            let sep = self.resolve_val(sep, remap);
                            let _ = writeln!(
                                out,
                                "  {} = call ptr @avocet_str_join(ptr {list}, ptr {sep})",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.str_interp" if self.executable => {
                        if let Some((res, _)) = result {
                            self.emit_str_interp(out, res, operands, remap);
                        }
                    }
                    "avocet.str_concat" | "avocet.str_append_owned" => {
                        if let (Some((res, _)), [(left, _), (right, _)]) =
                            (result, operands.as_slice())
                        {
                            let function = if op_name == "avocet.str_append_owned" {
                                "avocet_str_append_owned"
                            } else {
                                "avocet_str_concat"
                            };
                            self.decls
                                .insert(format!("declare ptr @{function}(ptr, ptr)"));
                            let left = self.resolve_val(left, remap);
                            let right = self.resolve_val(right, remap);
                            let _ = writeln!(
                                out,
                                "  {} = call ptr @{function}(ptr {left}, ptr {right})",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.list_slice" if self.executable => {
                        if let (Some((res, _)), [(list, _), (start, _), (end, _)]) =
                            (result, operands.as_slice())
                        {
                            self.decls
                                .insert("declare ptr @avocet_list_slice(ptr, i64, i64)".into());
                            let list = self.resolve_val(list, remap);
                            let start = self.resolve_val(start, remap);
                            let end = self.resolve_val(end, remap);
                            let _ = writeln!(
                                out,
                                "  {} = call ptr @avocet_list_slice(ptr {list}, i64 {start}, i64 {end})",
                                format_llvm_val(res)
                            );
                            if attrs.iter().any(|(key, value)| {
                                key == "dup_elements" && matches!(value, MlirAttr::Bool(true))
                            }) {
                                self.decls
                                    .insert("declare void @avocet_list_dup_elems(ptr)".into());
                                let _ = writeln!(
                                    out,
                                    "  call void @avocet_list_dup_elems(ptr {})",
                                    format_llvm_val(res)
                                );
                            }
                        }
                    }
                    "avocet.rt_call" if self.executable => {
                        self.emit_rt_call(out, result, operands, attrs, remap);
                    }
                    "avocet.par_runtime" if self.executable => {
                        let (res, ty) = result.as_ref().expect("validated par runtime result");
                        let symbol =
                            string_attr(attrs, "symbol").expect("validated par runtime symbol");
                        let ret = mlir_ty_to_llvm_ir(ty);
                        let param_types: Vec<_> = operands
                            .iter()
                            .map(|(_, ty)| mlir_ty_to_llvm_ir(ty))
                            .collect();
                        self.decls.insert(format!(
                            "declare {ret} @{symbol}({})",
                            param_types.join(", ")
                        ));
                        let args: Vec<_> = operands
                            .iter()
                            .zip(param_types)
                            .map(|((value, _), ty)| {
                                format!("{ty} {}", self.resolve_val(value, remap))
                            })
                            .collect();
                        let _ = writeln!(
                            out,
                            "  {} = call {ret} @{symbol}({})",
                            format_llvm_val(res),
                            args.join(", ")
                        );
                    }
                    "avocet.async_exit_none" if self.in_async_poll => {
                        self.async_exit_none = true;
                    }
                    "avocet.task_sleep_ms" if self.in_async_poll => {
                        if let [(delay, _)] = operands.as_slice() {
                            let state = generic_int_attr(attrs, "state");
                            let delay = self.resolve_val(delay, remap);
                            let pos = self.fresh("sleep_pos");
                            let suspend_lbl = format!("async_suspend_{state}");
                            let resume_lbl = format!("async_resume_{state}");
                            let _ = writeln!(
                                out,
                                "  store i64 {state}, ptr %async_state_ptr, align 8\n  {pos} = icmp sgt i64 {delay}, 0\n  br i1 {pos}, label %{suspend_lbl}, label %{resume_lbl}\n{suspend_lbl}:\n  ret i64 {delay}\n{resume_lbl}:"
                            );
                            *cur_label = resume_lbl;
                        }
                    }
                    "avocet.task_await" if self.executable => {
                        if let (Some((res, res_ty)), [(handle, _)]) = (result, operands.as_slice())
                        {
                            self.emit_task_await(
                                out,
                                res,
                                res_ty,
                                handle,
                                bool_attr(attrs, "dup_result"),
                                cur_label,
                                remap,
                            );
                        }
                    }
                    "avocet.task_spawn" | "avocet.task_timeout" if self.executable => {
                        if let Some((res, res_ty)) = result {
                            self.emit_task_spawn_or_timeout(
                                out,
                                op_name == "avocet.task_timeout",
                                res,
                                res_ty,
                                operands,
                                attrs,
                                cur_label,
                                remap,
                            );
                        }
                    }
                    "avocet.call_builtin"
                        if matches!(builtin_name(attrs), Some("$print" | "$println")) =>
                    {
                        if let [(operand, ty)] = operands.as_slice() {
                            self.emit_print(
                                out,
                                operand,
                                ty,
                                builtin_name(attrs) == Some("$println"),
                                remap,
                            );
                        }
                        if let Some((res, ty)) = result {
                            let ty = mlir_ty_to_llvm_ir(ty);
                            let zero = llvm_zero_literal(&ty);
                            let _ = writeln!(
                                out,
                                "  {} = select i1 true, {ty} {zero}, {ty} {zero}",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.const_str" => {
                        if let (Some((res, _)), Some(value)) = (result, string_attr(attrs, "value"))
                        {
                            self.emit_string(out, res, value);
                        }
                    }
                    // A stack-promoted list literal: a list object in the frame with a static
                    // header (no drop releases it) and its elements inline at their `stride`, as
                    // Cranelift builds it.
                    "avocet.stack_list" if self.executable => {
                        if let Some((res, _)) = result {
                            let n = operands.len() as i64;
                            let stride = attrs
                                .iter()
                                .find_map(|(key, value)| match value {
                                    MlirAttr::Int(v) if key == "stride" => Some(*v),
                                    _ => None,
                                })
                                .unwrap_or(8);
                            let stack = self.fresh("stack_list");
                            let _ = writeln!(
                                self.entry_allocas,
                                "  {stack} = alloca [{} x i8], align 8",
                                48 + stride * n
                            );
                            let header = avocet_rt::ObjHeader::new_static_const().load_raw();
                            let list = format_llvm_val(res);
                            let data = self.fresh("stack_data");
                            let _ = writeln!(
                                out,
                                "  store i64 {header}, ptr {stack}, align 8\n  {list} = getelementptr i8, ptr {stack}, i64 8\n  {data} = getelementptr i8, ptr {stack}, i64 48"
                            );
                            for (offset, value) in [
                                (0, n.to_string()),
                                (8, n.to_string()),
                                (24, "0".to_string()),
                                (32, stride.to_string()),
                            ] {
                                let slot = self.fresh("stack_field");
                                let _ = writeln!(
                                    out,
                                    "  {slot} = getelementptr i8, ptr {list}, i64 {offset}\n  store i64 {value}, ptr {slot}, align 8"
                                );
                            }
                            let slot = self.fresh("stack_field");
                            let _ = writeln!(
                                out,
                                "  {slot} = getelementptr i8, ptr {list}, i64 16\n  store ptr {data}, ptr {slot}, align 8"
                            );
                            // An element of size 0 (`()`) has no bytes to store.
                            let zero_sized = find_int_attr(attrs, "elem_size") == Some(0);
                            for (i, (value, ty)) in operands.iter().enumerate() {
                                if zero_sized {
                                    break;
                                }
                                let v = self.resolve_val(value, remap);
                                let slot = self.fresh("stack_elem");
                                let _ = writeln!(
                                    out,
                                    "  {slot} = getelementptr i8, ptr {data}, i64 {}\n  store {} {v}, ptr {slot}, align {}",
                                    stride * i as i64,
                                    mlir_ty_to_llvm_ir(ty),
                                    stride.min(8)
                                );
                            }
                        }
                    }
                    "avocet.zero" if self.executable => {
                        if let Some((res, ty)) = result {
                            let lty = mlir_ty_to_llvm_ir(ty);
                            let zero = llvm_zero_literal(&lty);
                            let _ = writeln!(
                                out,
                                "  {} = select i1 true, {lty} {zero}, {lty} {zero}",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.alloc_list" => {
                        let (res, _) = result.as_ref().expect("verified list allocation");
                        self.emit_list_init(out, res, operands, attrs, remap);
                    }
                    "avocet.list_push" => match operands.as_slice() {
                        [(list, list_ty), (value, MlirType::I64)]
                            if !self.executable
                                || (word_stride(attrs)
                                    && matches!(list_ty, MlirType::TensorDyn(e) | MlirType::MemRefDyn(e)
                                        if **e == MlirType::I64)) =>
                        {
                            self.decls
                                .insert("declare void @avocet_list_push(ptr, i64)".into());
                            let list = self.resolve_val(list, remap);
                            let value = self.resolve_val(value, remap);
                            self.emit_list_push_inline(out, &list, &value, cur_label);
                        }
                        // An `Id<T>` element: its 16 bytes (Week 97).
                        [(list, _), (value, MlirType::I128)] if self.executable => {
                            self.decls.insert(
                                "declare void @avocet_list_push_bytes(ptr, ptr, i64)".into(),
                            );
                            let list = self.resolve_val(list, remap);
                            let value = self.resolve_val(value, remap);
                            let slot = self.fresh("push_id");
                            let _ = writeln!(self.entry_allocas, "  {slot} = alloca i128, align 8");
                            let _ = writeln!(
                                out,
                                "  store i128 {value}, ptr {slot}, align 8\n  call void @avocet_list_push_bytes(ptr {list}, ptr {slot}, i64 16)"
                            );
                        }
                        // A narrow or boxed element: the runtime stores the low `stride`
                        // bytes of the value's word (Week 95).
                        [(list, _), (value, ty)] if self.executable => {
                            self.decls
                                .insert("declare void @avocet_list_push(ptr, i64)".into());
                            let list = self.resolve_val(list, remap);
                            let value = self.resolve_val(value, remap);
                            let word = self.emit_bits_word(out, &value, ty);
                            let _ = writeln!(
                                out,
                                "  call void @avocet_list_push(ptr {list}, i64 {word})"
                            );
                        }
                        _ => {}
                    },
                    "avocet.list_insert" => {
                        if let [(list, _), (index, _), (value, value_ty)] = operands.as_slice() {
                            self.decls.insert(
                                "declare i64 @avocet_list_insert_bytes(ptr, i64, ptr, i64)".into(),
                            );
                            self.decls
                                .insert("declare i64 @avocet_list_len(ptr)".into());
                            let list = self.resolve_val(list, remap);
                            let index = self.resolve_val(index, remap);
                            let value = self.resolve_val(value, remap);
                            let value_ty_ir = mlir_ty_to_llvm_ir(value_ty);
                            let align = llvm_align_for_ty(value_ty);
                            let size = generic_int_attr(attrs, "elem_size").max(1);
                            let slot = self.fresh("list_insert_value");
                            let status = self.fresh("list_insert_status");
                            let ok = self.fresh("list_insert_ok");
                            let len = self.fresh("list_insert_len");
                            let good = self.fresh("list_insert_good");
                            let fail = self.fresh("list_insert_fail");
                            let trap = self.list_bounds_trap_call(&index, &len, 0, 0);
                            let _ = writeln!(
                                self.entry_allocas,
                                "  {slot} = alloca {value_ty_ir}, align {align}"
                            );
                            let _ = writeln!(
                                out,
                                "  store {value_ty_ir} {value}, ptr {slot}, align {align}\n  {status} = call i64 @avocet_list_insert_bytes(ptr {list}, i64 {index}, ptr {slot}, i64 {size})\n  {ok} = icmp eq i64 {status}, 1\n  br i1 {ok}, label {good}, label {fail}{LIKELY_BRANCH_PROF}\n{}:\n  {len} = call i64 @avocet_list_len(ptr {list})\n  {trap}\n  unreachable\n{}:",
                                fail.trim_start_matches('%'),
                                good.trim_start_matches('%'),
                            );
                            *cur_label = good.trim_start_matches('%').to_string();
                        }
                    }
                    "avocet.list_remove" | "avocet.list_pop" => {
                        let is_pop = op_name == "avocet.list_pop";
                        if let Some((result_value, result_ty)) = result {
                            let list_operand = operands.first().expect("list mutation receiver");
                            let list = self.resolve_val(&list_operand.0, remap);
                            let index = if is_pop {
                                self.decls
                                    .insert("declare i64 @avocet_list_len(ptr)".into());
                                let len = self.fresh("list_pop_len");
                                let index = self.fresh("list_pop_index");
                                let _ = writeln!(
                                    out,
                                    "  {len} = call i64 @avocet_list_len(ptr {list})\n  {index} = sub i64 {len}, 1"
                                );
                                index
                            } else {
                                let index_operand = operands.get(1).expect("List.remove index");
                                self.resolve_val(&index_operand.0, remap)
                            };
                            let elem_ty = string_attr(attrs, "elem_ty").unwrap_or("ptr");
                            let elem_ty_ir = match elem_ty {
                                "i1" | "i8" | "i16" | "i32" | "i64" | "i128" | "float"
                                | "double" => elem_ty,
                                _ => "ptr",
                            };
                            let size = generic_int_attr(attrs, "elem_size").max(1);
                            self.decls.insert(
                                "declare i64 @avocet_list_remove_bytes(ptr, i64, ptr, i64)".into(),
                            );
                            let slot = self.fresh("list_remove_value");
                            let status = self.fresh("list_remove_status");
                            let _ = writeln!(
                                self.entry_allocas,
                                "  {slot} = alloca {elem_ty_ir}, align {}",
                                if elem_ty_ir == "i128" {
                                    8
                                } else {
                                    llvm_align_for_ty(&MlirType::I64)
                                }
                            );
                            let _ = writeln!(
                                out,
                                "  {status} = call i64 @avocet_list_remove_bytes(ptr {list}, i64 {index}, ptr {slot}, i64 {size})"
                            );
                            if *result_ty == MlirType::I128 {
                                let _ = writeln!(
                                    out,
                                    "  {} = load i128, ptr {slot}, align 8",
                                    format_llvm_val(result_value)
                                );
                            } else if elem_ty_ir == "i128" {
                                self.decls
                                    .insert("declare ptr @avocet_tagged_alloc(i64, i64)".into());
                                let some = self.fresh("list_remove_some");
                                let none = self.fresh("list_remove_none");
                                let join = self.fresh("list_remove_join");
                                let found = self.fresh("list_remove_found");
                                let value = self.fresh("list_remove_payload");
                                let boxed = self.fresh("list_remove_box");
                                let payload_slot = self.fresh("list_remove_slot");
                                let _ = writeln!(
                                    out,
                                    "  {found} = icmp eq i64 {status}, 1\n  br i1 {found}, label {some}, label {none}\n{}:\n  {value} = load i128, ptr {slot}, align 8\n  {boxed} = call ptr @avocet_tagged_alloc(i64 1, i64 2)\n  {payload_slot} = getelementptr i8, ptr {boxed}, i64 8\n  store i128 {value}, ptr {payload_slot}, align 8\n  br label {join}\n{}:\n  br label {join}\n{}:\n  {} = phi ptr [ {boxed}, {some} ], [ null, {none} ]",
                                    some.trim_start_matches('%'),
                                    none.trim_start_matches('%'),
                                    join.trim_start_matches('%'),
                                    format_llvm_val(result_value),
                                );
                                *cur_label = join.trim_start_matches('%').to_string();
                            } else {
                                self.decls
                                    .insert("declare ptr @avocet_tagged_new1(i64, i64)".into());
                                let some = self.fresh("list_remove_some");
                                let none = self.fresh("list_remove_none");
                                let join = self.fresh("list_remove_join");
                                let found = self.fresh("list_remove_found");
                                let value = self.fresh("list_remove_payload");
                                let boxed = self.fresh("list_remove_box");
                                let word = self.fresh("list_remove_word");
                                let word_conversion = match elem_ty_ir {
                                    "ptr" => format!("{word} = ptrtoint ptr {value} to i64"),
                                    "double" => format!("{word} = bitcast double {value} to i64"),
                                    "float" => {
                                        let bits = self.fresh("list_remove_bits32");
                                        format!(
                                            "{bits} = bitcast float {value} to i32\n  {word} = zext i32 {bits} to i64"
                                        )
                                    }
                                    "i64" => format!("{word} = add i64 {value}, 0"),
                                    _ => {
                                        let signed = matches!(
                                            string_attr(attrs, "elem_avocet_ty"),
                                            Some("i8" | "i16" | "i32")
                                        );
                                        let ext = if signed { "sext" } else { "zext" };
                                        format!("{word} = {ext} {elem_ty_ir} {value} to i64")
                                    }
                                };
                                let _ = writeln!(
                                    out,
                                    "  {found} = icmp eq i64 {status}, 1\n  br i1 {found}, label {some}, label {none}\n{}:\n  {value} = load {elem_ty_ir}, ptr {slot}, align 8\n  {word_conversion}\n  {boxed} = call ptr @avocet_tagged_new1(i64 1, i64 {word})\n  br label {join}\n{}:\n  br label {join}\n{}:\n  {} = phi ptr [ {boxed}, {some} ], [ null, {none} ]",
                                    some.trim_start_matches('%'),
                                    none.trim_start_matches('%'),
                                    join.trim_start_matches('%'),
                                    format_llvm_val(result_value),
                                );
                                *cur_label = join.trim_start_matches('%').to_string();
                            }
                        }
                    }
                    "avocet.list_clear" => {
                        if let [(list, _)] = operands.as_slice() {
                            self.decls
                                .insert("declare i64 @avocet_list_len(ptr)".into());
                            self.decls.insert(
                                "declare i64 @avocet_list_remove_bytes(ptr, i64, ptr, i64)".into(),
                            );
                            let list = self.resolve_val(list, remap);
                            let elem_ty = string_attr(attrs, "elem_ty").unwrap_or("ptr");
                            let elem_ty_ir = match elem_ty {
                                "i1" | "i8" | "i16" | "i32" | "i64" | "i128" | "float"
                                | "double" => elem_ty,
                                _ => "ptr",
                            };
                            let size = generic_int_attr(attrs, "elem_size").max(1);
                            let slot = self.fresh("list_clear_value");
                            let head = self.fresh("list_clear_head");
                            let body = self.fresh("list_clear_body");
                            let done = self.fresh("list_clear_done");
                            let len = self.fresh("list_clear_len");
                            let more = self.fresh("list_clear_more");
                            let index = self.fresh("list_clear_index");
                            let status = self.fresh("list_clear_status");
                            let _ = writeln!(
                                self.entry_allocas,
                                "  {slot} = alloca {elem_ty_ir}, align 8"
                            );
                            let _ = writeln!(
                                out,
                                "  br label {head}\n{}:\n  {len} = call i64 @avocet_list_len(ptr {list})\n  {more} = icmp sgt i64 {len}, 0\n  br i1 {more}, label {body}, label {done}\n{}:\n  {index} = sub i64 {len}, 1\n  {status} = call i64 @avocet_list_remove_bytes(ptr {list}, i64 {index}, ptr {slot}, i64 {size})",
                                head.trim_start_matches('%'),
                                body.trim_start_matches('%'),
                            );
                            if matches!(
                                attrs.iter().find(|(key, _)| key == "elem_rc"),
                                Some((_, MlirAttr::Bool(true)))
                            ) {
                                self.decls.insert("declare void @avocet_drop(i64)".into());
                                let value = self.fresh("list_clear_drop");
                                let word = self.fresh("list_clear_word");
                                let _ = writeln!(
                                    out,
                                    "  {value} = load {elem_ty_ir}, ptr {slot}, align 8"
                                );
                                if elem_ty_ir == "ptr" {
                                    let _ = writeln!(out, "  {word} = ptrtoint ptr {value} to i64");
                                } else {
                                    let _ = writeln!(out, "  {word} = add i64 {value}, 0");
                                }
                                let _ = writeln!(out, "  call void @avocet_drop(i64 {word})");
                            }
                            let _ = writeln!(
                                out,
                                "  br label {head}\n{}:",
                                done.trim_start_matches('%')
                            );
                            *cur_label = done.trim_start_matches('%').to_string();
                        }
                    }
                    "avocet.len" if matches!(operands.as_slice(), [(_, MlirType::AvocetStr)]) => {
                        if let (Some((res, _)), [(operand, _)]) = (result, operands.as_slice()) {
                            self.decls.insert("declare i64 @avocet_str_len(ptr)".into());
                            let value = self.resolve_val(operand, remap);
                            let _ = writeln!(
                                out,
                                "  {} = call i64 @avocet_str_len(ptr {value})",
                                format_llvm_val(res)
                            );
                        }
                    }
                    // A narrowing integer conversion (a literal stored in an `i32` element):
                    // the low bits, as Cranelift's `ireduce` keeps them (Week 95).
                    "avocet.cast" if self.executable => {
                        if let (Some((res, to)), [(value, from)]) = (result, operands.as_slice()) {
                            let v = self.resolve_val(value, remap);
                            let (from_ir, to_ir) =
                                (mlir_ty_to_llvm_ir(from), mlir_ty_to_llvm_ir(to));
                            let widen = llvm_size_for_ty(to) > llvm_size_for_ty(from);
                            let op = if from_ir == to_ir {
                                "bitcast"
                            } else if (from_ir.as_ref(), to_ir.as_ref()) == ("double", "float") {
                                "fptrunc"
                            } else if (from_ir.as_ref(), to_ir.as_ref()) == ("float", "double") {
                                "fpext"
                            } else if !widen {
                                "trunc"
                            } else if bool_attr(attrs, "signed") {
                                "sext"
                            } else {
                                "zext"
                            };
                            let _ = writeln!(
                                out,
                                "  {} = {op} {from_ir} {v} to {to_ir}",
                                format_llvm_val(res)
                            );
                        }
                    }
                    // Every list object keeps its length in its first word (Week 94).
                    "avocet.len"
                        if self.executable
                            && matches!(operands.as_slice(), [(_, MlirType::AvocetList)]) =>
                    {
                        if let (Some((res, _)), [(operand, _)]) = (result, operands.as_slice()) {
                            let value = self.resolve_val(operand, remap);
                            let _ = writeln!(
                                out,
                                "  {} = load i64, ptr {value}, align 8",
                                format_llvm_val(res)
                            );
                        }
                    }
                    // MVS copy-on-write: the runtime returns the object itself when it is
                    // unique, otherwise a copy holding its own references to the heap children.
                    "avocet.make_unique" => {
                        if let (Some((res, rty)), Some((val, _))) = (result, operands.first()) {
                            let v = self.resolve_val(val, remap);
                            let lty = mlir_ty_to_llvm_ir(rty);
                            let r = format_llvm_val(res);
                            if let Some(symbol) = descriptor_cow_symbol(attrs) {
                                if lty == "ptr" {
                                    self.emit_descriptor_cow(out, &r, &v, symbol, cur_label);
                                } else if lty == "i64" {
                                    let tmp = format!("{r}.p");
                                    let tmp2 = format!("{r}.u");
                                    let _ = writeln!(out, "  {tmp} = inttoptr i64 {v} to ptr");
                                    self.emit_descriptor_cow(out, &tmp2, &tmp, symbol, cur_label);
                                    let _ = writeln!(out, "  {r} = ptrtoint ptr {tmp2} to i64");
                                } else {
                                    let _ = writeln!(
                                        out,
                                        "  {r} = select i1 true, {lty} {v}, {lty} {v}"
                                    );
                                }
                            } else {
                                let call = self.cow_call(attrs);
                                if lty == "ptr" {
                                    self.emit_direct_cow(out, &r, &v, &call, cur_label);
                                } else if lty == "i64" {
                                    let tmp = format!("{r}.p");
                                    let tmp2 = format!("{r}.u");
                                    let _ = writeln!(out, "  {tmp} = inttoptr i64 {v} to ptr");
                                    self.emit_direct_cow(out, &tmp2, &tmp, &call, cur_label);
                                    let _ = writeln!(out, "  {r} = ptrtoint ptr {tmp2} to i64");
                                } else {
                                    let _ = writeln!(
                                        out,
                                        "  {r} = select i1 true, {lty} {v}, {lty} {v}"
                                    );
                                }
                            }
                        }
                    }
                    "avocet.bounds_trap" if operands.len() == 2 => {
                        let index = format_llvm_val(&operands[0].0);
                        let len = format_llvm_val(&operands[1].0);
                        let line = generic_int_attr(attrs, "line");
                        let col = generic_int_attr(attrs, "col");
                        let trap = self.list_bounds_trap_call(&index, &len, line, col);
                        let _ = writeln!(out, "  {trap}");
                        self.bounds_trap_count += 1;
                    }
                    "avocet.bounds_trap" | "avocet.trap" if self.executable => {
                        self.decls.insert(DECL_AOT_TRAP.into());
                        let trap = if op_name == "avocet.bounds_trap" {
                            9001
                        } else {
                            9999
                        };
                        let _ = writeln!(out, "  call void @avocet_aot_trap(i64 {trap})");
                    }
                    "avocet.bounds_trap" => {
                        self.decls.insert(DECL_AOT_TRAP.to_string());
                        let _ = writeln!(out, "  call void @avocet_aot_trap(i64 9001)");
                        self.bounds_trap_count += 1;
                    }
                    "avocet.async_slot" if self.in_async_poll => {
                        // Frame slot pointer is already emitted in `async_entry` so it dominates
                        // every coroutine resume point.
                    }
                    "avocet.borrow_field" if self.executable => {
                        if let (Some((res, _)), [(base, _)]) = (result, operands.as_slice()) {
                            let base = self.resolve_val(base, remap);
                            let _ = writeln!(
                                out,
                                "  {} = getelementptr i8, ptr {base}, i64 {}",
                                format_llvm_val(res),
                                generic_int_attr(attrs, "offset")
                            );
                        }
                    }
                    // A heap value takes one word of the list's data, whatever its type.
                    "avocet.borrow_index" if self.executable => {
                        if let (Some((res, _)), [(list, _), (index, _)]) =
                            (result, operands.as_slice())
                        {
                            let list = self.resolve_val(list, remap);
                            let index = self.resolve_val(index, remap);
                            let slot = self.fresh("borrow_slot");
                            let data = self.fresh("borrow_data");
                            let _ = writeln!(
                                out,
                                "  {slot} = getelementptr i8, ptr {list}, i64 16\n  {data} = load ptr, ptr {slot}, align 8\n  {} = getelementptr i64, ptr {data}, i64 {index}",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.ffi_addr_of" if self.executable => {
                        if let (Some((res, _)), [(slot, _)]) = (result, operands.as_slice()) {
                            let ptr = self.resolve_val(slot, remap);
                            let _ = writeln!(
                                out,
                                "  {} = getelementptr i8, ptr {ptr}, i64 0",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.ffi_read_field" if self.executable => {
                        if let (Some((res, ty)), [(base, _)]) = (result, operands.as_slice()) {
                            let base = self.resolve_val(base, remap);
                            let addr = self.fresh("c_field_addr");
                            let kind = string_attr(attrs, "kind").unwrap_or("");
                            let stored = match kind {
                                "i8" | "u8" | "bool" => "i8",
                                "i16" | "u16" => "i16",
                                "i32" | "u32" => "i32",
                                "i64" | "u64" => "i64",
                                "f32" => "float",
                                "f64" => "double",
                                "ptr" => "ptr",
                                _ => unreachable!("validated C field kind"),
                            };
                            let output = mlir_ty_to_llvm_ir(ty);
                            let dest = format_llvm_val(res);
                            let value = if stored == output {
                                dest.clone()
                            } else {
                                self.fresh("c_field")
                            };
                            let _ = writeln!(
                                out,
                                "  {addr} = getelementptr i8, ptr {base}, i64 {}\n  {value} = load {stored}, ptr {addr}, align 1",
                                generic_int_attr(attrs, "offset")
                            );
                            if stored != output {
                                let op = if kind == "bool" && output == "i1" {
                                    "trunc"
                                } else if kind.starts_with('i') {
                                    "sext"
                                } else {
                                    "zext"
                                };
                                let _ =
                                    writeln!(out, "  {dest} = {op} {stored} {value} to {output}");
                            }
                        }
                    }
                    // An `Id<T>` slot holds its 16-byte `i128`, `none` (0) until assigned
                    // (Week 97).
                    "avocet.alloca" if string_attr(attrs, "ty") == Some("i128") => {
                        if let Some((res, _)) = result {
                            let slot = format_llvm_val(res);
                            let _ = writeln!(
                                out,
                                "  {slot} = alloca i128, align 8\n  store i128 0, ptr {slot}, align 8"
                            );
                        }
                    }
                    "avocet.alloca" => {
                        if let Some((res, _)) = result {
                            let _ =
                                writeln!(out, "  {} = alloca ptr, align 8", format_llvm_val(res));
                            // A slot starts null, as a Cranelift variable starts 0: MIR may
                            // release a binding before a path assigns it (Week 94).
                            if self.executable {
                                let _ = writeln!(
                                    out,
                                    "  store ptr null, ptr {}, align 8",
                                    format_llvm_val(res)
                                );
                            }
                        }
                    }
                    "avocet.load" => {
                        if let (Some((res, rty)), Some((slot, _))) = (result, operands.first()) {
                            let s = self.resolve_val(slot, remap);
                            let lty = mlir_ty_to_llvm_ir(rty);
                            let align = llvm_align_for_ty(rty);
                            let _ = writeln!(
                                out,
                                "  {} = load {lty}, ptr {s}, align {align}",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.store" => {
                        if operands.len() == 2 {
                            let v = self.resolve_val(&operands[0].0, remap);
                            let s = self.resolve_val(&operands[1].0, remap);
                            let lty = mlir_ty_to_llvm_ir(&operands[0].1);
                            let align = llvm_align_for_ty(&operands[0].1);
                            let _ = writeln!(out, "  store {lty} {v}, ptr {s}, align {align}");
                        }
                    }
                    "avocet.token_is_valid" => {
                        if let (Some((res, _)), Some((tok, _))) = (result, operands.first()) {
                            let t = self.resolve_val(tok, remap);
                            let _ =
                                writeln!(out, "  {} = icmp ne ptr {t}, null", format_llvm_val(res));
                            self.likely_conds.insert(res.0.clone());
                        }
                    }
                    // A closure (Week 95): the captures in an environment laid out like a tuple of
                    // them, which the runtime moves into the closure, and the adapter of the
                    // target as entry, as Cranelift builds it.
                    "avocet.closure_new" if self.executable => {
                        if let Some((res, _)) = result {
                            let target = string_attr(attrs, "target").unwrap_or_default();
                            let (env, values) = if operands.is_empty() {
                                ("null".to_string(), "null".to_string())
                            } else {
                                let values = self.fresh("closure_env");
                                let _ = writeln!(
                                    self.entry_allocas,
                                    "  {values} = alloca [{} x i8], align 8",
                                    generic_int_attr(attrs, "size").max(1)
                                );
                                for (index, (operand, ty)) in operands.iter().enumerate() {
                                    // A unit capture has no bytes.
                                    if generic_int_attr(attrs, &format!("value_size_{index}")) == 0
                                    {
                                        continue;
                                    }
                                    let value = self.resolve_val(operand, remap);
                                    let slot = self.fresh("closure_slot");
                                    let _ = writeln!(
                                        out,
                                        "  {slot} = getelementptr i8, ptr {values}, i64 {}\n  store {} {value}, ptr {slot}, align {}",
                                        generic_int_attr(attrs, &format!("field_offset_{index}")),
                                        mlir_ty_to_llvm_ir(ty),
                                        llvm_align_for_ty(ty)
                                    );
                                }
                                (self.closure_env(operands.len(), attrs), values)
                            };
                            self.decls
                                .insert("declare ptr @avocet_closure_new_v1(i64, ptr, ptr)".into());
                            let entry = self.fresh("closure_entry");
                            let _ = writeln!(
                                out,
                                "  {entry} = ptrtoint ptr {} to i64\n  {} = call ptr @avocet_closure_new_v1(i64 {entry}, ptr {env}, ptr {values})",
                                closure_adapter_symbol(target),
                                format_llvm_val(res)
                            );
                        }
                    }
                    // `ffi.callback(f)` (Week 95). A call after `release()` traps with
                    // `E3022`; the trap carries no source id here.
                    "avocet.callback_new" if self.executable => {
                        if let (Some((res, _)), [(closure, _)]) = (result, operands.as_slice()) {
                            self.decls
                                .insert("declare i64 @avocet_callback_new(ptr, i64)".into());
                            let closure = self.resolve_val(closure, remap);
                            let trap = avocet_rt::aot::AotTrapKind::CallbackReleased.with_id(0);
                            let _ = writeln!(
                                out,
                                "  {} = call i64 @avocet_callback_new(ptr {closure}, i64 {trap})",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.callback_poll" if self.executable => {
                        if let Some((res, _)) = result {
                            self.decls
                                .insert("declare i64 @avocet_callback_poll()".into());
                            let _ = writeln!(
                                out,
                                "  {} = call i64 @avocet_callback_poll()",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.callback_release" if self.executable => {
                        if let [(handle, _)] = operands.as_slice() {
                            self.decls
                                .insert("declare void @avocet_callback_release(i64)".into());
                            let handle = self.resolve_val(handle, remap);
                            let _ =
                                writeln!(out, "  call void @avocet_callback_release(i64 {handle})");
                        }
                    }
                    // `ffi.pin` / `guard.release()`: a pin that outlives one C call.
                    "avocet.pin_enter" | "avocet.pin_exit" if self.executable => {
                        if let [(buffer, _)] = operands.as_slice() {
                            let buffer = self.resolve_val(buffer, remap);
                            if op_name == "avocet.pin_enter" {
                                self.decls
                                    .insert("declare void @avocet_pin_enter(ptr)".into());
                                let _ =
                                    writeln!(out, "  call void @avocet_pin_enter(ptr {buffer})");
                            } else {
                                self.decls
                                    .insert("declare zeroext i1 @avocet_pin_exit(ptr)".into());
                                let _ = writeln!(
                                    out,
                                    "  call zeroext i1 @avocet_pin_exit(ptr {buffer})"
                                );
                            }
                        }
                    }
                    // `avocet.c_call` pins its list arguments for the call.
                    "avocet.ffi_pin" | "avocet.ffi_unpin" if self.executable => {}
                    "avocet.c_call" if self.executable => {
                        self.emit_c_call(out, result, operands, attrs, remap);
                    }
                    "avocet.py_call" if self.executable => {
                        self.emit_py_call(out, result, operands, attrs, remap);
                    }
                    "avocet.py_runtime" if self.executable => {
                        self.emit_py_runtime(out, result, operands, attrs, remap);
                    }
                    // A call through a function value: the closure's entry takes the closure
                    // and the arguments as words (`f32`/`f64` as floats) and returns a word.
                    "avocet.invoke" if self.executable => {
                        if let (Some((res, rty)), Some(((closure, _), args))) =
                            (result, operands.split_first())
                        {
                            let closure = self.resolve_val(closure, remap);
                            self.decls
                                .insert("declare i64 @avocet_closure_entry(ptr)".into());
                            let entry = self.fresh("entry");
                            let fp = self.fresh("entry_fn");
                            let word = self.fresh("closure_word");
                            let _ = writeln!(
                                out,
                                "  {entry} = call i64 @avocet_closure_entry(ptr {closure})\n  {fp} = inttoptr i64 {entry} to ptr\n  {word} = ptrtoint ptr {closure} to i64"
                            );
                            let exts = attrs
                                .iter()
                                .find_map(|(name, value)| match value {
                                    MlirAttr::StrArray(items) if name == "exts" => {
                                        Some(items.clone())
                                    }
                                    _ => None,
                                })
                                .unwrap_or_default();
                            let mut call_args = vec![format!("i64 {word}")];
                            let pair = clif_i128_ty() != "i128";
                            for (index, (arg, ty)) in args.iter().enumerate() {
                                let value = self.resolve_val(arg, remap);
                                // An `Id<T>` passes as Cranelift's `i128` (Week 97).
                                if *ty == MlirType::I128 {
                                    let w = if pair {
                                        let w = self.fresh("invoke_id");
                                        emit_abi_pack_i128(out, &w, &value);
                                        w
                                    } else {
                                        value
                                    };
                                    call_args.push(format!("{} {w}", clif_i128_ty()));
                                    continue;
                                }
                                let signed = exts.get(index).is_some_and(|e| e == "s");
                                let w = self.emit_to_word(out, &value, ty, signed);
                                call_args.push(format!("{} {w}", clif_word_ty(ty)));
                            }
                            let ret_word = if *rty == MlirType::I128 {
                                clif_i128_ty()
                            } else {
                                clif_word_ty(rty)
                            };
                            let raw = self.fresh("invoke");
                            let _ = writeln!(
                                out,
                                "  {raw} = call {ret_word} {fp}({})",
                                call_args.join(", ")
                            );
                            let res = format_llvm_val(res);
                            if *rty != MlirType::I128 {
                                self.emit_from_word(out, &res, &raw, rty);
                            } else if pair {
                                emit_abi_unpack_i128(out, &res, &raw);
                            } else {
                                let _ = writeln!(out, "  {res} = or i128 {raw}, 0");
                            }
                        }
                    }
                    // An enum box: the tag, then each payload in whole words (Week 94).
                    "avocet.enum_new" | "avocet.enum_variant" if self.executable => {
                        if let Some((res, _)) = result {
                            self.decls
                                .insert("declare ptr @avocet_tagged_alloc(i64, i64)".to_string());
                            let boxed = format_llvm_val(res);
                            let _ = writeln!(
                                out,
                                "  {boxed} = call ptr @avocet_tagged_alloc(i64 {}, i64 {})",
                                generic_int_attr(attrs, "tag"),
                                (generic_int_attr(attrs, "size") / 8 - 1).max(0)
                            );
                            for (index, (operand, ty)) in operands.iter().enumerate() {
                                let mut value = self.resolve_val(operand, remap);
                                let mut lty = mlir_ty_to_llvm_ir(ty).to_string();
                                if lty == "i1" {
                                    let word = self.fresh("word");
                                    let _ = writeln!(out, "  {word} = zext i1 {value} to i64");
                                    value = word;
                                    lty = "i64".into();
                                }
                                let slot = self.fresh("payload");
                                let _ = writeln!(
                                    out,
                                    "  {slot} = getelementptr i8, ptr {boxed}, i64 {}\n  store {lty} {value}, ptr {slot}, align 8",
                                    generic_int_attr(attrs, &format!("field_offset_{index}"))
                                );
                            }
                        }
                    }
                    // A stack-promoted record: a frame object with a static header, so a dup or
                    // drop of it does nothing, as Cranelift's `stack_object` builds it (Week 94).
                    "avocet.stack_struct" if self.executable => {
                        if let Some((res, _)) = result {
                            let size = generic_int_attr(attrs, "size").max(1);
                            let stack = self.fresh("stack_record");
                            let _ = writeln!(
                                self.entry_allocas,
                                "  {stack} = alloca [{} x i8], align 8",
                                size + 8
                            );
                            let header = avocet_rt::ObjHeader::new_static_const().load_raw();
                            let record = format_llvm_val(res);
                            let _ = writeln!(
                                out,
                                "  store i64 {header}, ptr {stack}, align 8\n  {record} = getelementptr i8, ptr {stack}, i64 8"
                            );
                            for (index, (operand, ty)) in operands.iter().enumerate() {
                                if zero_sized_field(attrs, index) {
                                    continue;
                                }
                                let offset =
                                    generic_int_attr(attrs, &format!("field_offset_{index}"));
                                let value = self.resolve_val(operand, remap);
                                let slot = self.fresh("record_field");
                                let _ = writeln!(
                                    out,
                                    "  {slot} = getelementptr i8, ptr {record}, i64 {offset}\n  store {} {value}, ptr {slot}, align {}",
                                    mlir_ty_to_llvm_ir(ty),
                                    llvm_align_for_ty(ty)
                                );
                            }
                        }
                    }
                    // A tuple is a heap record that owns its elements, as Cranelift builds it.
                    "avocet.tuple" if self.executable => {
                        if let Some((res, _)) = result {
                            self.decls
                                .insert("declare ptr @avocet_alloc(i64, i64)".to_string());
                            let size = generic_int_attr(attrs, "size").max(1);
                            let tuple = format_llvm_val(res);
                            let _ = writeln!(
                                out,
                                "  {tuple} = call ptr @avocet_alloc(i64 {size}, i64 8)"
                            );
                            for (index, (operand, ty)) in operands.iter().enumerate() {
                                if zero_sized_field(attrs, index) {
                                    continue;
                                }
                                let offset =
                                    generic_int_attr(attrs, &format!("field_offset_{index}"));
                                let value = self.resolve_val(operand, remap);
                                let lty = mlir_ty_to_llvm_ir(ty);
                                let slot = self.fresh("tuple_field");
                                let _ = writeln!(
                                    out,
                                    "  {slot} = getelementptr i8, ptr {tuple}, i64 {offset}\n  store {lty} {value}, ptr {slot}, align {}",
                                    llvm_align_for_ty(ty)
                                );
                            }
                        }
                    }
                    "avocet.stack_struct" | "avocet.tuple" => {
                        if let Some((res, _)) = result {
                            let size = generic_int_attr(attrs, "size").max(1);
                            let align = generic_int_attr(attrs, "align").max(1);
                            let _ = writeln!(
                                out,
                                "  {} = alloca [{size} x i8], align {align}",
                                format_llvm_val(res)
                            );
                            for (index, (operand, ty)) in operands.iter().enumerate() {
                                if zero_sized_field(attrs, index) {
                                    continue;
                                }
                                let offset =
                                    generic_int_attr(attrs, &format!("field_offset_{index}"));
                                let value = self.resolve_val(operand, remap);
                                let lty = mlir_ty_to_llvm_ir(ty);
                                let field_align = llvm_align_for_ty(ty);
                                let ptr = self.fresh("stack_field_");
                                let _ = writeln!(
                                    out,
                                    "  {ptr} = getelementptr i8, ptr {}, i64 {offset}\n  store {lty} {value}, ptr {ptr}, align {field_align}",
                                    format_llvm_val(res)
                                );
                            }
                        }
                    }
                    "avocet.stack_list" => {
                        if let Some((res, _)) = result {
                            self.emit_list_init(out, res, operands, attrs, remap);
                        }
                    }
                    "avocet.alloc_struct" => {
                        if let Some((res, _)) = result {
                            self.decls
                                .insert("declare ptr @avocet_alloc(i64, i64)".to_string());
                            let size = generic_int_attr(attrs, "size").max(1);
                            let align = generic_int_attr(attrs, "align").max(1);
                            let _ = writeln!(
                                out,
                                "  {} = call ptr @avocet_alloc(i64 {size}, i64 {align})",
                                format_llvm_val(res)
                            );
                            for (index, (operand, ty)) in operands.iter().enumerate() {
                                if zero_sized_field(attrs, index) {
                                    continue;
                                }
                                let offset =
                                    generic_int_attr(attrs, &format!("field_offset_{index}"));
                                let value = self.resolve_val(operand, remap);
                                let lty = mlir_ty_to_llvm_ir(ty);
                                let field_align = llvm_align_for_ty(ty);
                                let ptr = self.fresh("record_field_");
                                let _ = writeln!(
                                    out,
                                    "  {ptr} = getelementptr i8, ptr {}, i64 {offset}\n  store {lty} {value}, ptr {ptr}, align {field_align}",
                                    format_llvm_val(res)
                                );
                            }
                        }
                    }
                    "avocet.field_get" => {
                        if let (Some((res, rty)), Some((base, _))) = (result, operands.first()) {
                            let b = self.resolve_val(base, remap);
                            let offset = generic_int_attr(attrs, "offset");
                            let lty = mlir_ty_to_llvm_ir(rty);
                            let align = llvm_align_for_ty(rty);
                            let ptr = self.fresh("field_ptr_");
                            let _ = writeln!(
                                out,
                                "  {ptr} = getelementptr i8, ptr {b}, i64 {offset}\n  {} = load {lty}, ptr {ptr}, align {align}",
                                format_llvm_val(res)
                            );
                        }
                    }
                    "avocet.field_set" => {
                        if let [(base, _), (value, vty)] = operands.as_slice() {
                            let base = self.resolve_val(base, remap);
                            let value = self.resolve_val(value, remap);
                            let offset = generic_int_attr(attrs, "offset");
                            let lty = mlir_ty_to_llvm_ir(vty);
                            let align = llvm_align_for_ty(vty);
                            let ptr = self.fresh("field_ptr_");
                            let _ = writeln!(
                                out,
                                "  {ptr} = getelementptr i8, ptr {base}, i64 {offset}"
                            );
                            let displaced = string_attr(attrs, "release").map(|layout| {
                                let old = self.fresh("displaced");
                                let _ = writeln!(out, "  {old} = load ptr, ptr {ptr}, align 8");
                                (old, layout)
                            });
                            let _ =
                                writeln!(out, "  store {lty} {value}, ptr {ptr}, align {align}");
                            if let Some((old, layout)) = displaced {
                                self.emit_drop_value(out, &old, layout);
                            }
                        }
                    }
                    "avocet.trap" => {
                        self.decls.insert(DECL_AOT_TRAP.to_string());
                        let _ = writeln!(out, "  call void @avocet_aot_trap(i64 9999)");
                    }
                    _ => {
                        if let Some((res, rty)) = result {
                            let lty = mlir_ty_to_llvm_ir(rty);
                            let zero = llvm_zero_literal(&lty);
                            let _ = writeln!(
                                out,
                                "  {} = select i1 true, {lty} {zero}, {lty} {zero}",
                                format_llvm_val(res)
                            );
                        }
                    }
                },
                MlirOp::AvocetTaskScope { result, .. } => {
                    if let Some((res, rty)) = result {
                        let lty = mlir_ty_to_llvm_ir(rty);
                        let zero = llvm_zero_literal(&lty);
                        let _ = writeln!(
                            out,
                            "  {} = select i1 true, {lty} {zero}, {lty} {zero}",
                            format_llvm_val(res)
                        );
                    }
                }
                MlirOp::AvocetTaskSpawn { result, .. } => {
                    let _ = writeln!(
                        out,
                        "  {} = select i1 true, ptr null, ptr null",
                        format_llvm_val(result)
                    );
                }
                MlirOp::AvocetBoundsCheck { .. }
                | MlirOp::AvocetParMap { .. }
                | MlirOp::AvocetParReduce { .. }
                | MlirOp::TensorDim { .. }
                | MlirOp::TensorEmpty { .. }
                | MlirOp::LinalgGeneric { .. } => {}
            }
        }
    }

    /// `value` of MLIR type `ty` as the 64-bit word Cranelift stores in a box slot.
    fn value_to_word(&mut self, out: &mut String, value: &str, ty: &MlirType) -> String {
        let word = self.fresh("word");
        let line = match mlir_ty_to_llvm_ir(ty).as_ref() {
            "ptr" => format!("{word} = ptrtoint ptr {value} to i64"),
            "double" => format!("{word} = bitcast double {value} to i64"),
            "float" => {
                let bits = self.fresh("bits");
                let _ = writeln!(out, "  {bits} = bitcast float {value} to i32");
                format!("{word} = zext i32 {bits} to i64")
            }
            "i64" => return value.to_string(),
            narrow => format!("{word} = zext {narrow} {value} to i64"),
        };
        let _ = writeln!(out, "  {line}");
        word
    }

    /// Loads the box slot at `offset` of `base` into `result` of MLIR type `ty`.
    fn emit_word_load(
        &mut self,
        out: &mut String,
        result: &MlirValue,
        ty: &MlirType,
        base: &str,
        offset: i64,
    ) {
        let slot = self.fresh("slot");
        let res = format_llvm_val(result);
        let _ = writeln!(out, "  {slot} = getelementptr i8, ptr {base}, i64 {offset}");
        match mlir_ty_to_llvm_ir(ty).as_ref() {
            "i1" => {
                let word = self.fresh("word");
                let _ = writeln!(
                    out,
                    "  {word} = load i64, ptr {slot}, align 8\n  {res} = icmp ne i64 {word}, 0"
                );
            }
            lty => {
                let _ = writeln!(out, "  {res} = load {lty}, ptr {slot}, align 8");
            }
        }
    }

    /// A value as the 64 bits Cranelift's `float_to_word` stores in a slot: a float's bits
    /// (an `f32`'s zero-extended), any other value as [`Self::emit_to_word`] gives it.
    fn emit_bits_word(&mut self, out: &mut String, value: &str, ty: &MlirType) -> String {
        let w = self.fresh("bits");
        match ty {
            MlirType::F64 => {
                let _ = writeln!(out, "  {w} = bitcast double {value} to i64");
                w
            }
            MlirType::F32 => {
                let narrow = self.fresh("bits32");
                let _ = writeln!(
                    out,
                    "  {narrow} = bitcast float {value} to i32\n  {w} = zext i32 {narrow} to i64"
                );
                w
            }
            _ => self.emit_to_word(out, value, ty, true),
        }
    }

    /// A C call (Week 95), as Cranelift's `emit_native_c_call` makes it: scalars converted to
    /// their C types, a list as its pinned element buffer, a function value as the synchronous
    /// trampoline with the closure as user data, an `ffi.Callback` as the retained trampoline
    /// with its handle, and `none` as null pointers.
    fn emit_c_call(
        &mut self,
        out: &mut String,
        result: &Option<(MlirValue, MlirType)>,
        operands: &[(MlirValue, MlirType)],
        attrs: &[(String, MlirAttr)],
        remap: &HashMap<String, String>,
    ) {
        use avocet_ffi::CType;
        let Some(sig) = string_attr(attrs, "sig")
            .and_then(|s| serde_json::from_str::<avocet_ffi::CFnSig>(s).ok())
        else {
            return;
        };
        let kinds = attrs
            .iter()
            .find_map(|(name, value)| match value {
                MlirAttr::StrArray(items) if name == "kinds" => Some(items.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let context = |ct: &CType| match ct {
            CType::Fn(cb) => cb.user_data.zip(cb.context).map(|(_, c)| c as usize),
            _ => None,
        };
        let contexts: Vec<usize> = sig.params.iter().filter_map(|p| context(&p.ty)).collect();
        let visible = (0..sig.params.len()).filter(|k| !contexts.contains(k));
        // By-value structs (Week 96): the shared `avocet-abi` plan for the target, and the
        // Avocet boxes of the records.
        let c_structs = match (string_attr(attrs, "module"), string_attr(attrs, "structs")) {
            (Some(module), Some(structs)) => {
                let Some((structs, boxes)) =
                    serde_json::from_str::<Vec<avocet_ffi::CStruct>>(structs)
                        .ok()
                        .zip(string_attr(attrs, "records").and_then(|r| {
                            serde_json::from_str::<BTreeMap<String, crate::lower::CRecordBox>>(r)
                                .ok()
                        }))
                else {
                    return;
                };
                let Ok(call) = avocet_ffi::plan_c_call(self.c_abi, module, &sig, &structs) else {
                    return;
                };
                Some((call, boxes))
            }
            _ => None,
        };
        let mut args: Vec<String> = vec!["ptr null".into(); sig.params.len()];
        let mut pinned = Vec::new();
        let mut values = operands.iter();
        for (k, kind) in visible.zip(&kinds) {
            let ct = &sig.params[k].ty;
            if kind == "none" {
                continue;
            }
            let Some((value, ty)) = values.next() else {
                return;
            };
            let v = self.resolve_val(value, remap);
            match (kind.as_str(), ct) {
                ("fn" | "callback", CType::Fn(cb)) => {
                    let retained = kind == "callback";
                    let trampoline = self.callback_trampoline(cb, retained);
                    args[k] = format!("ptr {trampoline}");
                    let data = if retained {
                        let data = self.fresh("cb_handle");
                        let _ = writeln!(out, "  {data} = inttoptr i64 {v} to ptr");
                        data
                    } else {
                        v
                    };
                    if let Some(c) = context(ct) {
                        args[c] = format!("ptr {data}");
                    }
                }
                ("list", _) => {
                    // RFC-0004 rule 1: the buffer stays put until the call returns.
                    self.decls
                        .insert("declare void @avocet_pin_enter(ptr)".into());
                    let field = self.fresh("c_list_data_ptr");
                    let data = self.fresh("c_list_data");
                    let missing = self.fresh("c_list_empty");
                    let buffer = self.fresh("c_list_buffer");
                    let _ = writeln!(
                        out,
                        "  call void @avocet_pin_enter(ptr {v})\n  {field} = getelementptr i8, ptr {v}, i64 16\n  {data} = load ptr, ptr {field}, align 8\n  {missing} = icmp eq ptr {data}, null\n  {buffer} = select i1 {missing}, ptr {v}, ptr {data}"
                    );
                    args[k] = format!("ptr {buffer}");
                    pinned.push(v);
                }
                ("cstr", _) => {
                    self.decls
                        .insert("declare void @avocet_pin_enter(ptr)".into());
                    let data = self.fresh("c_str_data");
                    let _ = writeln!(
                        out,
                        "  call void @avocet_pin_enter(ptr {v})\n  {data} = getelementptr i8, ptr {v}, i64 8"
                    );
                    args[k] = format!("ptr {data}");
                    pinned.push(v);
                }
                ("ptr", _) => args[k] = format!("ptr {v}"),
                ("struct", _) => {
                    let Some((call, boxes)) = &c_structs else {
                        return;
                    };
                    let (Some(record), class) = (&call.params[k], &call.plan.params[k]) else {
                        return;
                    };
                    let buffer = self.c_struct_buffer(record);
                    if self
                        .emit_store_c_struct(out, record, boxes, &v, &buffer)
                        .is_none()
                    {
                        return;
                    }
                    args[k] = self.emit_c_struct_arg(out, class, record, &buffer);
                }
                ("scalar", _) => {
                    let Some((target, ext)) = c_llvm_ty(ct) else {
                        return;
                    };
                    let from = mlir_ty_to_llvm_ir(ty);
                    let converted = self.emit_c_scalar(out, &v, &from, target, ext == "signext");
                    args[k] = format!("{target}{} {converted}", c_ext_suffix(ext));
                }
                _ => return,
            }
        }
        let mut params: Vec<String> = sig
            .params
            .iter()
            .enumerate()
            .map(|(k, p)| match (c_llvm_ty(&p.ty), &c_structs) {
                (Some((ty, ext)), _) => format!("{ty}{}", c_ext_suffix(ext)),
                (None, Some((call, _))) => match (&call.params[k], &call.plan.params[k]) {
                    (Some(record), class) => c_struct_param_types(class, record),
                    (None, _) => "ptr".into(),
                },
                (None, None) => "ptr".into(),
            })
            .collect();
        // A struct result comes back in registers (`ret_pieces`) or through a hidden pointer
        // to a caller buffer (`sret`).
        use avocet_ffi::avocet_abi::RetClass;
        let mut ret_struct = None;
        let mut ret_pieces = Vec::new();
        let mut ret_owned = String::new();
        if let Some((call, _)) = &c_structs
            && let Some(record) = &call.ret
        {
            let buffer = self.c_struct_buffer(record);
            match &call.plan.ret {
                RetClass::Expand(pieces) => {
                    ret_pieces = pieces.clone();
                    ret_owned = c_pieces_ret_type(pieces);
                }
                RetClass::Indirect => {
                    let size = record.buffer_size();
                    params.insert(0, format!("ptr sret([{size} x i8]) align 8"));
                    args.insert(0, format!("ptr sret([{size} x i8]) align 8 {buffer}"));
                    ret_owned = "void".into();
                }
                _ => return,
            }
            ret_struct = Some((record.clone(), buffer));
        }
        let (ret_ty, ret_ext) = if ret_struct.is_some() {
            (ret_owned.as_str(), "")
        } else {
            c_llvm_ty(&sig.ret).unwrap_or(("void", ""))
        };
        let ret_attr = if ret_ext.is_empty() {
            String::new()
        } else {
            format!("{ret_ext} ")
        };
        self.decls.insert(format!(
            "declare {ret_attr}{ret_ty} @{}({})",
            sig.name,
            params.join(", ")
        ));
        let call = format!("call {ret_attr}{ret_ty} @{}({})", sig.name, args.join(", "));
        let raw = self.fresh("c_ret");
        if ret_ty == "void" {
            let _ = writeln!(out, "  {call}");
        } else {
            let _ = writeln!(out, "  {raw} = {call}");
        }
        if !pinned.is_empty() {
            self.decls
                .insert("declare zeroext i1 @avocet_pin_exit(ptr)".into());
        }
        for list in pinned.iter().rev() {
            let _ = writeln!(out, "  call zeroext i1 @avocet_pin_exit(ptr {list})");
        }
        if let (Some((record, buffer)), Some((_, boxes))) = (&ret_struct, &c_structs) {
            for (i, piece) in ret_pieces.iter().enumerate() {
                let (ty, _) = c_piece_ty(piece.scalar);
                let part = if ret_pieces.len() == 1 {
                    raw.clone()
                } else {
                    let part = self.fresh("c_ret_part");
                    let _ = writeln!(out, "  {part} = extractvalue {ret_ty} {raw}, {i}");
                    part
                };
                let at = self.fresh("c_ret_at");
                let _ = writeln!(
                    out,
                    "  {at} = getelementptr i8, ptr {buffer}, i64 {}\n  store {ty} {part}, ptr {at}, align 1",
                    piece.offset
                );
            }
            let Some(value) = self.emit_load_c_struct(out, record, boxes, buffer) else {
                return;
            };
            if let Some((res, _)) = result {
                let _ = writeln!(
                    out,
                    "  {} = select i1 true, ptr {value}, ptr {value}",
                    format_llvm_val(res)
                );
            }
            return;
        }
        if let Some((res, rty)) = result {
            let res = format_llvm_val(res);
            let to = mlir_ty_to_llvm_ir(rty);
            if ret_ty == "void" {
                let _ = writeln!(out, "  {res} = add i64 0, 0");
                return;
            }
            let signed = match &sig.ret {
                CType::Int { signed, .. } => *signed,
                CType::Char { signed } => signed.unwrap_or(true),
                _ => false,
            };
            let converted = self.emit_c_scalar(out, &raw, ret_ty, &to, signed);
            let _ = writeln!(
                out,
                "  {res} = select i1 true, {to} {converted}, {to} {converted}"
            );
        }
    }

    /// A buffer for the C copy of `record` in the entry block, 16-byte aligned.
    fn c_struct_buffer(&mut self, record: &avocet_ffi::CRecord) -> String {
        let buffer = self.fresh("c_struct");
        let _ = writeln!(
            self.entry_allocas,
            "  {buffer} = alloca [{} x i8], align 16",
            record.buffer_size()
        );
        buffer
    }

    /// Copies the fields of the Avocet box `value` into `buffer` in the C layout of `record`.
    fn emit_store_c_struct(
        &mut self,
        out: &mut String,
        record: &avocet_ffi::CRecord,
        boxes: &BTreeMap<String, crate::lower::CRecordBox>,
        value: &str,
        buffer: &str,
    ) -> Option<()> {
        let layout = boxes.get(&record.name)?;
        for ((c_offset, part), (offset, size)) in record.fields.iter().zip(&layout.fields) {
            let from = self.fresh("c_field_src");
            let to = self.fresh("c_field_dst");
            let _ = writeln!(
                out,
                "  {from} = getelementptr i8, ptr {value}, i64 {offset}\n  {to} = getelementptr i8, ptr {buffer}, i64 {c_offset}"
            );
            match part {
                avocet_ffi::CPart::Scalar(_) => {
                    let ty = int_of_size(*size)?;
                    let v = self.fresh("c_field");
                    let _ = writeln!(
                        out,
                        "  {v} = load {ty}, ptr {from}, align 1\n  store {ty} {v}, ptr {to}, align 1"
                    );
                }
                avocet_ffi::CPart::Nested(inner) => {
                    let child = self.fresh("c_child");
                    let _ = writeln!(out, "  {child} = load ptr, ptr {from}, align 8");
                    self.emit_store_c_struct(out, inner, boxes, &child, &to)?;
                }
            }
        }
        Some(())
    }

    /// A new Avocet box holding the C struct `record` read from `buffer`.
    fn emit_load_c_struct(
        &mut self,
        out: &mut String,
        record: &avocet_ffi::CRecord,
        boxes: &BTreeMap<String, crate::lower::CRecordBox>,
        buffer: &str,
    ) -> Option<String> {
        let layout = boxes.get(&record.name)?;
        self.decls
            .insert("declare ptr @avocet_alloc(i64, i64)".to_string());
        let value = self.fresh("c_record");
        let _ = writeln!(
            out,
            "  {value} = call ptr @avocet_alloc(i64 {}, i64 8)",
            layout.size.max(1)
        );
        for ((c_offset, part), (offset, size)) in record.fields.iter().zip(&layout.fields) {
            let from = self.fresh("c_field_src");
            let to = self.fresh("c_field_dst");
            let _ = writeln!(
                out,
                "  {from} = getelementptr i8, ptr {buffer}, i64 {c_offset}\n  {to} = getelementptr i8, ptr {value}, i64 {offset}"
            );
            match part {
                avocet_ffi::CPart::Scalar(_) => {
                    let ty = int_of_size(*size)?;
                    let v = self.fresh("c_field");
                    let _ = writeln!(
                        out,
                        "  {v} = load {ty}, ptr {from}, align 1\n  store {ty} {v}, ptr {to}, align 1"
                    );
                }
                avocet_ffi::CPart::Nested(inner) => {
                    let child = self.emit_load_c_struct(out, inner, boxes, &from)?;
                    let _ = writeln!(out, "  store ptr {child}, ptr {to}, align 8");
                }
            }
        }
        Some(value)
    }

    /// The arguments that pass the C copy `buffer` of `record` as the plan `class` says.
    fn emit_c_struct_arg(
        &mut self,
        out: &mut String,
        class: &avocet_ffi::avocet_abi::ArgClass,
        record: &avocet_ffi::CRecord,
        buffer: &str,
    ) -> String {
        use avocet_ffi::avocet_abi::ArgClass;
        match class {
            ArgClass::Expand {
                pad,
                pad_scalar,
                pieces,
            } => {
                let (pad_ty, _) = c_piece_ty(*pad_scalar);
                let zero = if pad_scalar.is_float() { "0.0" } else { "0" };
                let mut parts = vec![format!("{pad_ty} {zero}"); *pad];
                for piece in pieces {
                    let (ty, align) = c_piece_ty(piece.scalar);
                    let at = self.fresh("c_piece_at");
                    let v = self.fresh("c_piece");
                    let _ = writeln!(
                        out,
                        "  {at} = getelementptr i8, ptr {buffer}, i64 {}\n  {v} = load {ty}, ptr {at}, align {align}",
                        piece.offset
                    );
                    parts.push(format!("{ty} {v}"));
                }
                parts.join(", ")
            }
            ArgClass::Indirect => format!("ptr {buffer}"),
            ArgClass::Memory => format!(
                "ptr byval([{} x i8]) align 8 {buffer}",
                record.buffer_size()
            ),
            ArgClass::Direct(..) => format!("ptr {buffer}"),
        }
    }

    /// Converts the scalar `value` of LLVM type `from` to `to`: integers truncated or
    /// extended by `signed`, floats rounded or widened.
    fn emit_c_scalar(
        &mut self,
        out: &mut String,
        value: &str,
        from: &str,
        to: &str,
        signed: bool,
    ) -> String {
        let bits = |ty: &str| ty.strip_prefix('i').and_then(|b| b.parse::<u32>().ok());
        let op = match (from, to, bits(from), bits(to)) {
            _ if from == to => return value.to_string(),
            ("double", "float", ..) => "fptrunc",
            ("float", "double", ..) => "fpext",
            (.., Some(f), Some(t)) if f > t => "trunc",
            (.., Some(_), Some(_)) if signed => "sext",
            (.., Some(_), Some(_)) => "zext",
            _ => return value.to_string(),
        };
        let converted = self.fresh("c_conv");
        let _ = writeln!(out, "  {converted} = {op} {from} {value} to {to}");
        converted
    }

    /// The C function with the signature of `callback` that C calls (Week 95), as Cranelift's
    /// `compile_trampoline`: it stores its arguments as words and runs the closure through
    /// `avocet_callback_sync` (the user data is the closure) or, when `retained`,
    /// `avocet_callback_dispatch` (the user data is an `ffi.Callback` handle).
    fn callback_trampoline(&mut self, callback: &avocet_ffi::CFnPtr, retained: bool) -> String {
        let shape = serde_json::to_string(callback).unwrap_or_default();
        let key = format!("callback:{retained}:{shape}");
        if let Some(symbol) = self.dtors.get(&key) {
            return symbol.clone();
        }
        let symbol = format!("@avocet.callback.{}", self.dtors.len());
        self.dtors.insert(key, symbol.clone());
        let replay = self.callback_replay(callback);
        let user_data = callback.user_data.unwrap_or(0) as usize;
        let count = callback.params.len().saturating_sub(1);
        let mut params = Vec::new();
        let mut body = format!(
            "  %args = alloca [{} x i64], align 8\n  %ret = alloca i64, align 8\n  store i64 0, ptr %ret, align 8\n",
            count.max(1)
        );
        let mut word = 0;
        for (i, ct) in callback.params.iter().enumerate() {
            let (ty, ext) = c_llvm_ty(ct).unwrap_or(("ptr", ""));
            params.push(format!("{ty}{} %p{i}", c_ext_suffix(ext)));
            if i == user_data {
                continue;
            }
            let _ = writeln!(
                body,
                "  %slot{word} = getelementptr i8, ptr %args, i64 {}",
                word * 8
            );
            match ty {
                "float" | "double" | "i64" => {
                    let _ = writeln!(body, "  store {ty} %p{i}, ptr %slot{word}, align 8");
                }
                "ptr" => {
                    let _ = writeln!(
                        body,
                        "  %w{word} = ptrtoint ptr %p{i} to i64\n  store i64 %w{word}, ptr %slot{word}, align 8"
                    );
                }
                narrow => {
                    let ext = if c_signed(ct) { "sext" } else { "zext" };
                    let _ = writeln!(
                        body,
                        "  %w{word} = {ext} {narrow} %p{i} to i64\n  store i64 %w{word}, ptr %slot{word}, align 8"
                    );
                }
            }
            word += 1;
        }
        let ret = c_llvm_ty(&callback.ret);
        if retained {
            self.decls.insert(
                "declare void @avocet_callback_dispatch(i64, ptr, ptr, i64, ptr, i64)".into(),
            );
            let _ = writeln!(
                body,
                "  %handle = ptrtoint ptr %p{user_data} to i64\n  call void @avocet_callback_dispatch(i64 %handle, ptr {replay}, ptr %args, i64 {count}, ptr %ret, i64 {})",
                i64::from(ret.is_some())
            );
        } else {
            self.decls
                .insert("declare void @avocet_callback_sync(ptr, ptr, ptr, ptr)".into());
            let _ = writeln!(
                body,
                "  call void @avocet_callback_sync(ptr %p{user_data}, ptr {replay}, ptr %args, ptr %ret)"
            );
        }
        let ret_decl = match ret {
            None => {
                body.push_str("  ret void\n");
                "void".to_string()
            }
            Some((ty @ ("float" | "double" | "ptr" | "i64"), ext)) => {
                let _ = writeln!(body, "  %r = load {ty}, ptr %ret, align 8\n  ret {ty} %r");
                format!(
                    "{}{ty}",
                    if ext.is_empty() {
                        String::new()
                    } else {
                        format!("{ext} ")
                    }
                )
            }
            Some((narrow, ext)) => {
                let _ = writeln!(
                    body,
                    "  %w = load i64, ptr %ret, align 8\n  %r = trunc i64 %w to {narrow}\n  ret {narrow} %r"
                );
                format!(
                    "{}{narrow}",
                    if ext.is_empty() {
                        String::new()
                    } else {
                        format!("{ext} ")
                    }
                )
            }
        };
        self.globals.push(format!(
            "define internal {ret_decl} {symbol}({}) {{\nentry:\n{body}}}",
            params.join(", ")
        ));
        symbol
    }

    /// `replay(closure, args, ret)` of `callback` (Week 95): calls the closure with the
    /// argument words at `args` and stores its result word at `ret`.
    fn callback_replay(&mut self, callback: &avocet_ffi::CFnPtr) -> String {
        let shape = serde_json::to_string(callback).unwrap_or_default();
        let key = format!("replay:{shape}");
        if let Some(symbol) = self.dtors.get(&key) {
            return symbol.clone();
        }
        let symbol = format!("@avocet.replay.{}", self.dtors.len());
        self.dtors.insert(key, symbol.clone());
        self.decls
            .insert("declare i64 @avocet_closure_entry(ptr)".into());
        let user_data = callback.user_data.unwrap_or(0) as usize;
        let word_ty = |ct: &avocet_ffi::CType| match ct {
            avocet_ffi::CType::Float => "float",
            avocet_ffi::CType::Double => "double",
            _ => "i64",
        };
        let mut body = String::from(
            "  %entry_word = call i64 @avocet_closure_entry(ptr %closure)\n  %fp = inttoptr i64 %entry_word to ptr\n  %c = ptrtoint ptr %closure to i64\n",
        );
        let mut call_args = vec!["i64 %c".to_string()];
        let words = callback
            .params
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != user_data);
        for (word, (_, ct)) in words.enumerate() {
            let ty = word_ty(ct);
            let _ = writeln!(
                body,
                "  %slot{word} = getelementptr i8, ptr %args, i64 {}\n  %a{word} = load {ty}, ptr %slot{word}, align 8",
                word * 8
            );
            call_args.push(format!("{ty} %a{word}"));
        }
        let ret = word_ty(&callback.ret);
        let _ = writeln!(
            body,
            "  %r = call {ret} %fp({})\n  store {ret} %r, ptr %ret, align 8\n  ret void",
            call_args.join(", ")
        );
        self.globals.push(format!(
            "define internal void {symbol}(ptr %closure, ptr %args, ptr %ret) {{\nentry:\n{body}}}"
        ));
        symbol
    }

    /// A value as a Cranelift word argument: pointers and integers as `i64` (narrow ones
    /// extended by `signed`), `f32` and `f64` as they are.
    fn emit_to_word(
        &mut self,
        out: &mut String,
        value: &str,
        ty: &MlirType,
        signed: bool,
    ) -> String {
        let ir = mlir_ty_to_llvm_ir(ty);
        let w = self.fresh("word");
        match ir.as_ref() {
            "i64" => return value.to_string(),
            "ptr" => {
                let _ = writeln!(out, "  {w} = ptrtoint ptr {value} to i64");
            }
            "double" => return value.to_string(),
            "float" => return value.to_string(),
            "i1" => {
                let _ = writeln!(out, "  {w} = zext i1 {value} to i64");
            }
            narrow => {
                let ext = if signed { "sext" } else { "zext" };
                let _ = writeln!(out, "  {w} = {ext} {narrow} {value} to i64");
            }
        }
        w
    }

    /// The inverse of [`Self::emit_to_word`] into `result`.
    fn emit_from_word(&mut self, out: &mut String, result: &str, word: &str, ty: &MlirType) {
        let ir = mlir_ty_to_llvm_ir(ty);
        let _ = match ir.as_ref() {
            "i64" | "double" | "float" => {
                writeln!(out, "  {result} = select i1 true, {ir} {word}, {ir} {word}")
            }
            "ptr" => writeln!(out, "  {result} = inttoptr i64 {word} to ptr"),
            "i1" => writeln!(out, "  {result} = icmp ne i64 {word}, 0"),
            narrow => writeln!(out, "  {result} = trunc i64 {word} to {narrow}"),
        };
    }

    /// Copy-on-write of a map or pool `value` into `result` with the status ABI of `symbol`. A
    /// uniquely owned container, whose header word is zero, skips the call: the pointer then
    /// stays in a register across the updates of a loop.
    fn emit_descriptor_cow(
        &mut self,
        out: &mut String,
        result: &str,
        value: &str,
        symbol: &str,
        cur_label: &mut String,
    ) {
        self.decls
            .insert(format!("declare i32 @{symbol}(ptr, ptr)"));
        let id = self.tmp_seq;
        self.tmp_seq += 1;
        let (header, word, unique) = (
            self.fresh("cow_header"),
            self.fresh("cow_word"),
            self.fresh("cow_unique"),
        );
        let (slot, status, ok, copy) = (
            self.fresh("cow_out"),
            self.fresh("cow_status"),
            self.fresh("cow_ok"),
            self.fresh("cow_copy"),
        );
        let _ = writeln!(self.entry_allocas, "  {slot} = alloca ptr, align 8");
        let entry = cur_label.clone();
        let _ = writeln!(
            out,
            "  {header} = getelementptr i8, ptr {value}, i64 -{}\n  {word} = load atomic i64, ptr {header} acquire, align 8\n  {unique} = icmp eq i64 {word}, 0\n  br i1 {unique}, label %cow_done_{id}, label %cow_shared_{id}{LIKELY_BRANCH_PROF}\ncow_shared_{id}:\n  {status} = call i32 @{symbol}(ptr {value}, ptr {slot})\n  {ok} = icmp eq i32 {status}, 0",
            std::mem::size_of::<avocet_rt::ObjHeader>()
        );
        *cur_label = format!("cow_shared_{id}");
        self.emit_trap_unless(
            out,
            &ok,
            avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
            cur_label,
        );
        let _ = writeln!(
            out,
            "  {copy} = load ptr, ptr {slot}, align 8\n  br label %cow_done_{id}\ncow_done_{id}:\n  {result} = phi ptr [ {value}, %{entry} ], [ {copy}, %{cur_label} ]"
        );
        *cur_label = format!("cow_done_{id}");
    }

    /// Copy-on-write for a list, record, or tuple: skips the runtime call when the object is null
    /// or has a zero Perceus header (thread-local, uniquely owned, unpinned), keeping the pointer
    /// and container fields optimizable across loop iterations.
    fn emit_direct_cow(
        &mut self,
        out: &mut String,
        result: &str,
        value: &str,
        call_template: &str,
        cur_label: &mut String,
    ) {
        let id = self.tmp_seq;
        self.tmp_seq += 1;
        let nonnull = self.fresh("cow_nonnull");
        let header = self.fresh("cow_header");
        let word = self.fresh("cow_word");
        let unique = self.fresh("cow_unique");
        let copy = self.fresh("cow_copy");
        let entry = cur_label.clone();
        let call = call_template.replace("$v", value);
        let _ = writeln!(
            out,
            "  {nonnull} = icmp ne ptr {value}, null\n  br i1 {nonnull}, label %cow_check_{id}, label %cow_done_{id}\ncow_check_{id}:\n  {header} = getelementptr i8, ptr {value}, i64 -{}\n  {word} = load atomic i64, ptr {header} monotonic, align 8\n  {unique} = icmp eq i64 {word}, 0\n  br i1 {unique}, label %cow_done_{id}, label %cow_shared_{id}{LIKELY_BRANCH_PROF}\ncow_shared_{id}:\n  {copy} = call ptr {call}\n  br label %cow_done_{id}\ncow_done_{id}:\n  {result} = phi ptr [ {value}, %{entry} ], [ {value}, %cow_check_{id} ], [ {copy}, %cow_shared_{id} ]",
            std::mem::size_of::<avocet_rt::ObjHeader>()
        );
        *cur_label = format!("cow_done_{id}");
    }

    /// Continues when the pool operation `status` is `ARENA_OK`. `ARENA_EXHAUSTED` raises
    /// `E3026` (RFC-0023) with its context; any other status is a broken descriptor contract.
    fn emit_pool_status_check(
        &mut self,
        out: &mut String,
        status: &str,
        kind_code: i64,
        op_code: i64,
        cur_label: &mut String,
    ) {
        self.decls
            .insert("declare void @avocet_record_pool_exhaustion_context(i64, i64)".into());
        self.decls.insert(DECL_AOT_TRAP.into());
        let id = self.tmp_seq;
        self.tmp_seq += 1;
        let (succeeded, exhausted) = (self.fresh("pool_status_ok"), self.fresh("pool_exhausted"));
        let ok = format!("pool_ok_{id}");
        let exhausted_code = avocet_rt::ARENA_EXHAUSTED;
        let trap = avocet_rt::aot::AotTrapKind::PoolIdentityExhausted.with_id(0);
        let invariant = avocet_rt::aot::AotTrapKind::Invariant.with_id(0);
        let exhausted_trap = self.trap_call(trap);
        let invariant_trap = self.trap_call(invariant);
        let _ = writeln!(
            out,
            "  {succeeded} = icmp eq i32 {status}, 0\n  br i1 {succeeded}, label %{ok}, label %pool_failed_{id}\npool_failed_{id}:\n  {exhausted} = icmp eq i32 {status}, {exhausted_code}\n  br i1 {exhausted}, label %pool_exhausted_{id}, label %pool_invariant_{id}\npool_exhausted_{id}:\n  call void @avocet_record_pool_exhaustion_context(i64 {kind_code}, i64 {op_code})\n  {exhausted_trap}\n  unreachable\npool_invariant_{id}:\n  {invariant_trap}\n  unreachable\n{ok}:"
        );
        *cur_label = ok;
    }

    /// Whether the handle a pool method took was live, as an `i1`: `ARENA_OK` or
    /// `ARENA_STALE`. Any other status is a broken descriptor contract and traps.
    fn emit_pool_handle_check(
        &mut self,
        out: &mut String,
        status: &str,
        cur_label: &mut String,
    ) -> String {
        let (live, stale, known) = (
            self.fresh("pool_live"),
            self.fresh("pool_stale"),
            self.fresh("pool_known"),
        );
        let _ = writeln!(
            out,
            "  {live} = icmp eq i32 {status}, 0\n  {stale} = icmp eq i32 {status}, {}\n  {known} = or i1 {live}, {stale}",
            avocet_rt::ARENA_STALE
        );
        self.emit_trap_unless(
            out,
            &known,
            avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
            cur_label,
        );
        live
    }

    /// `Pool.new` / `Pool.with_capacity(cap)` (Week 97): a pool that owns its values and clones
    /// and releases them through the element's `ValueDescriptorV1`. A negative capacity
    /// requests no pre-allocation.
    fn emit_pool_new(
        &mut self,
        out: &mut String,
        res: &MlirValue,
        cap: &str,
        attrs: &[(String, MlirAttr)],
        cur_label: &mut String,
    ) {
        let descriptor = self.map_value_descriptor(
            generic_int_attr(attrs, "value_size").max(0) as usize,
            generic_int_attr(attrs, "value_align").max(1) as usize,
            string_attr(attrs, "value_release").unwrap_or("w"),
        );
        self.decls
            .insert("declare i32 @avocet_arena_new_v1(i64, ptr, ptr)".into());
        let (negative, capacity, slot, status) = (
            self.fresh("pool_neg"),
            self.fresh("pool_cap"),
            self.fresh("pool_out"),
            self.fresh("pool_new_status"),
        );
        let _ = writeln!(self.entry_allocas, "  {slot} = alloca ptr, align 8");
        let _ = writeln!(
            out,
            "  {negative} = icmp slt i64 {cap}, 0\n  {capacity} = select i1 {negative}, i64 0, i64 {cap}\n  {status} = call i32 @avocet_arena_new_v1(i64 {capacity}, ptr {descriptor}, ptr {slot})"
        );
        let op_code = if string_attr(attrs, "op") == Some("Pool.with_capacity") {
            3
        } else {
            2
        };
        self.emit_pool_status_check(out, &status, 2, op_code, cur_label);
        let _ = writeln!(
            out,
            "  {} = load ptr, ptr {slot}, align 8",
            format_llvm_val(res)
        );
    }

    /// `pool.method(...)` as Cranelift's native `ArenaOp`s lower it (Week 97). An `Id` is an
    /// `i128` with the pool token in its high word and the packed index in its low word; the
    /// pool owns one reference to each value: `insert` and `set` move one into it, `set` releases
    /// the value it displaces, `get` boxes a clone and `remove` boxes the pool's own value.
    fn emit_pool_op(
        &mut self,
        out: &mut String,
        method: &str,
        result: Option<(&MlirValue, &MlirType)>,
        operands: &[(String, MlirType)],
        attrs: &[(String, MlirAttr)],
        cur_label: &mut String,
    ) {
        let Some((res, res_ty)) = result else {
            return;
        };
        let release = string_attr(attrs, "value_release")
            .unwrap_or("w")
            .to_string();
        let rc = release != "w";
        let value_size = generic_int_attr(attrs, "value_size").max(0) as usize;
        let value_align = generic_int_attr(attrs, "value_align").max(1) as usize;
        let value_ty = type_attr(attrs, "value_ty")
            .cloned()
            .unwrap_or(MlirType::I64);
        let value_ir = mlir_ty_to_llvm_ir(&value_ty);
        let pool = operands[0].0.clone();
        let res = format_llvm_val(res);
        let call = |this: &mut Self, out: &mut String, ret: &str, symbol: &str, args: &str| {
            let params = args
                .split(", ")
                .map(|arg| arg.split(' ').next().unwrap_or_default())
                .collect::<Vec<_>>()
                .join(", ");
            this.decls
                .insert(format!("declare {ret} @{symbol}({params})"));
            if ret == "void" {
                let _ = writeln!(out, "  call void @{symbol}({args})");
                return String::new();
            }
            let value = this.fresh("arena");
            let _ = writeln!(out, "  {value} = call {ret} @{symbol}({args})");
            value
        };
        let split = |this: &mut Self, out: &mut String, id: &str| {
            let (high, pool_id, raw) = (
                this.fresh("id_hi"),
                this.fresh("id_pool"),
                this.fresh("id_raw"),
            );
            let _ = writeln!(
                out,
                "  {raw} = trunc i128 {id} to i64\n  {high} = lshr i128 {id}, 64\n  {pool_id} = trunc i128 {high} to i64"
            );
            (pool_id, raw)
        };
        // A runtime `i64` flag or count as the result's type.
        let set_word = |out: &mut String, word: &str| {
            let line = if *res_ty == MlirType::I1 {
                format!("{res} = icmp ne i64 {word}, 0")
            } else {
                format!("{res} = add i64 {word}, 0")
            };
            let _ = writeln!(out, "  {line}");
        };
        // Stack storage laid out as the pool's descriptor says.
        let value_slot = |this: &mut Self| {
            let slot = this.fresh("pool_value");
            let ty = if value_size == 0 { "i8" } else { &value_ir };
            let _ = writeln!(
                this.entry_allocas,
                "  {slot} = alloca {ty}, align {value_align}"
            );
            slot
        };
        // Moves an operand into such a slot with a reference of its own for the pool.
        let stage = |this: &mut Self, out: &mut String, value: &str| {
            let slot = value_slot(this);
            if rc {
                this.decls.insert("declare void @avocet_dup(ptr)".into());
                let _ = writeln!(out, "  call void @avocet_dup(ptr {value})");
            }
            if value_size != 0 {
                let _ = writeln!(
                    out,
                    "  store {value_ir} {value}, ptr {slot}, align {value_align}"
                );
            }
            slot
        };
        let label = |this: &mut Self, name: &str| {
            let id = this.tmp_seq;
            this.tmp_seq += 1;
            format!("pool_{name}_{id}")
        };
        match method {
            "insert" => {
                let value = stage(self, out, &operands[1].0);
                let slot = self.fresh("pool_id_out");
                let _ = writeln!(self.entry_allocas, "  {slot} = alloca i128, align 8");
                let status = call(
                    self,
                    out,
                    "i32",
                    "avocet_arena_insert_owned_v1",
                    &format!("ptr {pool}, ptr {value}, ptr {slot}"),
                );
                self.emit_pool_status_check(out, &status, 1, 1, cur_label);
                let _ = writeln!(out, "  {res} = load i128, ptr {slot}, align 8");
            }
            "set" => {
                let (pool_id, raw) = split(self, out, &operands[1].0);
                let value = stage(self, out, &operands[2].0);
                let status = call(
                    self,
                    out,
                    "i32",
                    "avocet_arena_replace_owned_v1",
                    &format!("ptr {pool}, i64 {pool_id}, i64 {raw}, ptr {value}"),
                );
                let live = self.emit_pool_handle_check(out, &status, cur_label);
                // The slot holds the displaced value, or the rejected one of a stale handle.
                if rc {
                    let old = self.fresh("displaced");
                    let _ = writeln!(out, "  {old} = load ptr, ptr {value}, align 8");
                    self.emit_drop_value(out, &old, &release);
                }
                let word = self.fresh("pool_set");
                let _ = writeln!(out, "  {word} = zext i1 {live} to i64");
                set_word(out, &word);
            }
            "get" | "remove" => {
                let (pool_id, raw) = split(self, out, &operands[1].0);
                let slot = value_slot(self);
                let status = call(
                    self,
                    out,
                    "i32",
                    &format!("avocet_arena_{method}_owned_v1"),
                    &format!("ptr {pool}, i64 {pool_id}, i64 {raw}, ptr {slot}"),
                );
                let live = self.emit_pool_handle_check(out, &status, cur_label);
                let (some, join) = (label(self, "some"), label(self, "join"));
                let entry = cur_label.clone();
                let _ = writeln!(out, "  br i1 {live}, label %{some}, label %{join}\n{some}:");
                // The slot owns the value: a clone of `get`, the pool's own of `remove`.
                let value = if value_size == 0 {
                    "0".to_string()
                } else {
                    let value = self.fresh("pool_value");
                    let _ = writeln!(
                        out,
                        "  {value} = load {value_ir}, ptr {slot}, align {value_align}"
                    );
                    value
                };
                let niche = bool_attr(attrs, "niche_optional");
                let boxed = self.emit_map_make_some(
                    out,
                    &value,
                    &value_ty,
                    value_size,
                    bool_attr(attrs, "value_signed"),
                    niche,
                );
                let (ty, none) = if niche {
                    ("i128", "0")
                } else {
                    ("ptr", "null")
                };
                let _ = writeln!(
                    out,
                    "  br label %{join}\n{join}:\n  {res} = phi {ty} [ {none}, %{entry} ], [ {boxed}, %{some} ]"
                );
                *cur_label = join;
            }
            "contains" => {
                let (pool_id, raw) = split(self, out, &operands[1].0);
                let live = call(
                    self,
                    out,
                    "i64",
                    "avocet_arena_contains",
                    &format!("ptr {pool}, i64 {pool_id}, i64 {raw}"),
                );
                set_word(out, &live);
            }
            "len" => {
                let len = call(self, out, "i64", "avocet_arena_len", &format!("ptr {pool}"));
                set_word(out, &len);
            }
            "is_empty" => {
                let len = call(self, out, "i64", "avocet_arena_len", &format!("ptr {pool}"));
                let empty = self.fresh("empty");
                let _ = writeln!(out, "  {empty} = icmp eq i64 {len}, 0");
                let line = if *res_ty == MlirType::I1 {
                    format!("{res} = or i1 {empty}, false")
                } else {
                    format!("{res} = zext i1 {empty} to i64")
                };
                let _ = writeln!(out, "  {line}");
            }
            _ => {
                call(
                    self,
                    out,
                    "void",
                    "avocet_arena_clear",
                    &format!("ptr {pool}"),
                );
                set_word(out, "0");
            }
        }
    }

    /// Releases one reference to `value`, of release layout `layout`
    /// (`lower::release_layout`), as Cranelift's native path does: a box goes to the deferred
    /// free list with the scanner of its children, so deep structures release in O(1) stack.
    fn emit_drop_value(&mut self, out: &mut String, value: &str, layout: &str) {
        let Some(rel) = parse_release(layout) else {
            return;
        };
        let mut defs = HashMap::new();
        collect_release_defs(&rel, &mut defs);
        self.emit_release(out, value, &rel, layout, &defs, false);
    }

    /// Releases `value` of kind `rel`. In a scanner (`child`), a box child is enqueued on the
    /// deferred free list instead of being drained there.
    fn emit_release(
        &mut self,
        out: &mut String,
        value: &str,
        rel: &Release,
        layout: &str,
        defs: &HashMap<usize, BoxDef>,
        child: bool,
    ) {
        let direct = match rel {
            Release::Word => return,
            Release::Managed(symbol) => {
                self.decls.insert(format!("declare void @{symbol}(ptr)"));
                let _ = writeln!(out, "  call void @{symbol}(ptr {value})");
                return;
            }
            Release::Closure | Release::ClosureList | Release::Map => {
                let symbol = match rel {
                    Release::Closure => "avocet_closure_drop",
                    Release::Map => "avocet_map_drop_v1",
                    _ => "avocet_list_drop_closures",
                };
                self.decls.insert(format!("declare void @{symbol}(ptr)"));
                let _ = writeln!(out, "  call void @{symbol}(ptr {value})");
                return;
            }
            Release::Lists(strings) => {
                self.decls
                    .insert("declare i1 @avocet_list_drop_lists(ptr, i1 zeroext)".into());
                let tmp = self.fresh("drop");
                let _ = writeln!(
                    out,
                    "  {tmp} = call i1 @avocet_list_drop_lists(ptr {value}, i1 zeroext {strings})"
                );
                return;
            }
            Release::Str => Some("avocet_str_drop"),
            Release::List => Some("avocet_list_drop"),
            Release::StrList => Some("avocet_list_drop_str"),
            Release::Pool => Some("avocet_arena_drop"),
            _ => None,
        };
        if let Some(symbol) = direct {
            self.decls.insert(format!("declare i1 @{symbol}(ptr)"));
            let tmp = self.fresh("drop");
            let _ = writeln!(out, "  {tmp} = call i1 @{symbol}(ptr {value})");
            return;
        }
        if let Release::DropAtList(elem) = rel {
            let drop_at = self.release_elem_drop_at(layout, elem, defs);
            self.decls
                .insert("declare void @avocet_list_drop_with_drop_at(ptr, ptr)".into());
            let _ = writeln!(
                out,
                "  call void @avocet_list_drop_with_drop_at(ptr {value}, ptr {drop_at})"
            );
            return;
        }
        if let Release::Boxes(elem) = rel {
            let Some(id) = elem.box_id() else {
                return;
            };
            let scan = self.release_scanner(layout, id, defs);
            match self.fixed_box_size(&defs[&id]) {
                Some(size) => {
                    self.decls
                        .insert("declare i1 @avocet_list_drop_boxed(ptr, i64, ptr)".into());
                    let tmp = self.fresh("drop");
                    let _ = writeln!(
                        out,
                        "  {tmp} = call i1 @avocet_list_drop_boxed(ptr {value}, i64 {size}, ptr {scan})"
                    );
                }
                None => {
                    let sizer = self.release_sizer(layout, id, defs);
                    self.decls
                        .insert("declare void @avocet_list_drop_sized(ptr, ptr, ptr)".into());
                    let _ = writeln!(
                        out,
                        "  call void @avocet_list_drop_sized(ptr {value}, ptr {sizer}, ptr {scan})"
                    );
                }
            }
            return;
        }
        let Some(id) = rel.box_id() else {
            return;
        };
        let scan = self.release_scanner(layout, id, defs);
        let size = match self.fixed_box_size(&defs[&id]) {
            Some(size) => size.to_string(),
            None => {
                let sizer = self.release_sizer(layout, id, defs);
                let size = self.fresh("size");
                let _ = writeln!(out, "  {size} = call i64 {sizer}(ptr {value})");
                size
            }
        };
        if child {
            self.decls
                .insert("declare void @avocet_enqueue_deferred_child(ptr, i64, i64, ptr)".into());
            let _ = writeln!(
                out,
                "  call void @avocet_enqueue_deferred_child(ptr {value}, i64 {size}, i64 8, ptr {scan})"
            );
        } else {
            self.decls
                .insert("declare i1 @avocet_drop_deferred(ptr, i64, i64, ptr)".into());
            let tmp = self.fresh("drop");
            let _ = writeln!(
                out,
                "  {tmp} = call i1 @avocet_drop_deferred(ptr {value}, i64 {size}, i64 8, ptr {scan})"
            );
        }
    }

    /// The byte size of every box of `def`, or `None` for an enum whose variants differ.
    fn fixed_box_size(&self, def: &BoxDef) -> Option<i64> {
        match def {
            BoxDef::Record(size, _) | BoxDef::Opt(size, _) | BoxDef::Res(size, ..) => Some(*size),
            BoxDef::Enum(variants) => {
                let size = variants.first().map_or(8, |(size, _)| *size);
                variants.iter().all(|(s, _)| *s == size).then_some(size)
            }
        }
    }

    /// `i64 (ptr)`: the size of an enum box of definition `id`, by its tag (8 for null).
    fn release_sizer(&mut self, layout: &str, id: usize, defs: &HashMap<usize, BoxDef>) -> String {
        let key = format!("size:{id}:{layout}");
        if let Some(symbol) = self.dtors.get(&key) {
            return symbol.clone();
        }
        let symbol = format!("@avocet.sizer.{}", self.dtors.len());
        self.dtors.insert(key, symbol.clone());
        let mut body = String::from(
            "  %null = icmp eq ptr %p, null
  br i1 %null, label %none, label %some
none:
  ret i64 8
some:
  %tag = load i64, ptr %p, align 8
",
        );
        let mut size = "8".to_string();
        if let Some(BoxDef::Enum(variants)) = defs.get(&id) {
            for (tag, (box_size, _)) in variants.iter().enumerate() {
                let _ = writeln!(
                    body,
                    "  %is{tag} = icmp eq i64 %tag, {tag}
  %s{tag} = select i1 %is{tag}, i64 {box_size}, i64 {size}"
                );
                size = format!("%s{tag}");
            }
        }
        self.globals.push(format!(
            "define internal i64 {symbol}(ptr %p) {{
entry:
{body}  ret i64 {size}
}}"
        ));
        symbol
    }

    /// `void (ptr)`: `ValueDescriptorV1::drop_at`-compatible slot callback for
    /// `avocet_list_drop_with_drop_at` (ADR-0025 Q1).
    fn release_elem_drop_at(
        &mut self,
        layout: &str,
        elem: &Release,
        defs: &HashMap<usize, BoxDef>,
    ) -> String {
        let key = format!("drop_at:{elem:?}:{layout}");
        if let Some(symbol) = self.dtors.get(&key) {
            return symbol.clone();
        }
        let symbol = format!("@avocet.elem_drop_at.{}", self.dtors.len());
        self.dtors.insert(key, symbol.clone());
        let mut body = String::from("  %elem = load ptr, ptr %slot, align 8\n");
        self.emit_release(&mut body, "%elem", elem, layout, defs, false);
        body.push_str("  ret void\n");
        self.globals.push(format!(
            "define internal void {symbol}(ptr %slot) {{
entry:
{body}}}"
        ));
        symbol
    }

    /// `void (ptr)`: the deferred scanner releasing the children of a box of definition `id`,
    /// or `null` when it has none.
    fn release_scanner(
        &mut self,
        layout: &str,
        id: usize,
        defs: &HashMap<usize, BoxDef>,
    ) -> String {
        let key = format!("scan:{id}:{layout}");
        if let Some(symbol) = self.dtors.get(&key) {
            return symbol.clone();
        }
        let def = defs[&id].clone();
        let children: Vec<&Release> = match &def {
            BoxDef::Record(_, fields) => fields.iter().map(|(r, _)| r).collect(),
            BoxDef::Opt(_, r) => vec![r],
            BoxDef::Res(_, ok, err) => vec![ok, err],
            BoxDef::Enum(variants) => variants
                .iter()
                .flat_map(|(_, f)| f)
                .map(|(r, _)| r)
                .collect(),
        };
        let any = children.iter().any(|r| !matches!(r, Release::Word));
        if !any {
            self.dtors.insert(key, "null".into());
            return "null".into();
        }
        let symbol = format!("@avocet.scan.{}", self.dtors.len());
        // Registered first: a recursive type's scanner refers to itself.
        self.dtors.insert(key, symbol.clone());
        let mut body = String::new();
        let release_at = |this: &mut Self, body: &mut String, rel: &Release, offset: i64| {
            if matches!(rel, Release::Word) {
                return;
            }
            let slot = this.fresh("slot");
            let child = this.fresh("child");
            let _ = writeln!(
                body,
                "  {slot} = getelementptr i8, ptr %p, i64 {offset}
  {child} = load ptr, ptr {slot}, align 8"
            );
            this.emit_release(body, &child, rel, layout, defs, true);
        };
        match &def {
            BoxDef::Record(_, fields) => {
                for (rel, offset) in fields {
                    release_at(self, &mut body, rel, *offset);
                }
            }
            BoxDef::Opt(_, rel) => release_at(self, &mut body, rel, 8),
            BoxDef::Res(_, ok, err) => {
                body.push_str(
                    "  %tag = load i64, ptr %p, align 8
  %is_ok = icmp eq i64 %tag, 0
  br i1 %is_ok, label %ok, label %err
ok:
",
                );
                release_at(self, &mut body, ok, 8);
                body.push_str(
                    "  br label %done
err:
",
                );
                release_at(self, &mut body, err, 8);
                body.push_str(
                    "  br label %done
done:
",
                );
            }
            BoxDef::Enum(variants) => {
                body.push_str(
                    "  %tag = load i64, ptr %p, align 8
",
                );
                let cases: Vec<String> = (0..variants.len())
                    .map(|tag| format!("i64 {tag}, label %v{tag}"))
                    .collect();
                let _ = writeln!(body, "  switch i64 %tag, label %done [{}]", cases.join(" "));
                for (tag, (_, payloads)) in variants.iter().enumerate() {
                    let _ = writeln!(body, "v{tag}:");
                    for (rel, offset) in payloads {
                        release_at(self, &mut body, rel, *offset);
                    }
                    body.push_str(
                        "  br label %done
",
                    );
                }
                body.push_str(
                    "done:
",
                );
            }
        }
        self.globals.push(format!(
            "define internal void {symbol}(ptr %p) {{
entry:
{body}  ret void
}}"
        ));
        symbol
    }

    /// String interpolation as Cranelift's native path builds it: each part is converted to a
    /// string (`avocet_str_from_i64/f64/bool`) and appended to an accumulator that starts as
    /// the empty (null) string; the parts are borrowed, the temporaries released.
    fn emit_str_interp(
        &mut self,
        out: &mut String,
        result: &MlirValue,
        operands: &[(MlirValue, MlirType)],
        remap: &HashMap<String, String>,
    ) {
        self.decls
            .insert("declare ptr @avocet_str_concat(ptr, ptr)".into());
        self.decls.insert("declare i1 @avocet_str_drop(ptr)".into());
        let mut acc = "null".to_string();
        for (value, ty) in operands {
            let v = self.resolve_val(value, remap);
            let text = match ty {
                MlirType::AvocetStr => None,
                MlirType::F64 | MlirType::F32 => {
                    self.decls
                        .insert("declare ptr @avocet_str_from_f64(double)".into());
                    let wide = if *ty == MlirType::F32 {
                        let wide = self.fresh("interp_f");
                        let _ = writeln!(out, "  {wide} = fpext float {v} to double");
                        wide
                    } else {
                        v.clone()
                    };
                    let text = self.fresh("interp_text");
                    let _ = writeln!(
                        out,
                        "  {text} = call ptr @avocet_str_from_f64(double {wide})"
                    );
                    Some(text)
                }
                MlirType::I1 => {
                    self.decls
                        .insert("declare ptr @avocet_str_from_bool(i64)".into());
                    let word = self.fresh("interp_b");
                    let text = self.fresh("interp_text");
                    let _ = writeln!(
                        out,
                        "  {word} = zext i1 {v} to i64\n  {text} = call ptr @avocet_str_from_bool(i64 {word})"
                    );
                    Some(text)
                }
                _ => {
                    self.decls
                        .insert("declare ptr @avocet_str_from_i64(i64)".into());
                    let text = self.fresh("interp_text");
                    let _ = writeln!(out, "  {text} = call ptr @avocet_str_from_i64(i64 {v})");
                    Some(text)
                }
            };
            let part = text.clone().unwrap_or(v);
            let next = self.fresh("interp_acc");
            let _ = writeln!(
                out,
                "  {next} = call ptr @avocet_str_concat(ptr {acc}, ptr {part})"
            );
            if acc != "null" {
                let tmp = self.fresh("interp_drop");
                let _ = writeln!(out, "  {tmp} = call i1 @avocet_str_drop(ptr {acc})");
            }
            if let Some(text) = text {
                let tmp = self.fresh("interp_drop");
                let _ = writeln!(out, "  {tmp} = call i1 @avocet_str_drop(ptr {text})");
            }
            acc = next;
        }
        let _ = writeln!(
            out,
            "  {} = select i1 true, ptr {acc}, ptr {acc}",
            format_llvm_val(result)
        );
    }

    /// Traps with `code` (an `AotTrapKind` operand) unless the `i1` value `cond` holds.
    #[allow(clippy::too_many_arguments)]
    fn emit_map_insert_owned(
        &mut self,
        out: &mut String,
        map: &str,
        key: &str,
        key_ty: &MlirType,
        value: &str,
        value_ty: &MlirType,
        value_size: usize,
        value_align: usize,
        cur_label: &mut String,
    ) {
        self.decls
            .insert("declare i32 @avocet_map_insert_owned_v1(ptr, i64, ptr)".into());
        let key = self.emit_bits_word(out, key, key_ty);
        let slot = self.fresh("map_insert_slot");
        let status = self.fresh("map_insert_status");
        let ok = self.fresh("map_insert_ok");
        if value_size == 0 {
            let _ = writeln!(self.entry_allocas, "  {slot} = alloca [1 x i8], align 1");
        } else {
            let value_ty_ir = mlir_ty_to_llvm_ir(value_ty);
            let _ = writeln!(
                self.entry_allocas,
                "  {slot} = alloca {value_ty_ir}, align {value_align}"
            );
            let _ = writeln!(
                out,
                "  store {value_ty_ir} {value}, ptr {slot}, align {value_align}"
            );
        }
        let _ = writeln!(
            out,
            "  {status} = call i32 @avocet_map_insert_owned_v1(ptr {map}, i64 {key}, ptr {slot})\n  {ok} = icmp eq i32 {status}, 0"
        );
        self.emit_trap_unless(
            out,
            &ok,
            avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
            cur_label,
        );
    }

    fn emit_tagged_box_new(
        &mut self,
        out: &mut String,
        res_ir: &str,
        box_size: i64,
        tag: i64,
        value: &str,
        ty: &MlirType,
    ) {
        if box_size <= 16 {
            let word = self.value_to_word(out, value, ty);
            self.decls
                .insert("declare ptr @avocet_tagged_new1(i64, i64)".into());
            let _ = writeln!(
                out,
                "  {res_ir} = call ptr @avocet_tagged_new1(i64 {tag}, i64 {word})"
            );
        } else {
            let arity = (box_size - 8) / 8;
            self.decls
                .insert("declare ptr @avocet_tagged_alloc(i64, i64)".into());
            let _ = writeln!(
                out,
                "  {res_ir} = call ptr @avocet_tagged_alloc(i64 {tag}, i64 {arity})"
            );
            let slot = self.fresh("tagged_slot");
            let _ = writeln!(out, "  {slot} = getelementptr i8, ptr {res_ir}, i64 8");
            if *ty == MlirType::I128 {
                let _ = writeln!(out, "  store i128 {value}, ptr {slot}, align 8");
            } else {
                let word = self.value_to_word(out, value, ty);
                let _ = writeln!(out, "  store i64 {word}, ptr {slot}, align 8");
            }
        }
    }

    fn emit_map_make_some(
        &mut self,
        out: &mut String,
        value: &str,
        value_ty: &MlirType,
        value_size: usize,
        value_signed: bool,
        niche_optional: bool,
    ) -> String {
        if niche_optional {
            return value.to_string();
        }
        if value_size > 8 || *value_ty == MlirType::I128 {
            let boxed = self.fresh("map_some_box");
            self.emit_tagged_box_new(out, &boxed, 24, 1, value, value_ty);
            return boxed;
        }
        self.decls
            .insert("declare ptr @avocet_tagged_new1(i64, i64)".into());
        let word = if value_size == 0 {
            "0".to_string()
        } else {
            let value_ty_ir = mlir_ty_to_llvm_ir(value_ty);
            match value_ty_ir.as_ref() {
                "ptr" => {
                    let word = self.fresh("map_some_word");
                    let _ = writeln!(out, "  {word} = ptrtoint ptr {value} to i64");
                    word
                }
                "double" => {
                    let word = self.fresh("map_some_word");
                    let _ = writeln!(out, "  {word} = bitcast double {value} to i64");
                    word
                }
                "float" => {
                    let bits = self.fresh("map_some_bits32");
                    let word = self.fresh("map_some_word");
                    let _ = writeln!(
                        out,
                        "  {bits} = bitcast float {value} to i32\n  {word} = zext i32 {bits} to i64"
                    );
                    word
                }
                "i1" => {
                    let word = self.fresh("map_some_word");
                    let _ = writeln!(out, "  {word} = zext i1 {value} to i64");
                    word
                }
                "i8" | "i16" | "i32" => {
                    let word = self.fresh("map_some_word");
                    let op = if value_signed { "sext" } else { "zext" };
                    let _ = writeln!(out, "  {word} = {op} {value_ty_ir} {value} to i64");
                    word
                }
                _ => value.to_string(),
            }
        };
        let boxed = self.fresh("map_some_box");
        let _ = writeln!(
            out,
            "  {boxed} = call ptr @avocet_tagged_new1(i64 1, i64 {word})"
        );
        boxed
    }

    fn map_cursor_output(&mut self, out: &mut String, cursor: &str, index: usize) -> String {
        let offset = avocet_rt::AVOCET_MAP_ITER_STATE_BYTES + index * 8;
        let slot = self.fresh("map_iter_out");
        let _ = writeln!(
            out,
            "  {slot} = getelementptr i8, ptr {cursor}, i64 {offset}"
        );
        slot
    }

    fn emit_map_iteration_step(
        &mut self,
        out: &mut String,
        op_name: &str,
        result: &Option<(MlirValue, MlirType)>,
        operands: &[(MlirValue, MlirType)],
        cur_label: &mut String,
        remap: &HashMap<String, String>,
    ) {
        let trap = avocet_rt::aot::AotTrapKind::Invariant.with_id(0);
        match (op_name, result, operands) {
            ("avocet.map_iter_begin", None, [(map, _), (cursor, _)]) => {
                self.decls
                    .insert("declare i32 @avocet_map_iter_begin_v1(ptr, ptr)".into());
                let map = self.resolve_val(map, remap);
                let cursor = self.resolve_val(cursor, remap);
                let status = self.fresh("map_iter_status");
                let ok = self.fresh("map_iter_ok");
                let _ = writeln!(
                    out,
                    "  {status} = call i32 @avocet_map_iter_begin_v1(ptr {map}, ptr {cursor})
  {ok} = icmp eq i32 {status}, 0"
                );
                self.emit_trap_unless(out, &ok, trap, cur_label);
            }
            ("avocet.map_iter_next", Some((res, _)), [(cursor, _)]) => {
                self.decls.insert(
                    "declare i32 @avocet_map_iter_next_v1(ptr, ptr, ptr, ptr, ptr, ptr)".into(),
                );
                let cursor = self.resolve_val(cursor, remap);
                let word = self.map_cursor_output(out, &cursor, 0);
                let bytes = self.map_cursor_output(out, &cursor, 1);
                let len = self.map_cursor_output(out, &cursor, 2);
                let value = self.map_cursor_output(out, &cursor, 3);
                let found = self.map_cursor_output(out, &cursor, 4);
                let status = self.fresh("map_iter_status");
                let ok = self.fresh("map_iter_ok");
                let _ = writeln!(
                    out,
                    "  {status} = call i32 @avocet_map_iter_next_v1(ptr {cursor}, ptr {word}, ptr {bytes}, ptr {len}, ptr {value}, ptr {found})
  {ok} = icmp eq i32 {status}, 0"
                );
                self.emit_trap_unless(out, &ok, trap, cur_label);
                let found_byte = self.fresh("map_iter_found");
                let res = format_llvm_val(res);
                let _ = writeln!(
                    out,
                    "  {found_byte} = load i8, ptr {found}, align 1
  {res} = icmp ne i8 {found_byte}, 0"
                );
            }
            ("avocet.map_iter_end", None, [(cursor, _)]) => {
                self.decls
                    .insert("declare void @avocet_map_iter_end_v1(ptr)".into());
                let cursor = self.resolve_val(cursor, remap);
                let _ = writeln!(out, "  call void @avocet_map_iter_end_v1(ptr {cursor})");
            }
            _ => unreachable!("verified Map iteration operation"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_map_lookup_borrowed(
        &mut self,
        out: &mut String,
        res: &MlirValue,
        map: &str,
        key: &str,
        key_ty: &MlirType,
        value_ty: &MlirType,
        value_size: usize,
        value_align: usize,
        cur_label: &mut String,
    ) {
        self.decls.insert(
            "declare i32 @avocet_map_lookup_borrowed_v1(ptr, i64, ptr, i64, ptr, ptr)".into(),
        );
        let (key_word, key_bytes, key_len) = if *key_ty == MlirType::AvocetStr {
            self.decls
                .insert("declare ptr @avocet_str_as_c_str(ptr)".into());
            self.decls.insert("declare i64 @avocet_str_len(ptr)".into());
            let bytes = self.fresh("map_key_bytes");
            let len = self.fresh("map_key_len");
            let _ = writeln!(
                out,
                "  {bytes} = call ptr @avocet_str_as_c_str(ptr {key})\n  {len} = call i64 @avocet_str_len(ptr {key})"
            );
            ("0".to_string(), bytes, len)
        } else {
            (
                self.emit_bits_word(out, key, key_ty),
                "null".to_string(),
                "0".to_string(),
            )
        };
        let val_ptr_slot = self.fresh("map_borrow_ptr_slot");
        let found_slot = self.fresh("map_borrow_found_slot");
        let _ = writeln!(
            self.entry_allocas,
            "  {val_ptr_slot} = alloca ptr, align 8\n  {found_slot} = alloca i8, align 1"
        );
        let status = self.fresh("map_borrow_status");
        let ok = self.fresh("map_borrow_ok");
        let found = self.fresh("map_borrow_found");
        let found_bool = self.fresh("map_borrow_found_bool");
        let _ = writeln!(
            out,
            "  {status} = call i32 @avocet_map_lookup_borrowed_v1(ptr {map}, i64 {key_word}, ptr {key_bytes}, i64 {key_len}, ptr {val_ptr_slot}, ptr {found_slot})\n  {ok} = icmp eq i32 {status}, 0"
        );
        self.emit_trap_unless(
            out,
            &ok,
            avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
            cur_label,
        );
        let _ = writeln!(
            out,
            "  {found} = load i8, ptr {found_slot}, align 1\n  {found_bool} = icmp ne i8 {found}, 0"
        );
        self.emit_trap_unless(
            out,
            &found_bool,
            avocet_rt::aot::AotTrapKind::MapKeyNotFound.with_id(0),
            cur_label,
        );
        self.emit_borrowed_map_slot_load(
            out,
            res,
            value_ty,
            value_size,
            value_align,
            &val_ptr_slot,
        );
    }

    fn emit_borrowed_map_slot_load(
        &mut self,
        out: &mut String,
        res: &MlirValue,
        value_ty: &MlirType,
        value_size: usize,
        value_align: usize,
        val_ptr_slot: &str,
    ) {
        let res_ir = format_llvm_val(res);
        if value_size == 0 {
            let _ = writeln!(out, "  {res_ir} = add i64 0, 0");
            return;
        }
        let val_ptr = self.fresh("map_borrow_val_ptr");
        let value_ty_ir = mlir_ty_to_llvm_ir(value_ty);
        let align = value_align.clamp(1, 8);
        let _ = writeln!(out, "  {val_ptr} = load ptr, ptr {val_ptr_slot}, align 8");
        if value_ty_ir == "i1" {
            let byte = self.fresh("map_borrow_bool_byte");
            let _ = writeln!(
                out,
                "  {byte} = load i8, ptr {val_ptr}, align 1\n  {res_ir} = icmp ne i8 {byte}, 0"
            );
        } else {
            let _ = writeln!(
                out,
                "  {res_ir} = load {value_ty_ir}, ptr {val_ptr}, align {align}"
            );
        }
    }

    fn emit_rt_call(
        &mut self,
        out: &mut String,
        result: &Option<(MlirValue, MlirType)>,
        operands: &[(MlirValue, MlirType)],
        attrs: &[(String, MlirAttr)],
        remap: &HashMap<String, String>,
    ) {
        let Some(symbol) = string_attr(attrs, "symbol") else {
            return;
        };
        let Some(idx) = avocet_rt::core_fn_index(symbol) else {
            return;
        };
        let desc = &avocet_rt::CORE_FNS[idx];
        let abi_ir = |abi: avocet_rt::CoreAbi| match abi {
            avocet_rt::CoreAbi::I64 => "i64",
            avocet_rt::CoreAbi::I32 => "i32",
            avocet_rt::CoreAbi::F64 => "double",
        };
        let param_irs: Vec<&'static str> = desc.params.iter().copied().map(abi_ir).collect();
        let ret_ir = desc.ret.map_or("void", abi_ir);
        self.decls.insert(format!(
            "declare {ret_ir} @{symbol}({})",
            param_irs.join(", ")
        ));
        let mut call_args = Vec::with_capacity(desc.params.len());
        for ((val, ty), &param_abi) in operands.iter().zip(desc.params) {
            let v = self.resolve_val(val, remap);
            let src_ir = mlir_ty_to_llvm_ir(ty);
            let arg = match (param_abi, src_ir.as_ref()) {
                (avocet_rt::CoreAbi::I64, "i64") => v,
                (avocet_rt::CoreAbi::I64, "ptr") => {
                    let word = self.fresh("rt_arg");
                    let _ = writeln!(out, "  {word} = ptrtoint ptr {v} to i64");
                    word
                }
                (avocet_rt::CoreAbi::I64, "i1" | "i8" | "i16" | "i32") => {
                    let word = self.fresh("rt_arg");
                    let _ = writeln!(out, "  {word} = zext {src_ir} {v} to i64");
                    word
                }
                (avocet_rt::CoreAbi::I64, "double") => {
                    let word = self.fresh("rt_arg");
                    let _ = writeln!(out, "  {word} = bitcast double {v} to i64");
                    word
                }
                (avocet_rt::CoreAbi::I64, "float") => {
                    let bits = self.fresh("rt_arg_f32");
                    let word = self.fresh("rt_arg");
                    let _ = writeln!(
                        out,
                        "  {bits} = bitcast float {v} to i32\n  {word} = zext i32 {bits} to i64"
                    );
                    word
                }
                (avocet_rt::CoreAbi::I32, "i32") => v,
                (avocet_rt::CoreAbi::I32, "i64") => {
                    let narrow = self.fresh("rt_arg");
                    let _ = writeln!(out, "  {narrow} = trunc i64 {v} to i32");
                    narrow
                }
                (avocet_rt::CoreAbi::I32, "i1" | "i8" | "i16") => {
                    let wide = self.fresh("rt_arg");
                    let _ = writeln!(out, "  {wide} = zext {src_ir} {v} to i32");
                    wide
                }
                (avocet_rt::CoreAbi::F64, "double") => v,
                (avocet_rt::CoreAbi::F64, "float") => {
                    let wide = self.fresh("rt_arg");
                    let _ = writeln!(out, "  {wide} = fpext float {v} to double");
                    wide
                }
                _ => v,
            };
            call_args.push(format!("{} {arg}", abi_ir(param_abi)));
        }
        let args_str = call_args.join(", ");
        if desc.ret.is_none() {
            let _ = writeln!(out, "  call void @{symbol}({args_str})");
            if let Some((res, ty)) = result {
                let ty_ir = mlir_ty_to_llvm_ir(ty);
                let zero = llvm_zero_literal(&ty_ir);
                let _ = writeln!(
                    out,
                    "  {} = select i1 true, {ty_ir} {zero}, {ty_ir} {zero}",
                    format_llvm_val(res)
                );
            }
            return;
        }
        let Some((res, res_ty)) = result else {
            let _ = writeln!(out, "  call {ret_ir} @{symbol}({args_str})");
            return;
        };
        let res_ir = format_llvm_val(res);
        let target_ir = mlir_ty_to_llvm_ir(res_ty);
        if target_ir == ret_ir {
            let _ = writeln!(out, "  {res_ir} = call {ret_ir} @{symbol}({args_str})");
        } else {
            let raw = self.fresh("rt_ret");
            let _ = writeln!(out, "  {raw} = call {ret_ir} @{symbol}({args_str})");
            match (ret_ir, target_ir.as_ref()) {
                ("i64", "ptr") => {
                    let _ = writeln!(out, "  {res_ir} = inttoptr i64 {raw} to ptr");
                }
                ("i64", "i1") => {
                    let _ = writeln!(out, "  {res_ir} = icmp ne i64 {raw}, 0");
                }
                ("i64", "i8" | "i16" | "i32") => {
                    let _ = writeln!(out, "  {res_ir} = trunc i64 {raw} to {target_ir}");
                }
                ("i64", "double") => {
                    let _ = writeln!(out, "  {res_ir} = bitcast i64 {raw} to double");
                }
                ("i64", "float") => {
                    let bits = self.fresh("rt_ret_f32");
                    let _ = writeln!(
                        out,
                        "  {bits} = trunc i64 {raw} to i32\n  {res_ir} = bitcast i32 {bits} to float"
                    );
                }
                ("i32", "i64") => {
                    let _ = writeln!(out, "  {res_ir} = sext i32 {raw} to i64");
                }
                ("i32", "i1") => {
                    let _ = writeln!(out, "  {res_ir} = icmp ne i32 {raw}, 0");
                }
                ("double", "float") => {
                    let _ = writeln!(out, "  {res_ir} = fptrunc double {raw} to float");
                }
                _ => {
                    let zero = llvm_zero_literal(&target_ir);
                    let _ = writeln!(
                        out,
                        "  {res_ir} = select i1 true, {target_ir} {zero}, {target_ir} {zero}"
                    );
                }
            }
        }
        if bool_attr(attrs, "dup_elements") && target_ir == "ptr" {
            self.decls
                .insert("declare void @avocet_list_dup_elems(ptr)".into());
            let _ = writeln!(out, "  call void @avocet_list_dup_elems(ptr {res_ir})");
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_map_read(
        &mut self,
        out: &mut String,
        res: &MlirValue,
        map: &str,
        key: &str,
        key_ty: &MlirType,
        value_ty: &MlirType,
        value_size: usize,
        value_align: usize,
        mode: LlvmMapReadMode,
        cur_label: &mut String,
    ) {
        let runtime_fn = match mode {
            LlvmMapReadMode::Index => "avocet_map_get_owned_v1",
            LlvmMapReadMode::Optional { runtime_fn, .. } => runtime_fn,
        };
        self.decls
            .insert(format!("declare i32 @{runtime_fn}(ptr, i64, ptr, ptr)"));
        let key = self.emit_bits_word(out, key, key_ty);
        let slot = self.fresh("map_read_slot");
        let found_slot = self.fresh("map_read_found_slot");
        let status = self.fresh("map_read_status");
        let succeeded = self.fresh("map_read_ok");
        let found = self.fresh("map_read_found");
        let found_bool = self.fresh("map_read_found_bool");
        let value_ty_ir = mlir_ty_to_llvm_ir(value_ty);
        if value_size == 0 {
            let _ = writeln!(
                self.entry_allocas,
                "  {slot} = alloca [1 x i8], align 1\n  {found_slot} = alloca i8, align 1"
            );
        } else {
            let _ = writeln!(
                self.entry_allocas,
                "  {slot} = alloca {value_ty_ir}, align {value_align}\n  {found_slot} = alloca i8, align 1"
            );
        }
        let _ = writeln!(
            out,
            "  {status} = call i32 @{runtime_fn}(ptr {map}, i64 {key}, ptr {slot}, ptr {found_slot})\n  {succeeded} = icmp eq i32 {status}, 0"
        );
        self.emit_trap_unless(
            out,
            &succeeded,
            avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
            cur_label,
        );
        let _ = writeln!(
            out,
            "  {found} = load i8, ptr {found_slot}, align 1\n  {found_bool} = icmp ne i8 {found}, 0"
        );
        match mode {
            LlvmMapReadMode::Index => {
                self.emit_trap_unless(
                    out,
                    &found_bool,
                    avocet_rt::aot::AotTrapKind::MapKeyNotFound.with_id(0),
                    cur_label,
                );
                if value_size == 0 {
                    let _ = writeln!(out, "  {} = add i64 0, 0", format_llvm_val(res));
                } else {
                    let _ = writeln!(
                        out,
                        "  {} = load {value_ty_ir}, ptr {slot}, align {value_align}",
                        format_llvm_val(res)
                    );
                }
            }
            LlvmMapReadMode::Optional {
                value_signed,
                niche_optional,
                ..
            } => {
                let some = self.fresh("map_read_some");
                let none = self.fresh("map_read_none");
                let join = self.fresh("map_read_join");
                let some_label = some.trim_start_matches('%');
                let none_label = none.trim_start_matches('%');
                let join_label = join.trim_start_matches('%');
                let _ = writeln!(
                    out,
                    "  br i1 {found_bool}, label {some}, label {none}\n{some_label}:"
                );
                let loaded = if value_size == 0 {
                    "0".to_string()
                } else {
                    let value = self.fresh("map_read_value");
                    let _ = writeln!(
                        out,
                        "  {value} = load {value_ty_ir}, ptr {slot}, align {value_align}"
                    );
                    value
                };
                let some_val = self.emit_map_make_some(
                    out,
                    &loaded,
                    value_ty,
                    value_size,
                    value_signed,
                    niche_optional,
                );
                let (phi_ty, none_val) = if niche_optional {
                    ("i128", "0")
                } else {
                    ("ptr", "null")
                };
                let _ = writeln!(
                    out,
                    "  br label {join}\n{none_label}:\n  br label {join}\n{join_label}:\n  {} = phi {phi_ty} [ {some_val}, {some} ], [ {none_val}, {none} ]",
                    format_llvm_val(res)
                );
                *cur_label = join_label.to_string();
            }
        }
    }

    /// Interns a read-only LLVM global byte string for a `std` source file name.
    fn call_site_file_global(&mut self) -> (String, usize) {
        let Some(file) = self.source_file.clone() else {
            return ("null".to_string(), 0);
        };
        if file.is_empty() {
            return ("null".to_string(), 0);
        }
        let len = file.len();
        if let Some(sym) = self.call_site_file_globals.get(&file) {
            return (sym.clone(), len);
        }
        let id = self.call_site_file_globals.len();
        let sym = format!("@.cs_file_{id}");
        let escaped = escape_llvm_bytes(file.as_bytes());
        self.globals.push(format!(
            "{sym} = private unnamed_addr constant [{len} x i8] c\"{escaped}\", align 1"
        ));
        self.call_site_file_globals.insert(file, sym.clone());
        (sym, len)
    }

    /// Interns a 1-element read-only `TrapSite { line, col }` constant for LLVM `$call_site` traps.
    fn call_site_pos_global(&mut self, site: TrapSite) -> String {
        if let Some(sym) = self.call_site_pos_globals.get(&site) {
            return sym.clone();
        }
        let id = self.call_site_pos_globals.len();
        let sym = format!("@.cs_site_{id}");
        let (line, col) = site;
        self.globals.push(format!(
            "{sym} = private unnamed_addr constant {{ i32, i32 }} {{ i32 {line}, i32 {col} }}, align 4"
        ));
        self.call_site_pos_globals.insert(site, sym.clone());
        sym
    }

    /// Emits any cold-path instructions needed to materialize the active `$call_site` as an `i32`.
    fn materialize_call_site_i32(&mut self) -> Option<(String, String)> {
        if !self.executable {
            return None;
        }
        let cs = self.call_site.clone()?;
        match cs {
            LlvmCallSite::Param { value, ty } => {
                if ty == "i32" {
                    Some((String::new(), value))
                } else {
                    let cs32 = self.fresh("cs32");
                    Some((format!("{cs32} = trunc {ty} {value} to i32\n  "), cs32))
                }
            }
            LlvmCallSite::AsyncFrame { offset, ty, align } => {
                let slot = self.fresh("cs_slot");
                let raw = self.fresh("cs_raw");
                let mut pre = format!(
                    "{slot} = getelementptr i8, ptr %frame, i64 {offset}\n  {raw} = load {ty}, ptr {slot}, align {align}\n  "
                );
                if ty == "i32" {
                    Some((pre, raw))
                } else {
                    let cs32 = self.fresh("cs32");
                    let _ = write!(pre, "{cs32} = trunc {ty} {raw} to i32\n  ");
                    Some((pre, cs32))
                }
            }
        }
    }

    /// The call that raises `avocet_trap_list_bounds` (or `_with_call_site` inside a `std` body).
    fn list_bounds_trap_call(&mut self, index: &str, len: &str, line: i64, col: i64) -> String {
        if let Some((pre, cs32)) = self.materialize_call_site_i32() {
            self.decls.insert(
                "declare void @avocet_trap_list_bounds_with_call_site(i64, i64, i32, i32, ptr, i64, i32) noreturn cold"
                    .into(),
            );
            let (file_gv, file_len) = self.call_site_file_global();
            return format!(
                "{pre}call void @avocet_trap_list_bounds_with_call_site(i64 {index}, i64 {len}, i32 {line}, i32 {col}, ptr {file_gv}, i64 {file_len}, i32 {cs32})"
            );
        }
        self.decls.insert(
            "declare void @avocet_trap_list_bounds(i64, i64, i32, i32) noreturn cold".into(),
        );
        format!("call void @avocet_trap_list_bounds(i64 {index}, i64 {len}, i32 {line}, i32 {col})")
    }

    /// The call that raises `trap`, an operand of `avocet_aot_trap`. A numeric trap also reports
    /// the position of the current operation; inside a `$call_site`-bearing `std` body every trap
    /// reports both the `std` location and the originating call site.
    fn trap_call(&mut self, trap: i64) -> String {
        if let Some((pre, cs32)) = self.materialize_call_site_i32() {
            self.decls.insert(
                "declare void @avocet_aot_trap_with_call_site(i64, ptr, ptr, i64, i32) noreturn cold"
                    .into(),
            );
            let code_word = trap & !0xffff_ffff_i64;
            let site_gv = self.call_site_pos_global(self.trap_site);
            let (file_gv, file_len) = self.call_site_file_global();
            return format!(
                "{pre}call void @avocet_aot_trap_with_call_site(i64 {code_word}, ptr {site_gv}, ptr {file_gv}, i64 {file_len}, i32 {cs32})"
            );
        }
        const SHIFT: i64 = AotTrapKind::InvalidShiftCount.with_id(0);
        const CLAMP: i64 = AotTrapKind::InvalidClampBounds.with_id(0);
        if matches!(
            trap,
            DIVISION_BY_ZERO_TRAP | INTEGER_OVERFLOW_TRAP | SHIFT | CLAMP
        ) {
            self.decls
                .insert("declare void @avocet_aot_trap_at(i32, i32, i32) noreturn cold".into());
            let (line, col) = self.trap_site;
            let code = trap >> 32;
            format!("call void @avocet_aot_trap_at(i32 {code}, i32 {line}, i32 {col})")
        } else {
            self.decls.insert(DECL_AOT_TRAP.into());
            format!("call void @avocet_aot_trap(i64 {trap})")
        }
    }

    fn emit_trap_unless(
        &mut self,
        out: &mut String,
        cond: &str,
        code: i64,
        cur_label: &mut String,
    ) {
        let trap = self.trap_call(code);
        let id = self.tmp_seq;
        self.tmp_seq += 1;
        let ok = format!("check_ok_{id}");
        let fail = format!("check_fail_{id}");
        let _ = writeln!(
            out,
            "  br i1 {cond}, label %{ok}, label %{fail}{LIKELY_BRANCH_PROF}\n{fail}:\n  {trap}\n  unreachable\n{ok}:"
        );
        *cur_label = ok;
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_checked_int(
        &mut self,
        out: &mut String,
        result: &MlirValue,
        lhs: &str,
        rhs: &str,
        op: &str,
        signed: bool,
        cur_label: &mut String,
    ) {
        if matches!(op, "div" | "rem") {
            let nonzero = self.fresh("div_nonzero");
            let _ = writeln!(out, "  {nonzero} = icmp ne i64 {rhs}, 0");
            self.emit_trap_unless(out, &nonzero, DIVISION_BY_ZERO_TRAP, cur_label);
            let mut rhs = rhs.to_owned();
            if signed {
                let neg1 = self.fresh("div_neg1");
                let _ = writeln!(out, "  {neg1} = icmp eq i64 {rhs}, -1");
                if op == "rem" {
                    let safe = self.fresh("rem_safe");
                    let _ = writeln!(out, "  {safe} = select i1 {neg1}, i64 1, i64 {rhs}");
                    rhs = safe;
                } else {
                    let min = self.fresh("div_min");
                    let bad = self.fresh("div_bad");
                    let valid = self.fresh("div_valid");
                    let _ = writeln!(
                        out,
                        "  {min} = icmp eq i64 {lhs}, -9223372036854775808\n  {bad} = and i1 {min}, {neg1}\n  {valid} = xor i1 {bad}, true"
                    );
                    self.emit_trap_unless(out, &valid, INTEGER_OVERFLOW_TRAP, cur_label);
                }
            }
            let prefix = if signed { "s" } else { "u" };
            let _ = writeln!(
                out,
                "  {} = {prefix}{op} i64 {lhs}, {rhs}",
                format_llvm_val(result)
            );
            return;
        }
        let prefix = if signed { "s" } else { "u" };
        let intr = format!("@llvm.{prefix}{op}.with.overflow.i64");
        self.decls
            .insert(format!("declare {{ i64, i1 }} {intr}(i64, i64)"));
        let pair = self.fresh("arith_pair");
        let bad = self.fresh("arith_bad");
        let valid = self.fresh("arith_valid");
        let _ = writeln!(
            out,
            "  {pair} = call {{ i64, i1 }} {intr}(i64 {lhs}, i64 {rhs})\n  {} = extractvalue {{ i64, i1 }} {pair}, 0\n  {bad} = extractvalue {{ i64, i1 }} {pair}, 1\n  {valid} = xor i1 {bad}, true",
            format_llvm_val(result)
        );
        self.emit_trap_unless(out, &valid, INTEGER_OVERFLOW_TRAP, cur_label);
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_checked_clamp(
        &mut self,
        out: &mut String,
        result: &MlirValue,
        result_ty: &MlirType,
        value: &str,
        lo: &str,
        hi: &str,
        mlir_ty: &MlirType,
        value_type: &str,
        bounds_proven_valid: bool,
        cur_label: &mut String,
    ) {
        let is_float = matches!(mlir_ty, MlirType::F32 | MlirType::F64);
        let unsigned = value_type.starts_with('u');
        if !bounds_proven_valid {
            let valid = self.fresh("clamp_bounds_valid");
            if is_float {
                let _ = writeln!(
                    out,
                    "  {valid} = fcmp ole {} {lo}, {hi}",
                    mlir_ty_to_llvm_ir(mlir_ty)
                );
            } else {
                let cmp = if unsigned { "ule" } else { "sle" };
                let _ = writeln!(out, "  {valid} = icmp {cmp} i64 {lo}, {hi}");
            }
            let id = self.tmp_seq;
            self.tmp_seq += 1;
            let ok = format!("clamp_ok_{id}");
            let fail = format!("clamp_fail_{id}");
            self.decls
                .insert("declare void @avocet_record_clamp_context(i64, i64, i64)".into());
            let code = numeric_type_code(value_type);
            let record_bits = |this: &mut Self, out: &mut String, item: &str, suffix: &str| {
                if *mlir_ty == MlirType::F64 {
                    let bits = this.fresh(&format!("clamp_{suffix}_bits"));
                    let _ = writeln!(out, "  {bits} = bitcast double {item} to i64");
                    bits
                } else if *mlir_ty == MlirType::F32 {
                    let bits32 = this.fresh(&format!("clamp_{suffix}_bits32"));
                    let bits = this.fresh(&format!("clamp_{suffix}_bits"));
                    let _ = writeln!(
                        out,
                        "  {bits32} = bitcast float {item} to i32\n  {bits} = zext i32 {bits32} to i64"
                    );
                    bits
                } else {
                    item.to_string()
                }
            };
            let lo_bits = record_bits(self, out, lo, "lo");
            let hi_bits = record_bits(self, out, hi, "hi");
            let trap = self.trap_call(AotTrapKind::InvalidClampBounds.with_id(0));
            let _ = writeln!(
                out,
                "  br i1 {valid}, label %{ok}, label %{fail}\n{fail}:\n  call void @avocet_record_clamp_context(i64 {lo_bits}, i64 {hi_bits}, i64 {code})\n  {trap}\n  unreachable\n{ok}:"
            );
            *cur_label = ok;
        }
        let below = self.fresh("clamp_below");
        let above = self.fresh("clamp_above");
        let (lt, gt) = if is_float {
            ("olt", "ogt")
        } else if unsigned {
            ("ult", "ugt")
        } else {
            ("slt", "sgt")
        };
        let llvm_ty = mlir_ty_to_llvm_ir(mlir_ty);
        let compare = if is_float { "fcmp" } else { "icmp" };
        let high_or_value = self.fresh("clamp_high_or_value");
        let _ = writeln!(
            out,
            "  {below} = {compare} {lt} {llvm_ty} {value}, {lo}\n  {above} = {compare} {gt} {llvm_ty} {value}, {hi}\n  {high_or_value} = select i1 {above}, {llvm_ty} {hi}, {llvm_ty} {value}\n  {} = select i1 {below}, {llvm_ty} {lo}, {llvm_ty} {high_or_value}",
            format_llvm_val(result)
        );
        let _ = result_ty;
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_checked_shift(
        &mut self,
        out: &mut String,
        result: &MlirValue,
        lhs: &str,
        rhs: &str,
        operation: &str,
        value_ty: &str,
        count_ty: &str,
        width: u32,
        cur_label: &mut String,
    ) {
        let width_value = self.fresh("shift_width");
        let below_width = self.fresh("shift_below_width");
        let unsigned_count = count_ty.starts_with('u');
        let valid = if unsigned_count {
            let _ = writeln!(
                out,
                "  {width_value} = add i64 0, {width}\n  {below_width} = icmp ult i64 {rhs}, {width_value}"
            );
            below_width
        } else {
            let nonnegative = self.fresh("shift_nonnegative");
            let _ = writeln!(
                out,
                "  {width_value} = add i64 0, {width}\n  {below_width} = icmp ult i64 {rhs}, {width_value}\n  {nonnegative} = icmp sge i64 {rhs}, 0"
            );
            let both = self.fresh("shift_valid");
            let _ = writeln!(out, "  {both} = and i1 {nonnegative}, {below_width}");
            both
        };
        let id = self.tmp_seq;
        self.tmp_seq += 1;
        let ok = format!("shift_ok_{id}");
        let fail = format!("shift_fail_{id}");
        self.decls
            .insert("declare void @avocet_record_shift_context(i64, i64, i64, i64)".into());
        let count_code = numeric_type_code(count_ty);
        let value_code = numeric_type_code(value_ty);
        let trap = self.trap_call(AotTrapKind::InvalidShiftCount.with_id(0));
        let _ = writeln!(
            out,
            "  br i1 {valid}, label %{ok}, label %{fail}\n{fail}:\n  call void @avocet_record_shift_context(i64 {rhs}, i64 {value_code}, i64 {count_code}, i64 {width})\n  {trap}\n  unreachable\n{ok}:"
        );
        *cur_label = ok;
        let shift = self.fresh("shift_value");
        let opcode = match operation {
            "shl" => "shl",
            "shr" if value_ty.starts_with('u') => "lshr",
            "shr" => "ashr",
            _ => return,
        };
        let _ = writeln!(out, "  {shift} = {opcode} i64 {lhs}, {rhs}");
        if operation == "shl" && width < 64 {
            let masked = self.fresh("shift_masked");
            let mask = (1_i64 << width) - 1;
            let _ = writeln!(out, "  {masked} = and i64 {shift}, {mask}");
            if value_ty.starts_with('i') {
                let left = self.fresh("shift_sign_left");
                let _ = writeln!(out, "  {left} = shl i64 {masked}, {}", 64 - width);
                let _ = writeln!(
                    out,
                    "  {} = ashr i64 {left}, {}",
                    format_llvm_val(result),
                    64 - width
                );
            } else {
                let _ = writeln!(
                    out,
                    "  {} = select i1 true, i64 {masked}, i64 {masked}",
                    format_llvm_val(result)
                );
            }
        } else {
            let _ = writeln!(
                out,
                "  {} = select i1 true, i64 {shift}, i64 {shift}",
                format_llvm_val(result)
            );
        }
    }

    fn emit_checked_idiv(
        &mut self,
        out: &mut String,
        result: &MlirValue,
        lhs: &str,
        rhs: &str,
        is_rem: bool,
        cur_label: &mut String,
    ) {
        self.emit_checked_int(
            out,
            result,
            lhs,
            rhs,
            if is_rem { "rem" } else { "div" },
            true,
            cur_label,
        );
    }

    /// A numeric conversion call (`f64(n)`, `u64(x)`, `i64(u)`, `u8(x)`) matching Cranelift's
    /// native path and the 64-bit conversion contract.
    fn emit_numeric_cast(
        &mut self,
        out: &mut String,
        (result, result_ty): (&MlirValue, &MlirType),
        (value, from): (&str, &MlirType),
        target: &avocet_hir::Ty,
        from_u64: bool,
        cur_label: &mut String,
    ) {
        let res = format_llvm_val(result);
        let to = mlir_ty_to_llvm_ir(result_ty);
        let from_ir = mlir_ty_to_llvm_ir(from);
        let converted = self.fresh("cast");
        let line = match (from_ir.as_ref(), to.as_ref()) {
            ("i64", "double" | "float") => {
                let op = if from_u64 { "uitofp" } else { "sitofp" };
                format!("{converted} = {op} i64 {value} to {to}")
            }
            (src @ ("double" | "float"), "i64") => {
                // `[0, 2^64)` or `[-2^63, 2^63)` as LLVM hex floats. The ordered comparisons are
                // false for NaN.
                let (low, high, op) = if *target == avocet_hir::Ty::U64 {
                    ("0.0", "0x43F0000000000000", "fptoui")
                } else {
                    ("0xC3E0000000000000", "0x43E0000000000000", "fptosi")
                };
                let ge_low = self.fresh("cast_ge");
                let lt_high = self.fresh("cast_lt");
                let fits = self.fresh("cast_fits");
                let _ = writeln!(
                    out,
                    "  {ge_low} = fcmp oge {src} {value}, {low}\n  {lt_high} = fcmp olt {src} {value}, {high}\n  {fits} = and i1 {ge_low}, {lt_high}"
                );
                self.emit_trap_unless(out, &fits, INTEGER_OVERFLOW_TRAP, cur_label);
                let suffix = if src == "double" { "f64" } else { "f32" };
                let intrinsic = format!("@llvm.{op}.sat.i64.{suffix}");
                self.decls.insert(format!("declare i64 {intrinsic}({src})"));
                format!("{converted} = call i64 {intrinsic}({src} {value})")
            }
            ("double", "float") => format!("{converted} = fptrunc double {value} to float"),
            ("float", "double") => format!("{converted} = fpext float {value} to double"),
            (src, _) => format!("{converted} = select i1 true, {src} {value}, {src} {value}"),
        };
        let _ = writeln!(out, "  {line}");
        if from_ir == "i64" && to == "i64" {
            if (*target == avocet_hir::Ty::U64 && !from_u64)
                || (*target == avocet_hir::Ty::I64 && from_u64)
            {
                let fits = self.fresh("cast_fits");
                let _ = writeln!(out, "  {fits} = icmp sge i64 {converted}, 0");
                self.emit_trap_unless(out, &fits, INTEGER_OVERFLOW_TRAP, cur_label);
            } else if let Some((min, max)) = target.narrow_int_range() {
                if from_u64 {
                    let fits = self.fresh("cast_fits");
                    let _ = writeln!(out, "  {fits} = icmp ule i64 {converted}, {max}");
                    self.emit_trap_unless(out, &fits, INTEGER_OVERFLOW_TRAP, cur_label);
                } else {
                    let offset = self.fresh("cast_offset");
                    let fits = self.fresh("cast_fits");
                    let _ = writeln!(
                        out,
                        "  {offset} = add i64 {converted}, {}\n  {fits} = icmp ule i64 {offset}, {}",
                        min.wrapping_neg(),
                        max - min
                    );
                    self.emit_trap_unless(out, &fits, INTEGER_OVERFLOW_TRAP, cur_label);
                }
            }
        } else if let Some((min, max)) = target.narrow_int_range() {
            let offset = self.fresh("cast_offset");
            let fits = self.fresh("cast_fits");
            let _ = writeln!(
                out,
                "  {offset} = add i64 {converted}, {}\n  {fits} = icmp ule i64 {offset}, {}",
                min.wrapping_neg(),
                max - min
            );
            self.emit_trap_unless(out, &fits, INTEGER_OVERFLOW_TRAP, cur_label);
        }
        let _ = writeln!(
            out,
            "  {res} = select i1 true, {to} {converted}, {to} {converted}"
        );
    }

    fn emit_runtime_check(
        &mut self,
        out: &mut String,
        cond: &MlirValue,
        trap: i64,
        cur_label: &mut String,
        remap: &HashMap<String, String>,
    ) {
        let trap = self.trap_call(trap);
        let c = self.resolve_val(cond, remap);
        let id = self.tmp_seq;
        self.tmp_seq += 1;
        let ok = format!("assert_ok_{id}");
        let fail = format!("assert_fail_{id}");
        let _ = writeln!(
            out,
            "  br i1 {c}, label %{ok}, label %{fail}{LIKELY_BRANCH_PROF}\n{fail}:\n  {trap}\n  unreachable\n{ok}:"
        );
        *cur_label = ok;
    }

    fn emit_static_str_ptr(&mut self, out: &mut String, value: &str) -> String {
        let dest = self.fresh("str_ptr");
        self.emit_string_into(out, &dest, value);
        dest
    }

    fn emit_string(&mut self, out: &mut String, result: &MlirValue, value: &str) {
        self.emit_string_into(out, &format_llvm_val(result), value);
    }

    fn emit_string_into(&mut self, out: &mut String, dest: &str, value: &str) {
        let symbol = format!("@.avocet.str.{}", self.globals.len());
        let mut escaped = String::new();
        for byte in value.bytes().chain([0]) {
            let _ = write!(escaped, "\\{byte:02X}");
        }
        let header = avocet_rt::ObjHeader::new_static_const().load_raw();
        let len = value.len();
        let array = format!("[{} x i8]", len + 1);
        let _ = writeln!(out, "  {dest} = getelementptr i8, ptr {symbol}, i64 8");
        self.globals.push(format!(
            "{symbol} = private constant {{ i64, i64, {array} }} {{ i64 {header}, i64 {len}, {array} c\"{escaped}\" }}, align 8"
        ));
    }

    fn emit_py_call(
        &mut self,
        out: &mut String,
        result: &Option<(MlirValue, MlirType)>,
        operands: &[(MlirValue, MlirType)],
        attrs: &[(String, MlirAttr)],
        remap: &HashMap<String, String>,
    ) {
        let (Some(module), Some(path)) = (string_attr(attrs, "module"), string_attr(attrs, "path"))
        else {
            return;
        };
        let is_attr = bool_attr(attrs, "attr");
        let ret_kind = find_int_attr(attrs, "ret_kind").unwrap_or(avocet_rt::PY_KIND_OBJECT);
        let arg_kinds: Vec<i64> = attrs
            .iter()
            .find_map(|(k, v)| match v {
                MlirAttr::StrArray(items) if k == "arg_kinds" => Some(items),
                _ => None,
            })
            .map(|items| {
                items
                    .iter()
                    .filter_map(|s| s.parse::<i64>().ok())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let (args_ptr, nargs) = if !is_attr && !operands.is_empty() {
            self.decls
                .insert("declare ptr @avocet_py_arg(i64, i64)".into());
            let slot = self.fresh("py_args");
            let _ = writeln!(
                self.entry_allocas,
                "  {slot} = alloca [{} x ptr], align 8",
                operands.len()
            );
            for (index, ((val, mty), kind)) in operands.iter().zip(arg_kinds).enumerate() {
                let raw = self.resolve_val(val, remap);
                let word = self.value_to_word(out, &raw, mty);
                let arg = self.fresh("py_arg");
                let elem = self.fresh("py_arg_slot");
                let _ = writeln!(
                    out,
                    "  {arg} = call ptr @avocet_py_arg(i64 {word}, i64 {kind})\n  {elem} = getelementptr inbounds ptr, ptr {slot}, i64 {index}\n  store ptr {arg}, ptr {elem}, align 8"
                );
            }
            (slot, operands.len() as i64)
        } else {
            ("null".to_string(), if is_attr { -1 } else { 0 })
        };
        let mod_ptr = self.emit_static_str_ptr(out, module);
        let path_ptr = self.emit_static_str_ptr(out, path);
        self.decls
            .insert("declare ptr @avocet_py_call(ptr, ptr, ptr, i64, i64)".into());
        if let Some((res, _)) = result {
            let _ = writeln!(
                out,
                "  {} = call ptr @avocet_py_call(ptr {mod_ptr}, ptr {path_ptr}, ptr {args_ptr}, i64 {nargs}, i64 {ret_kind})",
                format_llvm_val(res)
            );
        } else {
            let _ = writeln!(
                out,
                "  call ptr @avocet_py_call(ptr {mod_ptr}, ptr {path_ptr}, ptr {args_ptr}, i64 {nargs}, i64 {ret_kind})"
            );
        }
    }

    fn emit_py_runtime(
        &mut self,
        out: &mut String,
        result: &Option<(MlirValue, MlirType)>,
        operands: &[(MlirValue, MlirType)],
        attrs: &[(String, MlirAttr)],
        remap: &HashMap<String, String>,
    ) {
        let Some(symbol) = string_attr(attrs, "symbol") else {
            return;
        };
        let assign = result
            .as_ref()
            .map(|(res, _)| format!("{} = ", format_llvm_val(res)))
            .unwrap_or_default();
        match symbol {
            "avocet_py_available" | "avocet_py_free_threaded" => {
                self.decls.insert(format!("declare zeroext i1 @{symbol}()"));
                let _ = writeln!(out, "  {assign}call zeroext i1 @{symbol}()");
            }
            "avocet_py_version" => {
                self.decls.insert(format!("declare ptr @{symbol}()"));
                let _ = writeln!(out, "  {assign}call ptr @{symbol}()");
            }
            "avocet_py_err_type"
            | "avocet_py_err_message"
            | "avocet_py_len"
            | "avocet_py_from_dlpack" => {
                if let [(arg, _)] = operands {
                    let arg = self.resolve_val(arg, remap);
                    self.decls.insert(format!("declare ptr @{symbol}(ptr)"));
                    let _ = writeln!(out, "  {assign}call ptr @{symbol}(ptr {arg})");
                }
            }
            "avocet_py_getattr" => {
                if let [(obj, _), (name, _)] = operands {
                    let obj = self.resolve_val(obj, remap);
                    let name = self.resolve_val(name, remap);
                    self.decls
                        .insert("declare ptr @avocet_py_getattr(ptr, ptr)".into());
                    let _ = writeln!(
                        out,
                        "  {assign}call ptr @avocet_py_getattr(ptr {obj}, ptr {name})"
                    );
                }
            }
            "avocet_py_convert"
            | "avocet_py_as_buffer"
            | "avocet_py_as_writable_buffer"
            | "avocet_py_to_dlpack"
            | "avocet_py_dlpack_to_list" => {
                if let ([(arg, _)], Some(kind)) = (operands, find_int_attr(attrs, "kind")) {
                    let arg = self.resolve_val(arg, remap);
                    self.decls
                        .insert(format!("declare ptr @{symbol}(ptr, i64)"));
                    let _ = writeln!(out, "  {assign}call ptr @{symbol}(ptr {arg}, i64 {kind})");
                }
            }
            _ => {}
        }
    }

    fn emit_list_init(
        &mut self,
        out: &mut String,
        result: &MlirValue,
        operands: &[(MlirValue, MlirType)],
        attrs: &[(String, MlirAttr)],
        remap: &HashMap<String, String>,
    ) {
        let requested_size = find_int_attr(attrs, "elem_size");
        let requested_stride = generic_int_attr(attrs, "stride").max(0) as usize;
        // An element of size 0 (`()`) writes no bytes: the list only counts it.
        let elem_size = match requested_size {
            Some(size) => size.max(0) as usize,
            None => operands.first().map_or(8, |(_, ty)| llvm_size_for_ty(ty)),
        };
        let stride = if requested_stride == 0 {
            elem_size.max(8)
        } else {
            requested_stride
        };
        let initial_cap = generic_int_attr(attrs, "initial_capacity").max(0) as usize;
        let cap = operands.len().max(initial_cap);
        if elem_size == 8 && stride == 8 && operands.iter().all(|(_, ty)| *ty == MlirType::I64) {
            self.decls
                .insert("declare ptr @avocet_list_new(i64)".into());
            self.decls
                .insert("declare void @avocet_list_push(ptr, i64)".into());
            let list = format_llvm_val(result);
            let _ = writeln!(out, "  {list} = call ptr @avocet_list_new(i64 {cap})");
            for (operand, _) in operands {
                let value = self.resolve_val(operand, remap);
                let _ = writeln!(
                    out,
                    "  call void @avocet_list_push(ptr {list}, i64 {value})"
                );
            }
            return;
        }
        self.decls
            .insert("declare ptr @avocet_list_new_layout(i64, i64)".into());
        self.decls
            .insert("declare void @avocet_list_push_bytes(ptr, ptr, i64)".into());
        let list = format_llvm_val(result);
        let _ = writeln!(
            out,
            "  {list} = call ptr @avocet_list_new_layout(i64 {cap}, i64 {stride})"
        );
        for (operand, ty) in operands {
            let value = self.resolve_val(operand, remap);
            let ir_ty = mlir_ty_to_llvm_ir(ty);
            let align = llvm_align_for_ty(ty);
            let slot = self.fresh("list_value");
            let _ = writeln!(
                self.entry_allocas,
                "  {slot} = alloca {ir_ty}, align {align}"
            );
            let _ = writeln!(out, "  store {ir_ty} {value}, ptr {slot}, align {align}");
            let _ = writeln!(
                out,
                "  call void @avocet_list_push_bytes(ptr {list}, ptr {slot}, i64 {elem_size})"
            );
        }
    }

    // Bounds have already been checked or proved by the preceding passes. The load borrows
    // boxed values like the runtime getter; MIR controls ownership of the result.
    fn emit_list_load_inline(
        &mut self,
        out: &mut String,
        result: &MlirValue,
        list: &str,
        index: &str,
        ty: &MlirType,
        stride: usize,
    ) {
        let data_offset = avocet_rt::AVOCET_LIST_DATA_OFFSET;
        let data_field = self.fresh("list_data_ptr");
        let data = self.fresh("list_data");
        let offset = self.fresh("list_offset");
        let element = self.fresh("list_elem");
        let result = format_llvm_val(result);
        let llvm_ty = mlir_ty_to_llvm_ir(ty);
        let align = llvm_align_for_ty(ty);
        let _ = writeln!(
            out,
            "  {data_field} = getelementptr i8, ptr {list}, i64 {data_offset}\n  {data} = load ptr, ptr {data_field}, align 8{LIST_HEADER_TBAA}\n  {offset} = mul i64 {index}, {stride}\n  {element} = getelementptr i8, ptr {data}, i64 {offset}\n  {result} = load {llvm_ty}, ptr {element}, align {align}{LIST_ELEM_TBAA}"
        );
    }

    fn emit_list_push_inline(
        &mut self,
        out: &mut String,
        list: &str,
        value: &str,
        cur_label: &mut String,
    ) {
        self.decls
            .insert("declare void @avocet_list_push(ptr, i64)".into());
        let id = self.tmp_seq;
        self.tmp_seq += 1;
        let fast = format!("list_push_fast_{id}");
        let grow = format!("list_push_grow_{id}");
        let done = format!("list_push_done_{id}");
        let check = format!("list_push_check_{id}");
        let nonnull = self.fresh("push_nonnull");
        let len_ptr = self.fresh("push_len_ptr");
        let len = self.fresh("push_len");
        let cap_ptr = self.fresh("push_cap_ptr");
        let cap = self.fresh("push_cap");
        let has_room = self.fresh("push_has_room");
        let len_offset = avocet_rt::AVOCET_LIST_LEN_OFFSET;
        let cap_offset = avocet_rt::AVOCET_LIST_CAP_OFFSET;
        let data_offset = avocet_rt::AVOCET_LIST_DATA_OFFSET;
        let stride = std::mem::size_of::<i64>();
        let _ = writeln!(
            out,
            "  {nonnull} = icmp ne ptr {list}, null\n  br i1 {nonnull}, label %{check}, label %{done}{LIKELY_BRANCH_PROF}\n{check}:\n  {len_ptr} = getelementptr i8, ptr {list}, i64 {len_offset}\n  {len} = load i64, ptr {len_ptr}, align 8{LIST_HEADER_TBAA}\n  {cap_ptr} = getelementptr i8, ptr {list}, i64 {cap_offset}\n  {cap} = load i64, ptr {cap_ptr}, align 8{LIST_HEADER_TBAA}\n  {has_room} = icmp ult i64 {len}, {cap}\n  br i1 {has_room}, label %{fast}, label %{grow}{LIKELY_BRANCH_PROF}\n{fast}:"
        );
        let data_ptr = self.fresh("push_data_ptr");
        let data = self.fresh("push_data");
        let offset = self.fresh("push_offset");
        let elem = self.fresh("push_elem");
        let next_len = self.fresh("push_next_len");
        let _ = writeln!(
            out,
            "  {data_ptr} = getelementptr i8, ptr {list}, i64 {data_offset}\n  {data} = load ptr, ptr {data_ptr}, align 8{LIST_HEADER_TBAA}\n  {offset} = mul i64 {len}, {stride}\n  {elem} = getelementptr i8, ptr {data}, i64 {offset}\n  store i64 {value}, ptr {elem}, align 8{LIST_ELEM_TBAA}\n  {next_len} = add i64 {len}, 1\n  store i64 {next_len}, ptr {len_ptr}, align 8{LIST_HEADER_TBAA}\n  br label %{done}\n{grow}:\n  call void @avocet_list_push(ptr {list}, i64 {value})\n  br label %{done}\n{done}:"
        );
        *cur_label = done;
    }

    /// The reuse token of `value`: itself when its header word is 0 (unique, thread-local,
    /// unpinned), otherwise `avocet_drop_reuse_sized`. With the record's allocation `layout`,
    /// a pinned record the caller owns alone yields a fresh token holding its fields
    /// (RFC-0004 rule 2).
    fn emit_drop_reuse_inline(
        &mut self,
        out: &mut String,
        result: &MlirValue,
        value: &str,
        (size, align): (usize, usize),
        cur_label: &mut String,
    ) {
        let slow_call = if size > 0 && align > 0 {
            self.decls
                .insert("declare ptr @avocet_drop_reuse_sized(ptr, i64, i64) cold".into());
            format!("@avocet_drop_reuse_sized(ptr {value}, i64 {size}, i64 {align})")
        } else {
            self.decls
                .insert("declare ptr @avocet_drop_reuse(ptr) cold".into());
            format!("@avocet_drop_reuse(ptr {value})")
        };
        let id = self.tmp_seq;
        self.tmp_seq += 1;
        let fast = format!("drop_reuse_fast_{id}");
        let slow = format!("drop_reuse_slow_{id}");
        let done = format!("drop_reuse_done_{id}");
        let header = self.fresh("reuse_header");
        let word = self.fresh("reuse_word");
        let valid = self.fresh("reuse_valid");
        let slow_value = self.fresh("reuse_slow_value");
        let _ = writeln!(
            out,
            "  {header} = getelementptr i8, ptr {value}, i64 -{}\n  {word} = load atomic i64, ptr {header} monotonic, align 8\n  {valid} = icmp eq i64 {word}, 0\n  br i1 {valid}, label %{fast}, label %{slow}{LIKELY_BRANCH_PROF}\n{fast}:\n  br label %{done}\n{slow}:\n  {slow_value} = call ptr {slow_call}\n  br label %{done}\n{done}:\n  {} = phi ptr [ {value}, %{fast} ], [ {slow_value}, %{slow} ]",
            std::mem::size_of::<avocet_rt::ObjHeader>(),
            format_llvm_val(result)
        );
        *cur_label = done;
    }

    fn emit_print(
        &mut self,
        out: &mut String,
        operand: &MlirValue,
        ty: &MlirType,
        newline: bool,
        remap: &HashMap<String, String>,
    ) {
        let mut value = self.resolve_val(operand, remap);
        let (kind, abi) = match ty {
            MlirType::AvocetStr => ("str", "ptr"),
            MlirType::I64 => ("i64", "i64"),
            MlirType::I1 => {
                let wide = self.fresh("bool");
                let _ = writeln!(out, "  {wide} = zext i1 {value} to i64");
                value = wide;
                ("bool", "i64")
            }
            MlirType::F64 => ("f64", "double"),
            MlirType::F32 => {
                let wide = self.fresh("double");
                let _ = writeln!(out, "  {wide} = fpext float {value} to double");
                value = wide;
                ("f64", "double")
            }
            _ => return,
        };
        self.decls
            .insert(format!("declare void @avocet_aot_print_{kind}({abi}, i64)"));
        let newline = i64::from(newline);
        let _ = writeln!(
            out,
            "  call void @avocet_aot_print_{kind}({abi} {value}, i64 {newline})"
        );
    }

    fn emit_terminator(
        &mut self,
        out: &mut String,
        term: &MlirTerminator,
        remap: &HashMap<String, String>,
    ) {
        match term {
            MlirTerminator::Br { target } => {
                let _ = writeln!(out, "  br label %{target}");
            }
            MlirTerminator::CondBr {
                cond,
                then_target,
                else_target,
            } => {
                let c = self.resolve_val(cond, remap);
                let prof = if self.likely_conds.contains(&cond.0) {
                    LIKELY_BRANCH_PROF
                } else {
                    ""
                };
                let _ = writeln!(
                    out,
                    "  br i1 {c}, label %{then_target}, label %{else_target}{prof}"
                );
            }
            MlirTerminator::Return {
                value: Some((v, ty)),
            } => {
                if self.in_async_poll {
                    if self.async_exit_none {
                        self.async_exit_none = false;
                        self.decls
                            .insert("declare i64 @avocet_task_current_cancelled()".into());
                        let cancelled = self.fresh("async_cancelled");
                        let neg = self.fresh("async_cancel_ret");
                        let _ = writeln!(
                            out,
                            "  {cancelled} = call i64 @avocet_task_current_cancelled()\n  {neg} = sub i64 0, {cancelled}\n  ret i64 {neg}"
                        );
                    } else {
                        let rv = self.resolve_val(v, remap);
                        let lty = mlir_ty_to_llvm_ir(ty);
                        let align = llvm_align_for_ty(ty);
                        let _ = writeln!(
                            out,
                            "  store {lty} {rv}, ptr %frame, align {align}\n  ret i64 0"
                        );
                    }
                    return;
                }
                let rv = self.resolve_val(v, remap);
                if *ty == MlirType::I128 {
                    let pair = self.fresh("abi_return");
                    emit_abi_pack_i128(out, &pair, &rv);
                    let _ = writeln!(out, "  ret {{ i64, i64 }} {pair}");
                } else {
                    let lty = mlir_ty_to_llvm_ir(ty);
                    let _ = writeln!(out, "  ret {lty} {rv}");
                }
            }
            MlirTerminator::Return { value: None } => {
                if self.in_async_poll {
                    self.async_exit_none = false;
                    self.decls
                        .insert("declare i64 @avocet_task_current_cancelled()".into());
                    let cancelled = self.fresh("async_cancelled");
                    let neg = self.fresh("async_cancel_ret");
                    let _ = writeln!(
                        out,
                        "  {cancelled} = call i64 @avocet_task_current_cancelled()\n  {neg} = sub i64 0, {cancelled}\n  ret i64 {neg}"
                    );
                    return;
                }
                out.push_str("  ret void\n");
            }
        }
    }
}

/// Built-in structural verifier for emitted LLVM IR (`.ll`).
pub fn verify_llvm_ir(llvm_ir: &str) -> Result<(), String> {
    if !llvm_ir.contains("target triple = ") {
        return Err("LLVM IR verify error: missing target triple".to_string());
    }
    let mut in_fn = false;
    let mut fn_name = String::new();
    let mut last_nonempty_in_block = String::new();

    for (line_no, raw_line) in llvm_ir.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if line.starts_with("define ") {
            if in_fn {
                return Err(format!(
                    "LLVM IR verify error (line {}): nested 'define' inside '{fn_name}'",
                    line_no + 1
                ));
            }
            if !line.ends_with('{') {
                return Err(format!(
                    "LLVM IR verify error (line {}): 'define' must open '{{'",
                    line_no + 1
                ));
            }
            in_fn = true;
            fn_name = line.to_string();
            last_nonempty_in_block.clear();
        } else if line == "}" {
            if !in_fn {
                return Err(format!(
                    "LLVM IR verify error (line {}): stray '}}'",
                    line_no + 1
                ));
            }
            if !is_llvm_terminator(&last_nonempty_in_block) {
                return Err(format!(
                    "LLVM IR verify error in '{fn_name}': final block does not end with a terminator (last line: '{last_nonempty_in_block}')"
                ));
            }
            in_fn = false;
            last_nonempty_in_block.clear();
        } else if in_fn && line.ends_with(':') && !line.contains(' ') {
            if !last_nonempty_in_block.is_empty() && !is_llvm_terminator(&last_nonempty_in_block) {
                return Err(format!(
                    "LLVM IR verify error in '{fn_name}' (line {}): block before '{line}' missing terminator (last line: '{last_nonempty_in_block}')",
                    line_no + 1
                ));
            }
            last_nonempty_in_block.clear();
        } else if in_fn {
            last_nonempty_in_block = line.to_string();
        }
    }

    if in_fn {
        return Err(format!(
            "LLVM IR verify error: unclosed function '{fn_name}'"
        ));
    }
    Ok(())
}

fn is_llvm_terminator(line: &str) -> bool {
    line.starts_with("ret ")
        || line == "ret void"
        || line.starts_with("br ")
        || line.starts_with("switch ")
        || line == "unreachable"
}

/// Searches for a host LLVM `-O3` compiler (`clang`, `clang-19`, `clang-18`, or `llc`).
pub fn find_llvm_o3_compiler() -> Option<String> {
    let available = |bin: &str| {
        Command::new(bin)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    };
    if let Ok(explicit) = std::env::var("AVOCET_LLVM_CLANG")
        && !explicit.trim().is_empty()
    {
        return available(&explicit).then_some(explicit);
    }
    let candidates = [
        "clang", "clang-20", "clang-19", "clang-18", "clang-17", "llc",
    ];
    for bin in candidates {
        if available(bin) {
            return Some(bin.to_string());
        }
    }
    // The official Windows LLVM installer (also used by `winget install LLVM.LLVM`)
    // does not add itself to PATH by default.
    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramW6432"] {
            if let Some(root) = std::env::var_os(var) {
                let clang = Path::new(&root).join("LLVM").join("bin").join("clang.exe");
                let clang = clang.to_string_lossy().into_owned();
                if available(&clang) {
                    return Some(clang);
                }
            }
        }
    }
    None
}

/// Compiles verified LLVM IR (`.ll`) into a native `-O3` relocatable object file (`.o`/`.obj`)
/// using system `clang -O3` or `llc -O3` when available on the host.
pub fn compile_llvm_ir_to_object(llvm_ir: &str) -> Result<LlvmToolStatus, String> {
    verify_llvm_ir(llvm_ir)?;
    let Some(tool) = find_llvm_o3_compiler() else {
        return Ok(LlvmToolStatus::NotInstalled);
    };
    let object_bytes = compile_llvm_ir_with(&tool, llvm_ir)?;
    Ok(LlvmToolStatus::Compiled {
        tool,
        opt_level: "-O3".to_string(),
        object_bytes,
    })
}

/// Compiles host LLVM IR with an already selected LLVM command.
pub fn compile_llvm_ir_with(tool: &str, llvm_ir: &str) -> Result<Vec<u8>, String> {
    let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_dir = std::env::temp_dir();
    let ll_path = tmp_dir.join(format!("avocet_release_{pid}_{seq}.ll"));
    let obj_ext = if cfg!(windows) { "obj" } else { "o" };
    let obj_path = tmp_dir.join(format!("avocet_release_{pid}_{seq}.{obj_ext}"));

    fs::write(&ll_path, llvm_ir).map_err(|e| {
        format!(
            "failed to write temporary LLVM IR '{}': {e}",
            ll_path.display()
        )
    })?;

    let status = if Path::new(tool)
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.starts_with("llc"))
    {
        Command::new(tool)
            .args(["-O3", "-filetype=obj", "-relocation-model=pic"])
            .arg(&ll_path)
            .arg("-o")
            .arg(&obj_path)
            .output()
    } else {
        let mut command = Command::new(tool);
        command.args(["-O3", "-c", "-x", "ir", "-Wno-override-module"]);
        let target_triple = llvm_ir
            .lines()
            .find_map(|line| line.strip_prefix("target triple = \"")?.strip_suffix('"'));
        if let Some(triple) = target_triple {
            command.arg("-target").arg(triple);
        }
        let is_x86_64 = target_triple
            .map(|triple| triple.starts_with("x86_64"))
            .unwrap_or(cfg!(target_arch = "x86_64"));
        if is_x86_64 {
            // Avoid Intel Skylake/Coffee Lake JCC erratum stalls when link-time section
            // placement aligns a hot loop's branch onto a 32-byte boundary.
            command.arg("-mbranches-within-32B-boundaries");
        }
        command.arg(&ll_path).arg("-o").arg(&obj_path).output()
    };

    let _ = fs::remove_file(&ll_path);
    let output = status.map_err(|e| format!("failed to execute {tool}: {e}"))?;
    if !output.status.success() {
        let _ = fs::remove_file(&obj_path);
        return Err(format!(
            "{tool} -O3 compilation failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    let bytes = fs::read(&obj_path)
        .map_err(|e| format!("failed to read LLVM object '{}': {e}", obj_path.display()));
    let _ = fs::remove_file(&obj_path);
    bytes
}

/// [`compile_llvm_ir_with`] for several modules at once: one compiler process per module, at
/// most one per available CPU. The objects keep the order of `irs`; the first failure in that
/// order is returned.
pub fn compile_llvm_irs_with(tool: &str, irs: &[&str]) -> Result<Vec<Vec<u8>>, String> {
    let workers = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(irs.len());
    if workers <= 1 {
        return irs
            .iter()
            .map(|ir| compile_llvm_ir_with(tool, ir))
            .collect();
    }
    let next = AtomicUsize::new(0);
    let mut results: Vec<Option<Result<Vec<u8>, String>>> = irs.iter().map(|_| None).collect();
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(ir) = irs.get(index) else {
                            break done;
                        };
                        done.push((index, compile_llvm_ir_with(tool, ir)));
                    }
                })
            })
            .collect();
        for handle in handles {
            for (index, result) in handle.join().expect("LLVM compile worker panicked") {
                results[index] = Some(result);
            }
        }
    });
    results
        .into_iter()
        .map(|result| result.expect("every LLVM module is compiled"))
        .collect()
}

fn format_llvm_sym(name: &str) -> String {
    let bare = !name.is_empty()
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$'));
    if bare {
        format!("@{name}")
    } else {
        let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
        format!("@\"{escaped}\"")
    }
}

fn format_llvm_val(v: &MlirValue) -> String {
    let s = &v.0;
    let bare = !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'));
    if bare {
        // Prefix pure numeric MLIR SSA IDs (`%0`, `%1`) with `v` so LLVM IR never rejects
        // out-of-order unnamed integer registers across control-flow blocks!
        if s.bytes().all(|b| b.is_ascii_digit()) {
            format!("%v{s}")
        } else {
            format!("%{s}")
        }
    } else {
        format!("%\"{}\"", s.replace('"', "\\\""))
    }
}

fn format_llvm_float(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|&c| c != '_').collect();
    if cleaned.contains('.') || cleaned.contains('e') || cleaned.contains('E') {
        cleaned
    } else {
        format!("{cleaned}.0")
    }
}

fn llvm_zero_literal(lty: &str) -> &'static str {
    match lty {
        "ptr" => "null",
        "float" | "double" => "0.0",
        "i1" => "false",
        _ => "0",
    }
}

/// One value kind of a release layout (`lower::release_layout`).
#[derive(Clone, Debug)]
enum Release {
    Word,
    Managed(&'static str),
    Str,
    List,
    StrList,
    Closure,
    ClosureList,
    /// A list of lists of words (`false`) or of strings (`true`) (Week 97).
    Lists(bool),
    /// A map (Week 97).
    Map,
    /// A `std.arena.Pool`, which releases the values it owns (Week 97).
    Pool,
    Boxes(Box<Release>),
    /// A list whose elements are released via `avocet_list_drop_with_drop_at` (ADR-0025 Q1).
    DropAtList(Box<Release>),
    Def(usize, Box<BoxDef>),
    Ref(usize),
}

/// A box definition of a release layout; payloads follow an 8-byte tag except in records. An enum
/// has the size and the managed `(child, offset)` payloads of each variant.
#[derive(Clone, Debug)]
enum BoxDef {
    Record(i64, Vec<(Release, i64)>),
    Opt(i64, Release),
    Res(i64, Release, Release),
    Enum(Vec<(i64, Vec<(Release, i64)>)>),
}

impl Release {
    fn box_id(&self) -> Option<usize> {
        match self {
            Release::Def(id, _) | Release::Ref(id) => Some(*id),
            _ => None,
        }
    }
}

fn collect_release_defs(rel: &Release, defs: &mut HashMap<usize, BoxDef>) {
    match rel {
        Release::Boxes(elem) | Release::DropAtList(elem) => collect_release_defs(elem, defs),
        Release::Def(id, def) => {
            defs.insert(*id, def.as_ref().clone());
            let children: Vec<&Release> = match def.as_ref() {
                BoxDef::Record(_, fields) => fields.iter().map(|(r, _)| r).collect(),
                BoxDef::Opt(_, r) => vec![r],
                BoxDef::Res(_, ok, err) => vec![ok, err],
                BoxDef::Enum(variants) => variants
                    .iter()
                    .flat_map(|(_, f)| f)
                    .map(|(r, _)| r)
                    .collect(),
            };
            for child in children {
                collect_release_defs(child, defs);
            }
        }
        _ => {}
    }
}

/// Parses a release layout; `None` when it is malformed.
fn parse_release(layout: &str) -> Option<Release> {
    struct Parser<'s> {
        s: &'s [u8],
        i: usize,
    }
    impl Parser<'_> {
        fn eat(&mut self, c: u8) -> Option<()> {
            (self.s.get(self.i) == Some(&c)).then(|| self.i += 1)
        }
        fn peek(&self) -> Option<u8> {
            self.s.get(self.i).copied()
        }
        fn num(&mut self) -> Option<i64> {
            let start = self.i;
            while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                self.i += 1;
            }
            std::str::from_utf8(&self.s[start..self.i])
                .ok()?
                .parse()
                .ok()
        }
        fn id(&mut self) -> Option<usize> {
            self.eat(b'#')?;
            usize::try_from(self.num()?).ok()
        }
        /// `SIZE;K@OFFSET,...` of a record or an enum variant.
        fn fields(&mut self) -> Option<(i64, Vec<(Release, i64)>)> {
            let size = self.num()?;
            self.eat(b';')?;
            let mut fields = Vec::new();
            while !matches!(self.peek()?, b')' | b'|') {
                let rel = self.rel()?;
                self.eat(b'@')?;
                fields.push((rel, self.num()?));
                if self.peek() == Some(b',') {
                    self.i += 1;
                }
            }
            Some((size, fields))
        }
        fn rel(&mut self) -> Option<Release> {
            let c = self.peek()?;
            self.i += 1;
            Some(match c {
                b'w' => Release::Word,
                b's' => Release::Str,
                b'l' => Release::List,
                b'L' => Release::StrList,
                b'c' => Release::Closure,
                b'C' => Release::ClosureList,
                b'N' => Release::Lists(false),
                b'M' => Release::Lists(true),
                b'H' => Release::Map,
                b'P' => Release::Pool,
                b'o' => Release::Managed("avocet_py_object_drop"),
                b'e' => Release::Managed("avocet_py_error_drop"),
                b't' => Release::Managed("avocet_tensor_drop"),
                b'd' => Release::Managed("avocet_db_drop"),
                b'n' => Release::Managed("avocet_net_drop"),
                b'^' => Release::Ref(usize::try_from(self.num()?).ok()?),
                b'B' => {
                    self.eat(b'(')?;
                    let elem = self.rel()?;
                    self.eat(b')')?;
                    Release::Boxes(Box::new(elem))
                }
                b'D' => {
                    self.eat(b'(')?;
                    let elem = self.rel()?;
                    self.eat(b')')?;
                    Release::DropAtList(Box::new(elem))
                }
                b'R' => {
                    let id = self.id()?;
                    self.eat(b'(')?;
                    let (size, fields) = self.fields()?;
                    self.eat(b')')?;
                    Release::Def(id, Box::new(BoxDef::Record(size, fields)))
                }
                b'O' => {
                    let id = self.id()?;
                    self.eat(b'(')?;
                    let size = if self.peek().is_some_and(|c| c.is_ascii_digit()) {
                        let size = self.num()?;
                        self.eat(b';')?;
                        size
                    } else {
                        16
                    };
                    let inner = self.rel()?;
                    self.eat(b')')?;
                    Release::Def(id, Box::new(BoxDef::Opt(size, inner)))
                }
                b'X' => {
                    let id = self.id()?;
                    self.eat(b'(')?;
                    let size = if self.peek().is_some_and(|c| c.is_ascii_digit()) {
                        let size = self.num()?;
                        self.eat(b';')?;
                        size
                    } else {
                        16
                    };
                    let ok = self.rel()?;
                    self.eat(b';')?;
                    let err = self.rel()?;
                    self.eat(b')')?;
                    Release::Def(id, Box::new(BoxDef::Res(size, ok, err)))
                }
                b'E' => {
                    let id = self.id()?;
                    self.eat(b'(')?;
                    let mut variants = vec![self.fields()?];
                    while self.peek() == Some(b'|') {
                        self.i += 1;
                        variants.push(self.fields()?);
                    }
                    self.eat(b')')?;
                    Release::Def(id, Box::new(BoxDef::Enum(variants)))
                }
                _ => return None,
            })
        }
    }
    let mut parser = Parser {
        s: layout.as_bytes(),
        i: 0,
    };
    let rel = parser.rel()?;
    (parser.i == layout.len()).then_some(rel)
}

#[cfg(test)]
mod c_abi_tests {
    use super::{c_pieces_ret_type, c_struct_param_types};
    use avocet_ffi::avocet_abi::{RetClass, Target};
    use avocet_ffi::{CField, CFnSig, CParam, CStruct, CType};

    fn st(name: &str, fields: &[CType], size: u64, align: u64) -> CStruct {
        let mut offset: u64 = 0;
        CStruct {
            name: name.into(),
            fields: fields
                .iter()
                .enumerate()
                .map(|(i, ty)| {
                    let width = match ty {
                        CType::Double | CType::Int { bits: 64, .. } => 8,
                        _ => 4,
                    };
                    offset = offset.div_ceil(width) * width;
                    let field = CField {
                        name: format!("f{i}"),
                        ty: ty.clone(),
                        offset,
                    };
                    offset += width;
                    field
                })
                .collect(),
            size,
            align,
        }
    }

    /// The LLVM declaration of a C call lowers the shared `avocet-abi` plan, the same plan
    /// Cranelift lowers (`jit_c_abi::tests::lowers_the_shared_classification`).
    #[test]
    fn struct_parameters_lower_the_shared_classification() {
        let i32_ty = CType::Int {
            bits: 32,
            signed: true,
        };
        let structs = vec![
            st("I2", &[i32_ty.clone(), i32_ty.clone()], 8, 4),
            st("Mix", &[CType::Double, i32_ty], 16, 8),
            st("F3", &[CType::Float, CType::Float, CType::Float], 12, 4),
            st(
                "Big",
                &[CType::Double, CType::Double, CType::Double, CType::Double],
                32,
                8,
            ),
        ];
        let named = |n: &str| CParam {
            name: None,
            ty: CType::Named(n.into()),
        };
        let sig = CFnSig {
            name: "f".into(),
            params: ["I2", "Mix", "F3", "Big"].map(named).to_vec(),
            ret: CType::Named("F3".into()),
            variadic: false,
        };
        let lowered = |target| {
            let call = avocet_ffi::plan_c_call(Some(target), "c:t.h", &sig, &structs).unwrap();
            let params: Vec<String> = call
                .plan
                .params
                .iter()
                .zip(&call.params)
                .map(|(class, record)| c_struct_param_types(class, record.as_ref().unwrap()))
                .collect();
            let ret = match &call.plan.ret {
                RetClass::Expand(pieces) => c_pieces_ret_type(pieces),
                RetClass::Indirect => "sret".into(),
                other => panic!("{other:?}"),
            };
            (params, ret)
        };
        assert_eq!(
            lowered(Target::Win64),
            (
                ["i64", "ptr", "ptr", "ptr"].map(String::from).to_vec(),
                "sret".to_string()
            )
        );
        assert_eq!(
            lowered(Target::SysV64),
            (
                [
                    "i64",
                    "double, i64",
                    "double, double",
                    "ptr byval([32 x i8]) align 8"
                ]
                .map(String::from)
                .to_vec(),
                "{ double, double }".to_string()
            )
        );
        assert_eq!(
            lowered(Target::Aapcs64),
            (
                [
                    "i64",
                    "i64, i64",
                    "float, float, float",
                    // Four doubles are a homogeneous floating-point aggregate.
                    "double, double, double, double"
                ]
                .map(String::from)
                .to_vec(),
                "{ float, float, float }".to_string()
            )
        );
    }
}

#[cfg(test)]
mod map_runtime_release_tests {
    use super::{Release, parse_release};

    #[test]
    fn runtime_handle_encodings_select_their_release_functions() {
        for (code, expected) in [
            ("o", "avocet_py_object_drop"),
            ("e", "avocet_py_error_drop"),
            ("t", "avocet_tensor_drop"),
            ("d", "avocet_db_drop"),
            ("n", "avocet_net_drop"),
        ] {
            assert!(
                matches!(parse_release(code), Some(Release::Managed(symbol)) if symbol == expected)
            );
        }
    }
}
