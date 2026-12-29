//! Checked arithmetic, casts, shifts, clamps, pool status checks, and invariant evaluation.

use avocet_hir::const_eval::{parse_float_literal, parse_int_literal};
use avocet_hir::{HirExpr, HirExprKind, Ty};
use avocet_parser::{BinaryOp, UnaryOp};
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{FuncRef, InstBuilder, Type, Value, types};
use cranelift_frontend::FunctionBuilder;

use crate::runtime::TrapTable;
use crate::runtime_abi::LocalRtRefs;
use crate::strings::LocalStringSource;
use crate::value_ops::{float_to_word, zero_value};

/// Evaluates a struct `invariant` condition in a native body; `fields` are the struct's field
/// values in declaration order. [`jit_ownership::native_invariants`] admits the conditions.
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_invariant_condition(
    builder: &mut FunctionBuilder<'_>,
    expr: &HirExpr,
    fields: &[(Value, Ty)],
    rt: &LocalRtRefs,
    strings: &mut LocalStringSource<'_>,
    ptr_ty: Type,
    ret_clif_ty: Type,
    traps: &mut TrapTable,
    is_aot: bool,
) -> Result<(Value, Ty), String> {
    let mut eval = |e: &HirExpr| {
        emit_invariant_condition(
            builder,
            e,
            fields,
            rt,
            strings,
            ptr_ty,
            ret_clif_ty,
            traps,
            is_aot,
        )
    };
    Ok(match &expr.kind {
        HirExprKind::Local(id) => fields
            .get(id.0)
            .cloned()
            .ok_or_else(|| format!("invariant field #{} out of range", id.0))?,
        HirExprKind::IntLit(s) => (
            builder.ins().iconst(types::I64, parse_int_literal(s)?),
            expr.ty.clone(),
        ),
        HirExprKind::FloatLit(s) => (
            builder.ins().f64const(parse_float_literal::<f64>(s)?),
            Ty::F64,
        ),
        HirExprKind::BoolLit(b) => (builder.ins().iconst(types::I64, i64::from(*b)), Ty::Bool),
        HirExprKind::StringLit(s) => (strings.emit_static_string(builder, ptr_ty, s)?, Ty::Str),
        HirExprKind::Unary { op, operand } => {
            let (value, ty) = eval(operand)?;
            let value = match op {
                UnaryOp::Neg if ty == Ty::F64 => builder.ins().fneg(value),
                UnaryOp::Neg => {
                    let id = traps.register_integer_overflow(expr.span, ty.to_string());
                    let check = if is_aot {
                        traps.aot_operand(id)
                    } else {
                        i64::from(id)
                    };
                    let zero = builder.ins().iconst(types::I64, 0);
                    emit_checked_integer_binop(
                        builder,
                        rt.trap,
                        rt.riscv64,
                        ret_clif_ty,
                        BinaryOp::Sub,
                        zero,
                        value,
                        ty == Ty::U64,
                        Some(check),
                        None,
                    )
                }
                UnaryOp::Not => builder.ins().bxor_imm(value, 1),
                UnaryOp::BitNot => emit_bit_not(builder, value, &ty),
                UnaryOp::Await => return Err("'await' in invariant".to_string()),
            };
            (value, ty)
        }
        HirExprKind::Binary { op, left, right } => {
            let (lv, lty) = eval(left)?;
            let (rv, _) = eval(right)?;
            let comparison = matches!(
                op,
                BinaryOp::Eq
                    | BinaryOp::Ne
                    | BinaryOp::Lt
                    | BinaryOp::Le
                    | BinaryOp::Gt
                    | BinaryOp::Ge
            );
            let value = match op {
                BinaryOp::And => builder.ins().band(lv, rv),
                BinaryOp::Or => builder.ins().bor(lv, rv),
                _ if lty == Ty::Str => {
                    let call = builder.ins().call(rt.str_eq, &[lv, rv]);
                    let eq = builder.inst_results(call)[0];
                    match op {
                        BinaryOp::Eq => eq,
                        BinaryOp::Ne => builder.ins().bxor_imm(eq, 1),
                        _ => return Err("unsupported string operator in invariant".to_string()),
                    }
                }
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul if lty.is_int() => {
                    let id = traps.register_integer_overflow(expr.span, lty.to_string());
                    let check = if is_aot {
                        traps.aot_operand(id)
                    } else {
                        i64::from(id)
                    };
                    emit_checked_integer_binop(
                        builder,
                        rt.trap,
                        rt.riscv64,
                        ret_clif_ty,
                        *op,
                        lv,
                        rv,
                        lty == Ty::U64,
                        Some(check),
                        None,
                    )
                }
                BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge if lty == Ty::U64 => {
                    let cmp = builder.ins().icmp(unsigned_order(*op), lv, rv);
                    builder.ins().uextend(types::I64, cmp)
                }
                _ => emit_cfg_binop(builder, *op, lv, rv, lty == Ty::F64)?,
            };
            (value, if comparison { Ty::Bool } else { lty })
        }
        HirExprKind::Field { base, field, .. } if field == "len" => {
            let (value, _) = eval(base)?;
            let call = builder.ins().call(rt.str_len, &[value]);
            (builder.inst_results(call)[0], Ty::I64)
        }
        _ => return Err("unsupported invariant expression in native CFG".to_string()),
    })
}

/// The zero of a Cranelift value type: what an aborted or valueless return yields.
/// Lowers a numeric conversion on Cranelift (`u64(x)`, `i64(x)`, `f64(u)`, `u8(x)`, etc.)
/// according to the finalized 64-bit conversion contract.
pub(crate) fn emit_native_numeric_cast(
    builder: &mut FunctionBuilder<'_>,
    trap: FuncRef,
    ret_ty: Type,
    val: Value,
    from_ty: &Ty,
    target_ty: &Ty,
    overflow_trap: Option<i64>,
) -> Value {
    match (from_ty, target_ty) {
        (Ty::U64, Ty::F64) => builder.ins().fcvt_from_uint(types::F64, val),
        (Ty::U64, Ty::F32) => builder.ins().fcvt_from_uint(types::F32, val),
        (from, Ty::F64) if from.is_int() => builder.ins().fcvt_from_sint(types::F64, val),
        (from, Ty::F32) if from.is_int() => builder.ins().fcvt_from_sint(types::F32, val),
        (Ty::F64, Ty::F32) => builder.ins().fdemote(types::F32, val),
        (Ty::F32, Ty::F64) => builder.ins().fpromote(types::F64, val),
        (Ty::F32 | Ty::F64, target) if target.is_int() => {
            let unsigned = *target == Ty::U64;
            if let Some(operand) = overflow_trap {
                // `[0, 2^64)` or `[-2^63, 2^63)`. Both limits are exact in `f32` and `f64`, and
                // the ordered comparisons are false for NaN.
                let (low, high) = if unsigned {
                    (0.0_f32, 18_446_744_073_709_551_616.0_f32)
                } else {
                    (
                        -9_223_372_036_854_775_808.0_f32,
                        9_223_372_036_854_775_808.0_f32,
                    )
                };
                let (low, high) = if *from_ty == Ty::F32 {
                    (builder.ins().f32const(low), builder.ins().f32const(high))
                } else {
                    (
                        builder.ins().f64const(f64::from(low)),
                        builder.ins().f64const(f64::from(high)),
                    )
                };
                let ge_low = builder.ins().fcmp(FloatCC::GreaterThanOrEqual, val, low);
                let lt_high = builder.ins().fcmp(FloatCC::LessThan, val, high);
                let fits = builder.ins().band(ge_low, lt_high);
                emit_native_check(builder, trap, ret_ty, fits, operand);
            }
            if unsigned {
                return builder.ins().fcvt_to_uint_sat(types::I64, val);
            }
            let converted = builder.ins().fcvt_to_sint_sat(types::I64, val);
            if let (Some((min, max)), Some(operand)) = (target.narrow_int_range(), overflow_trap) {
                emit_native_narrow_check(builder, trap, ret_ty, converted, (operand, min, max));
            }
            converted
        }
        (Ty::U64, Ty::U64) => val,
        (Ty::U64, Ty::I64) => {
            if let Some(operand) = overflow_trap {
                let fits = builder
                    .ins()
                    .icmp_imm(IntCC::SignedGreaterThanOrEqual, val, 0);
                emit_native_check(builder, trap, ret_ty, fits, operand);
            }
            val
        }
        (Ty::U64, target) if target.narrow_int_range().is_some() => {
            if let (Some((_, max)), Some(operand)) = (target.narrow_int_range(), overflow_trap) {
                let fits = builder
                    .ins()
                    .icmp_imm(IntCC::UnsignedLessThanOrEqual, val, max);
                emit_native_check(builder, trap, ret_ty, fits, operand);
            }
            val
        }
        (from, Ty::U64) if from.is_int() => {
            if let Some(operand) = overflow_trap {
                let fits = builder
                    .ins()
                    .icmp_imm(IntCC::SignedGreaterThanOrEqual, val, 0);
                emit_native_check(builder, trap, ret_ty, fits, operand);
            }
            val
        }
        (from, target) if from.is_int() && target.narrow_int_range().is_some() => {
            if let (Some((min, max)), Some(operand)) = (target.narrow_int_range(), overflow_trap) {
                emit_native_narrow_check(builder, trap, ret_ty, val, (operand, min, max));
            }
            val
        }
        _ => val,
    }
}

/// Traps with `E3021` (the pre-registered operand of `check`) when `val` lies outside the
/// sized integer range `check` carries, then returns a zero of `ret_ty` from the cold path.
pub(crate) fn emit_native_narrow_check(
    builder: &mut FunctionBuilder<'_>,
    trap: FuncRef,
    ret_ty: Type,
    val: Value,
    (operand, min, max): (i64, i64, i64),
) {
    let offset = builder.ins().iadd_imm(val, min.wrapping_neg());
    let fits = builder
        .ins()
        .icmp_imm(IntCC::UnsignedLessThanOrEqual, offset, max - min);
    emit_native_check(builder, trap, ret_ty, fits, operand);
}

/// Continues when a pool operation returned `ARENA_OK`. `ARENA_EXHAUSTED` raises `E3026` (RFC-0023)
/// with its context; any other status is a broken descriptor contract and traps.
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_pool_status_check(
    builder: &mut FunctionBuilder<'_>,
    record_context: FuncRef,
    trap: FuncRef,
    ret_ty: Type,
    status: Value,
    kind_code: i64,
    op_code: i64,
    operand: i64,
) {
    let failed_bb = builder.create_block();
    let exhausted_bb = builder.create_block();
    let invariant_bb = builder.create_block();
    let cont_bb = builder.create_block();
    builder.set_cold_block(failed_bb);
    builder.set_cold_block(exhausted_bb);
    builder.set_cold_block(invariant_bb);
    builder.ins().brif(status, failed_bb, &[], cont_bb, &[]);
    builder.switch_to_block(failed_bb);
    let exhausted =
        builder
            .ins()
            .icmp_imm(IntCC::Equal, status, i64::from(avocet_rt::ARENA_EXHAUSTED));
    builder
        .ins()
        .brif(exhausted, exhausted_bb, &[], invariant_bb, &[]);
    builder.switch_to_block(exhausted_bb);
    let kind_val = builder.ins().iconst(types::I64, kind_code);
    let op_val = builder.ins().iconst(types::I64, op_code);
    builder.ins().call(record_context, &[kind_val, op_val]);
    emit_trap_return(builder, trap, ret_ty, operand);
    builder.switch_to_block(invariant_bb);
    emit_trap_return(builder, trap, ret_ty, INVARIANT_TRAP);
    builder.switch_to_block(cont_bb);
}

/// Whether the handle a pool method took was live (an `i8` flag): `ARENA_OK` or `ARENA_STALE`.
/// Any other status is a broken descriptor contract and traps.
pub(crate) fn emit_pool_handle_check(
    builder: &mut FunctionBuilder<'_>,
    trap: FuncRef,
    ret_ty: Type,
    status: Value,
) -> Value {
    // `live` is computed before the branch, so the paths that meet after it pass no block
    // parameter. Only a nonzero status leaves the hot path: a stale handle comes back, any other
    // status raises the invariant trap and returns.
    let live = builder.ins().icmp_imm(IntCC::Equal, status, 0);
    let miss_bb = builder.create_block();
    let invariant_bb = builder.create_block();
    let cont_bb = builder.create_block();
    builder.set_cold_block(miss_bb);
    builder.set_cold_block(invariant_bb);
    builder.ins().brif(status, miss_bb, &[], cont_bb, &[]);
    builder.switch_to_block(miss_bb);
    let stale = builder
        .ins()
        .icmp_imm(IntCC::Equal, status, i64::from(avocet_rt::ARENA_STALE));
    builder.ins().brif(stale, cont_bb, &[], invariant_bb, &[]);
    builder.switch_to_block(invariant_bb);
    emit_trap_return(builder, trap, ret_ty, INVARIANT_TRAP);
    builder.switch_to_block(cont_bb);
    live
}

pub(crate) const INVARIANT_TRAP: i64 = avocet_rt::aot::AotTrapKind::Invariant.with_id(0);

/// Ends the current block by raising `operand` and returning a zero value.
pub(crate) fn emit_trap_return(
    builder: &mut FunctionBuilder<'_>,
    trap: FuncRef,
    ret_ty: Type,
    operand: i64,
) {
    let operand = builder.ins().iconst(types::I64, operand);
    builder.ins().call(trap, &[operand]);
    let zero = zero_value(builder, ret_ty);
    builder.ins().return_(&[zero]);
}

pub(crate) fn emit_native_check(
    builder: &mut FunctionBuilder<'_>,
    trap: FuncRef,
    ret_ty: Type,
    condition: Value,
    operand: i64,
) {
    let pass = builder.create_block();
    let fail = builder.create_block();
    builder.set_cold_block(fail);
    builder.ins().brif(condition, pass, &[], fail, &[]);
    builder.switch_to_block(fail);
    let id = builder.ins().iconst(types::I64, operand);
    builder.ins().call(trap, &[id]);
    let zero = zero_value(builder, ret_ty);
    builder.ins().return_(&[zero]);
    builder.switch_to_block(pass);
}

/// Checked integer arithmetic on the native word carrier. Narrow results are
/// subsequently checked against their declared range before publication.
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_checked_integer_binop(
    builder: &mut FunctionBuilder<'_>,
    trap: FuncRef,
    riscv64: bool,
    ret_ty: Type,
    op: BinaryOp,
    lhs: Value,
    rhs: Value,
    unsigned: bool,
    overflow: Option<i64>,
    division: Option<i64>,
) -> Value {
    if matches!(op, BinaryOp::Div | BinaryOp::Mod) {
        let nonzero = builder.ins().icmp_imm(IntCC::NotEqual, rhs, 0);
        emit_native_check(
            builder,
            trap,
            ret_ty,
            nonzero,
            division.expect("division trap"),
        );
        if unsigned {
            return if op == BinaryOp::Mod {
                builder.ins().urem(lhs, rhs)
            } else {
                builder.ins().udiv(lhs, rhs)
            };
        }
        if op == BinaryOp::Mod {
            // Avoid the hardware MIN % -1 exceptional case.
            let neg1 = builder.ins().icmp_imm(IntCC::Equal, rhs, -1);
            let one = builder.ins().iconst(types::I64, 1);
            let safe = builder.ins().select(neg1, one, rhs);
            return builder.ins().srem(lhs, safe);
        }
        let min = builder.ins().icmp_imm(IntCC::Equal, lhs, i64::MIN);
        let neg1 = builder.ins().icmp_imm(IntCC::Equal, rhs, -1);
        let bad = builder.ins().band(min, neg1);
        let valid = builder.ins().bxor_imm(bad, 1);
        emit_native_check(
            builder,
            trap,
            ret_ty,
            valid,
            overflow.expect("overflow trap"),
        );
        return builder.ins().sdiv(lhs, rhs);
    }
    let (value, bad) = match (op, unsigned, riscv64) {
        (BinaryOp::Add, false, false) => builder.ins().sadd_overflow(lhs, rhs),
        (BinaryOp::Sub, false, false) => builder.ins().ssub_overflow(lhs, rhs),
        (BinaryOp::Mul, false, false) => builder.ins().smul_overflow(lhs, rhs),
        (BinaryOp::Add, true, false) => builder.ins().uadd_overflow(lhs, rhs),
        (BinaryOp::Sub, true, false) => builder.ins().usub_overflow(lhs, rhs),
        (BinaryOp::Mul, true, false) => builder.ins().umul_overflow(lhs, rhs),
        // The RISC-V backend in Cranelift 0.116 cannot lower the overflow
        // instructions above. Derive the same flags from the word result.
        (BinaryOp::Add, false, true) => {
            let value = builder.ins().iadd(lhs, rhs);
            let changed_lhs = builder.ins().bxor(lhs, value);
            let changed_rhs = builder.ins().bxor(rhs, value);
            let sign = builder.ins().band(changed_lhs, changed_rhs);
            (
                value,
                builder.ins().icmp_imm(IntCC::SignedLessThan, sign, 0),
            )
        }
        (BinaryOp::Sub, false, true) => {
            let value = builder.ins().isub(lhs, rhs);
            let different = builder.ins().bxor(lhs, rhs);
            let changed_lhs = builder.ins().bxor(lhs, value);
            let sign = builder.ins().band(different, changed_lhs);
            (
                value,
                builder.ins().icmp_imm(IntCC::SignedLessThan, sign, 0),
            )
        }
        (BinaryOp::Mul, false, true) => {
            let value = builder.ins().imul(lhs, rhs);
            let high = builder.ins().smulhi(lhs, rhs);
            let sign = builder.ins().sshr_imm(value, 63);
            (value, builder.ins().icmp(IntCC::NotEqual, high, sign))
        }
        (BinaryOp::Add, true, true) => {
            let value = builder.ins().iadd(lhs, rhs);
            (
                value,
                builder.ins().icmp(IntCC::UnsignedLessThan, value, lhs),
            )
        }
        (BinaryOp::Sub, true, true) => {
            let value = builder.ins().isub(lhs, rhs);
            (value, builder.ins().icmp(IntCC::UnsignedLessThan, lhs, rhs))
        }
        (BinaryOp::Mul, true, true) => {
            let value = builder.ins().imul(lhs, rhs);
            let high = builder.ins().umulhi(lhs, rhs);
            (value, builder.ins().icmp_imm(IntCC::NotEqual, high, 0))
        }
        _ => unreachable!("not integer arithmetic"),
    };
    let valid = builder.ins().bxor_imm(bad, 1);
    emit_native_check(
        builder,
        trap,
        ret_ty,
        valid,
        overflow.expect("overflow trap"),
    );
    value
}

pub(crate) fn unsigned_order(op: BinaryOp) -> IntCC {
    match op {
        BinaryOp::Lt => IntCC::UnsignedLessThan,
        BinaryOp::Le => IntCC::UnsignedLessThanOrEqual,
        BinaryOp::Gt => IntCC::UnsignedGreaterThan,
        BinaryOp::Ge => IntCC::UnsignedGreaterThanOrEqual,
        _ => unreachable!(),
    }
}

pub(crate) fn emit_cfg_binop(
    builder: &mut FunctionBuilder<'_>,
    op: BinaryOp,
    lhs: Value,
    rhs: Value,
    is_float: bool,
) -> Result<Value, String> {
    if !is_float {
        let lhs_ty = builder.func.dfg.value_type(lhs);
        let rhs_ty = builder.func.dfg.value_type(rhs);
        if lhs_ty != rhs_ty {
            let target = if lhs_ty.bits() > rhs_ty.bits() {
                lhs_ty
            } else {
                rhs_ty
            };
            let cast = |builder: &mut FunctionBuilder<'_>, value: Value, from: Type| {
                if from == target {
                    value
                } else if from.bits() < target.bits() {
                    builder.ins().sextend(target, value)
                } else {
                    builder.ins().ireduce(target, value)
                }
            };
            let lhs = cast(builder, lhs, lhs_ty);
            let rhs = cast(builder, rhs, rhs_ty);
            return emit_cfg_binop(builder, op, lhs, rhs, false);
        }
    }
    if is_float {
        Ok(match op {
            BinaryOp::Add => builder.ins().fadd(lhs, rhs),
            BinaryOp::Sub => builder.ins().fsub(lhs, rhs),
            BinaryOp::Mul => builder.ins().fmul(lhs, rhs),
            BinaryOp::Div => builder.ins().fdiv(lhs, rhs),
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => {
                let cc = match op {
                    BinaryOp::Eq => FloatCC::Equal,
                    BinaryOp::Ne => FloatCC::NotEqual,
                    BinaryOp::Lt => FloatCC::LessThan,
                    BinaryOp::Le => FloatCC::LessThanOrEqual,
                    BinaryOp::Gt => FloatCC::GreaterThan,
                    _ => FloatCC::GreaterThanOrEqual,
                };
                let cmp = builder.ins().fcmp(cc, lhs, rhs);
                builder.ins().uextend(types::I64, cmp)
            }
            _ => return Err(format!("unsupported float op in FBIP CFG: {op:?}")),
        })
    } else {
        Ok(match op {
            BinaryOp::Add => builder.ins().iadd(lhs, rhs),
            BinaryOp::Sub => builder.ins().isub(lhs, rhs),
            BinaryOp::Mul => builder.ins().imul(lhs, rhs),
            BinaryOp::Div => builder.ins().sdiv(lhs, rhs),
            BinaryOp::Mod => builder.ins().srem(lhs, rhs),
            BinaryOp::BitAnd => builder.ins().band(lhs, rhs),
            BinaryOp::BitXor => builder.ins().bxor(lhs, rhs),
            BinaryOp::BitOr => builder.ins().bor(lhs, rhs),
            BinaryOp::Shl => builder.ins().ishl(lhs, rhs),
            BinaryOp::Shr if op == BinaryOp::Shr => builder.ins().sshr(lhs, rhs),
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => {
                let cc = match op {
                    BinaryOp::Eq => IntCC::Equal,
                    BinaryOp::Ne => IntCC::NotEqual,
                    BinaryOp::Lt => IntCC::SignedLessThan,
                    BinaryOp::Le => IntCC::SignedLessThanOrEqual,
                    BinaryOp::Gt => IntCC::SignedGreaterThan,
                    BinaryOp::Ge => IntCC::SignedGreaterThanOrEqual,
                    _ => unreachable!(),
                };
                let cmp = builder.ins().icmp(cc, lhs, rhs);
                builder.ins().uextend(types::I64, cmp)
            }
            _ => return Err(format!("unsupported int op in FBIP CFG: {op:?}")),
        })
    }
}

pub(crate) fn emit_cfg_bitop(
    builder: &mut FunctionBuilder<'_>,
    op: BinaryOp,
    lhs: Value,
    rhs: Value,
    ty: &Ty,
) -> Value {
    let width = match ty {
        Ty::I8 | Ty::U8 => 8,
        Ty::I16 | Ty::U16 => 16,
        Ty::I32 | Ty::U32 => 32,
        _ => 64,
    };
    let unsigned = matches!(ty, Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64);
    let value = match op {
        BinaryOp::BitAnd => builder.ins().band(lhs, rhs),
        BinaryOp::BitXor => builder.ins().bxor(lhs, rhs),
        BinaryOp::BitOr => builder.ins().bor(lhs, rhs),
        BinaryOp::Shl => builder.ins().ishl(lhs, rhs),
        BinaryOp::Shr if unsigned => builder.ins().ushr(lhs, rhs),
        BinaryOp::Shr => builder.ins().sshr(lhs, rhs),
        _ => unreachable!("not an integer bitwise operation"),
    };
    if width == 64 || !matches!(op, BinaryOp::Shl) {
        return value;
    }
    let mask = builder.ins().iconst(types::I64, (1_i64 << width) - 1);
    let bits = builder.ins().band(value, mask);
    if unsigned {
        bits
    } else {
        let sh = builder.ins().iconst(types::I64, 64 - width);
        let shifted = builder.ins().ishl(bits, sh);
        builder.ins().sshr(shifted, sh)
    }
}

pub(crate) fn integer_bit_width(ty: &Ty) -> u32 {
    match ty {
        Ty::I8 | Ty::U8 => 8,
        Ty::I16 | Ty::U16 => 16,
        Ty::I32 | Ty::U32 => 32,
        _ => 64,
    }
}

pub(crate) fn integer_type_code(ty: &Ty) -> i64 {
    match ty {
        Ty::I8 => 1,
        Ty::I16 => 2,
        Ty::I32 => 3,
        Ty::I64 => 4,
        Ty::U8 => 5,
        Ty::U16 => 6,
        Ty::U32 => 7,
        Ty::U64 => 8,
        _ => 0,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_checked_shift(
    builder: &mut FunctionBuilder<'_>,
    record_context: FuncRef,
    trap: FuncRef,
    ret_ty: Type,
    count: Value,
    value_ty: &Ty,
    count_ty: &Ty,
    width: u32,
    trap_operand: i64,
) {
    let width_value = builder.ins().iconst(types::I64, i64::from(width));
    let below_width = builder
        .ins()
        .icmp(IntCC::UnsignedLessThan, count, width_value);
    let valid = if matches!(count_ty, Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64) {
        below_width
    } else {
        let nonnegative = builder
            .ins()
            .icmp_imm(IntCC::SignedGreaterThanOrEqual, count, 0);
        builder.ins().band(nonnegative, below_width)
    };
    let pass = builder.create_block();
    let fail = builder.create_block();
    builder.set_cold_block(fail);
    builder.ins().brif(valid, pass, &[], fail, &[]);
    builder.switch_to_block(fail);
    let value_type_code = builder
        .ins()
        .iconst(types::I64, integer_type_code(value_ty));
    let count_type_code = builder
        .ins()
        .iconst(types::I64, integer_type_code(count_ty));
    let width_value = builder.ins().iconst(types::I64, i64::from(width));
    builder.ins().call(
        record_context,
        &[count, value_type_code, count_type_code, width_value],
    );
    let trap_id = builder.ins().iconst(types::I64, trap_operand);
    builder.ins().call(trap, &[trap_id]);
    let zero = zero_value(builder, ret_ty);
    builder.ins().return_(&[zero]);
    builder.switch_to_block(pass);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_checked_clamp(
    builder: &mut FunctionBuilder<'_>,
    record_context: FuncRef,
    trap: FuncRef,
    ret_ty: Type,
    value: Value,
    lo: Value,
    hi: Value,
    ty: &Ty,
    bounds_proven_valid: bool,
    trap_operand: i64,
) -> Value {
    let is_float = ty.is_float();
    let unsigned = matches!(ty, Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64);
    if !bounds_proven_valid {
        let valid = if is_float {
            builder.ins().fcmp(FloatCC::LessThanOrEqual, lo, hi)
        } else {
            let cc = if unsigned {
                IntCC::UnsignedLessThanOrEqual
            } else {
                IntCC::SignedLessThanOrEqual
            };
            builder.ins().icmp(cc, lo, hi)
        };
        let pass = builder.create_block();
        let fail = builder.create_block();
        builder.set_cold_block(fail);
        builder.ins().brif(valid, pass, &[], fail, &[]);
        builder.switch_to_block(fail);
        let lo_bits = float_to_word(builder, lo);
        let hi_bits = float_to_word(builder, hi);
        let type_code = builder.ins().iconst(types::I64, numeric_type_code(ty));
        builder
            .ins()
            .call(record_context, &[lo_bits, hi_bits, type_code]);
        let trap_id = builder.ins().iconst(types::I64, trap_operand);
        builder.ins().call(trap, &[trap_id]);
        let zero = zero_value(builder, ret_ty);
        builder.ins().return_(&[zero]);
        builder.switch_to_block(pass);
    }

    let (below, above) = if is_float {
        (
            builder.ins().fcmp(FloatCC::LessThan, value, lo),
            builder.ins().fcmp(FloatCC::GreaterThan, value, hi),
        )
    } else {
        let (lt, gt) = if unsigned {
            (IntCC::UnsignedLessThan, IntCC::UnsignedGreaterThan)
        } else {
            (IntCC::SignedLessThan, IntCC::SignedGreaterThan)
        };
        (
            builder.ins().icmp(lt, value, lo),
            builder.ins().icmp(gt, value, hi),
        )
    };
    let upper = builder.ins().select(above, hi, value);
    builder.ins().select(below, lo, upper)
}

pub(crate) fn numeric_type_code(ty: &Ty) -> i64 {
    match ty {
        Ty::I8 => 1,
        Ty::I16 => 2,
        Ty::I32 => 3,
        Ty::I64 => 4,
        Ty::U8 => 5,
        Ty::U16 => 6,
        Ty::U32 => 7,
        Ty::U64 => 8,
        Ty::F32 => 9,
        Ty::F64 => 10,
        _ => 0,
    }
}

pub(crate) fn emit_bit_not(builder: &mut FunctionBuilder<'_>, value: Value, ty: &Ty) -> Value {
    let result = builder.ins().bnot(value);
    let width = match ty {
        Ty::U8 => 8,
        Ty::U16 => 16,
        Ty::U32 => 32,
        _ => return result,
    };
    builder.ins().band_imm(result, (1_i64 << width) - 1)
}
