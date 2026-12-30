//! Rvalue lowering for native CFG bodies: tagged/optional/result, numeric/binary/shift,
//! `std.par`/`fused_dot`, FFI, `Pool` constructors, FBIP reuse, aggregates, and general calls.

use avocet_diag::ByteSpan;
use avocet_hir::{FloatUnaryOp, Ty};
use avocet_mir::{
    MirCfgArg, MirInst, MirOperand, MirPlace, MirRvalue, clamp_bounds_are_proven_valid,
};
use avocet_parser::{BinaryOp, UnaryOp};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, MemFlags, StackSlotData, StackSlotKind, Value, types};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::Module;

use crate::checked_ops::{
    emit_bit_not, emit_cfg_binop, emit_cfg_bitop, emit_checked_clamp, emit_checked_integer_binop,
    emit_checked_shift, emit_native_numeric_cast, emit_pool_status_check, integer_bit_width,
    unsigned_order,
};
use crate::map_ops::{emit_enum_box_new, emit_map_insert_owned, emit_tagged_box_new};
use crate::runtime::TrapTable;
use crate::strings::LocalStringSource;
use crate::support::ownership::stack_object;
use crate::support::{
    cow as jit_cow, ffi as jit_ffi, ownership as jit_ownership, par as jit_par,
    values as jit_values,
};
use crate::value_ops::{
    MapEqRefs, clif_val_ty, emit_map_eq, emit_primitive_eq, float_to_word, list_element_stride,
    store_elem_word, store_layout_value, zero_value,
};

use super::fbip::{emit_drop_reuse, reuse_released_fields};
use super::state::{BodyBindings, BodyConfig, BodyRefs, DescriptorTarget, FusedDotState, TrapPlan};
use super::{calls, places};

/// Dispatches any `MirInst::Assign` rvalue to its domain-specific lowering helper while
/// preserving the exact `MirRvalue::Call` and `BinaryOp::Coalesce` guard priority order.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_rvalue<'a, M: Module>(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'a>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'a>,
    trap_plan: &TrapPlan<'a>,
    fused_dot: &mut FusedDotState<'a>,
    descriptors: &mut DescriptorTarget<'_, M>,
    traps: &mut TrapTable,
    strings: &mut LocalStringSource<'_>,
    inst: &'a MirInst,
    place: &'a MirPlace,
    rvalue: &'a MirRvalue,
    span: ByteSpan,
) -> Result<Value, String> {
    match rvalue {
        MirRvalue::Use(MirOperand::ConstNone)
        | MirRvalue::Use(MirOperand::EnumVariant { .. })
        | MirRvalue::UnwrapTry(_)
        | MirRvalue::VariantTag(_)
        | MirRvalue::VariantField { .. }
        | MirRvalue::PropagateTry(_)
        | MirRvalue::Binary {
            op: BinaryOp::Coalesce,
            ..
        } => emit_tagged_rvalue(builder, config, refs, bindings, strings, place, rvalue),
        MirRvalue::Use(op) => Ok(places::eval_op(builder, config, refs, bindings, strings, op)?.0),
        MirRvalue::Call { callee, .. }
            if matches!(callee.as_str(), "Some" | "Ok" | "Err")
                || callee.rsplit_once('.').is_some_and(|(enum_name, _)| {
                    config.meta.enum_by_name.contains_key(enum_name)
                }) =>
        {
            emit_tagged_rvalue(builder, config, refs, bindings, strings, place, rvalue)
        }
        MirRvalue::Unary { .. }
        | MirRvalue::FloatUnary { .. }
        | MirRvalue::FloatMinMax { .. }
        | MirRvalue::Binary { .. }
        | MirRvalue::NumericConvert { .. }
        | MirRvalue::Shift { .. }
        | MirRvalue::StrAppendOwned { .. } => emit_numeric_rvalue(
            builder, config, refs, bindings, trap_plan, traps, strings, inst, rvalue, span,
        ),
        MirRvalue::Call { callee, args } if jit_ownership::pool_ctor(callee).is_some() => {
            emit_pool_ctor_rvalue(
                builder,
                config,
                refs,
                bindings,
                descriptors,
                traps,
                strings,
                place,
                callee,
                args,
                span,
            )
        }
        MirRvalue::Lambda { .. } => emit_par_rvalue(
            builder, config, refs, bindings, fused_dot, traps, strings, place, rvalue, span,
        ),
        MirRvalue::Call { callee, .. }
            if matches!(
                callee.as_str(),
                "std.par.map" | "std.par.zip_map" | "std.par.reduce"
            ) =>
        {
            emit_par_rvalue(
                builder, config, refs, bindings, fused_dot, traps, strings, place, rvalue, span,
            )
        }
        MirRvalue::Call { callee, .. }
            if callee == "ffi.addr_of"
                || callee.starts_with("ffi.addr_of$")
                || callee == "ffi.read_field"
                || callee.starts_with("ffi.read_field$") =>
        {
            emit_ffi_rvalue(builder, config, refs, bindings, strings, place, rvalue)
        }
        MirRvalue::Call { callee, args } => emit_general_call_rvalue(
            builder, config, refs, bindings, trap_plan, traps, strings, inst, place, callee, args,
            span,
        ),
        MirRvalue::DropReuse { .. } | MirRvalue::AllocAt { .. } => {
            emit_reuse_rvalue(builder, config, refs, bindings, strings, place, rvalue)
        }
        MirRvalue::StructInit { .. }
        | MirRvalue::StackStructInit { .. }
        | MirRvalue::TupleInit(_)
        | MirRvalue::MapInit(_)
        | MirRvalue::ListInit(_)
        | MirRvalue::StackListInit(_)
        | MirRvalue::StringInterp {
            has_format_spec: false,
            ..
        } => emit_aggregate_rvalue(
            builder,
            config,
            refs,
            bindings,
            descriptors,
            strings,
            place,
            rvalue,
        ),
        other => Err(format!("unsupported FBIP CFG rvalue: {other}")),
    }
}

/// Emits tagged/optional/result rvalues: `ConstNone`, `EnumVariant`, `Some`/`Ok`/`Err`,
/// enum constructors, `UnwrapTry`, `VariantTag`, `VariantField`, `PropagateTry`, and
/// `BinaryOp::Coalesce`.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_tagged_rvalue(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    strings: &mut LocalStringSource<'_>,
    place: &MirPlace,
    rvalue: &MirRvalue,
) -> Result<Value, String> {
    let BodyConfig { cfg, meta, .. } = *config;
    let rt = &refs.rt;

    match rvalue {
        MirRvalue::Use(MirOperand::ConstNone) => {
            let dest_ty =
                jit_ownership::cfg_place_ty(cfg, meta, place).ok_or("untyped none destination")?;
            Ok(zero_value(builder, clif_val_ty(&dest_ty)))
        }
        MirRvalue::Use(MirOperand::EnumVariant { name, .. }) => {
            let (enum_name, variant) = name
                .rsplit_once('.')
                .ok_or_else(|| format!("malformed enum variant '{name}'"))?;
            let (tag, _) = meta
                .enum_variant_tag(None, enum_name, variant)
                .ok_or_else(|| format!("unknown enum variant '{name}'"))?;
            let tag = builder.ins().iconst(types::I64, tag);
            let arity = builder.ins().iconst(types::I64, 0);
            let call = builder.ins().call(rt.tagged_alloc, &[tag, arity]);
            Ok(builder.inst_results(call)[0])
        }
        // `Some`/`Ok`/`Err` own their argument (Perceus passes it owned).
        MirRvalue::Call { callee, args } if matches!(callee.as_str(), "Some" | "Ok" | "Err") => {
            let (value, _) =
                places::eval_op(builder, config, refs, bindings, strings, &args[0].operand)?;
            let dest_ty = match place {
                MirPlace::Local { id, .. } => Some(&bindings.locals[&id.0].ty),
                MirPlace::Temp(id) => Some(&bindings.temps[id.0].ty),
                _ => None,
            };
            if dest_ty.is_some_and(jit_ffi::is_niche_optional) {
                Ok(value)
            } else {
                let tag = i64::from(callee != "Ok");
                let box_size = dest_ty
                    .and_then(|ty| jit_ownership::tagged_box_size(meta, ty))
                    .unwrap_or(16);
                Ok(emit_tagged_box_new(builder, rt, box_size, tag, value))
            }
        }
        // Enum constructors borrow their arguments, so heap payloads are duplicated into the new
        // box.
        MirRvalue::Call { callee, args }
            if callee
                .rsplit_once('.')
                .is_some_and(|(enum_name, _)| meta.enum_by_name.contains_key(enum_name)) =>
        {
            let (enum_name, variant) = callee.rsplit_once('.').unwrap_or_default();
            let (tag, _) = meta
                .enum_variant_tag(None, enum_name, variant)
                .ok_or_else(|| format!("unknown enum variant '{callee}'"))?;
            // A generic enum takes its payload types from the instance.
            let layout = jit_ownership::cfg_place_ty(cfg, meta, place)
                .and_then(|ty| meta.variant_box(&ty, tag as usize))
                .filter(|layout| layout.fields.len() == args.len())
                .ok_or_else(|| format!("no box layout for '{callee}'"))?;
            let mut payloads = Vec::with_capacity(args.len());
            for arg in args {
                let (value, ty) =
                    places::eval_op(builder, config, refs, bindings, strings, &arg.operand)?;
                if avocet_mir::needs_rc(&ty) {
                    builder.ins().call(rt.dup, &[value]);
                }
                payloads.push(value);
            }
            Ok(emit_enum_box_new(builder, rt, &layout, tag, &payloads))
        }
        // Perceus hands the box to an `UnwrapTry` with a heap destination: keep the payload alive
        // and release the box.
        MirRvalue::UnwrapTry(op) => {
            let (boxed, box_ty) = places::eval_op(builder, config, refs, bindings, strings, op)?;
            let payload_ty = match &box_ty {
                Ty::Optional(inner) => inner.as_ref().clone(),
                Ty::Result { ok, .. } => ok.as_ref().clone(),
                other => return Err(format!("cannot unwrap {other}")),
            };
            if jit_ffi::is_niche_optional(&box_ty) {
                Ok(boxed)
            } else {
                let payload =
                    builder
                        .ins()
                        .load(clif_val_ty(&payload_ty), MemFlags::new(), boxed, 8);
                if avocet_mir::needs_rc(&payload_ty) {
                    builder.ins().call(rt.dup, &[payload]);
                    places::emit_value_drop(builder, config, refs, boxed, &box_ty);
                }
                Ok(payload)
            }
        }
        MirRvalue::VariantTag(op) => {
            let (boxed, _) = places::eval_op(builder, config, refs, bindings, strings, op)?;
            Ok(builder.ins().load(types::I64, MemFlags::new(), boxed, 0))
        }
        MirRvalue::VariantField {
            operand,
            variant,
            index,
        } => {
            let (boxed, boxed_ty) =
                places::eval_op(builder, config, refs, bindings, strings, operand)?;
            let dest_ty = match place {
                MirPlace::Local { id, .. } => bindings.locals[&id.0].clif_ty,
                MirPlace::Temp(id) => bindings.temps[id.0].clif_ty,
                _ => clif_val_ty(&cfg.return_type),
            };
            if jit_ffi::is_niche_optional(&boxed_ty) {
                Ok(boxed)
            } else {
                let offset = meta
                    .plan_release(&boxed_ty)
                    .ok()
                    .and_then(|plan| plan.payload_offset(*variant, *index))
                    .ok_or_else(|| format!("no payload layout for {boxed_ty}"))?;
                Ok(builder
                    .ins()
                    .load(dest_ty, MemFlags::new(), boxed, offset as i32))
            }
        }
        // Optional `?` returns `none` in the caller's return representation; its source payload
        // may have a different width. Result errors keep their existing boxed representation when
        // the source and return box sizes match, and re-box when propagating across 16B <-> 24B
        // sizes.
        MirRvalue::PropagateTry(op) => {
            let (value, source_ty) = places::eval_op(builder, config, refs, bindings, strings, op)?;
            if matches!(source_ty, Ty::Optional(_)) {
                Ok(zero_value(builder, clif_val_ty(&cfg.return_type)))
            } else if let (Ty::Result { err, .. }, Some(src_size), Some(dst_size)) = (
                &source_ty,
                jit_ownership::tagged_box_size(meta, &source_ty),
                jit_ownership::tagged_box_size(meta, &cfg.return_type),
            ) && src_size != dst_size
            {
                let err_payload = builder
                    .ins()
                    .load(clif_val_ty(err), MemFlags::new(), value, 8);
                if avocet_mir::needs_rc(err) {
                    builder.ins().call(rt.dup, &[err_payload]);
                }
                places::emit_value_drop(builder, config, refs, value, &source_ty);
                Ok(emit_tagged_box_new(builder, rt, dst_size, 1, err_payload))
            } else {
                Ok(value)
            }
        }
        MirRvalue::Binary {
            op: BinaryOp::Coalesce,
            left,
            right,
        } => {
            let (boxed, box_ty) = places::eval_op(builder, config, refs, bindings, strings, left)?;
            let (fallback, fallback_ty) =
                places::eval_op(builder, config, refs, bindings, strings, right)?;
            let present = if matches!(box_ty, Ty::Result { .. }) {
                let tag = builder.ins().load(types::I64, MemFlags::new(), boxed, 0);
                builder.ins().icmp_imm(IntCC::Equal, tag, 0)
            } else {
                builder.ins().icmp_imm(IntCC::NotEqual, boxed, 0)
            };
            let clif_ty = clif_val_ty(&fallback_ty);
            let some_bb = builder.create_block();
            let merge_bb = builder.create_block();
            builder.append_block_param(merge_bb, clif_ty);
            builder
                .ins()
                .brif(present, some_bb, &[], merge_bb, &[fallback]);
            builder.switch_to_block(some_bb);
            let payload = if jit_ffi::is_niche_optional(&box_ty) {
                boxed
            } else {
                builder.ins().load(clif_ty, MemFlags::new(), boxed, 8)
            };
            builder.ins().jump(merge_bb, &[payload]);
            builder.switch_to_block(merge_bb);
            let result = builder.block_params(merge_bb)[0];
            // Both operands are borrowed; the destination owns its value.
            if avocet_mir::needs_rc(&fallback_ty) {
                builder.ins().call(rt.dup, &[result]);
            }
            Ok(result)
        }
        _ => unreachable!("non-tagged rvalue routed to emit_tagged_rvalue"),
    }
}

/// Emits numeric, unary/binary, shift, cast, and owned string append rvalues:
/// `Unary`, `FloatUnary`, `FloatMinMax`, `Binary` (non-`Coalesce`), `Shift`, `NumericConvert`,
/// and `StrAppendOwned`.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_numeric_rvalue<'a>(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'a>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'a>,
    trap_plan: &TrapPlan<'a>,
    traps: &mut TrapTable,
    strings: &mut LocalStringSource<'_>,
    inst: &'a MirInst,
    rvalue: &MirRvalue,
    span: ByteSpan,
) -> Result<Value, String> {
    let BodyConfig {
        ret_clif_ty,
        polling,
        ..
    } = *config;
    let (rt, core_refs) = (&refs.rt, &refs.core_refs);

    match rvalue {
        MirRvalue::Unary { op, operand } => {
            let (value, operand_ty) =
                places::eval_op(builder, config, refs, bindings, strings, operand)?;
            match op {
                UnaryOp::Neg if builder.func.dfg.value_type(value).is_float() => {
                    Ok(builder.ins().fneg(value))
                }
                UnaryOp::Neg => {
                    if let Some(check) = trap_plan.arithmetic(inst) {
                        let zero = builder.ins().iconst(types::I64, 0);
                        Ok(emit_checked_integer_binop(
                            builder,
                            rt.trap,
                            rt.riscv64,
                            ret_clif_ty,
                            BinaryOp::Sub,
                            zero,
                            value,
                            operand_ty == Ty::U64,
                            Some(check),
                            None,
                        ))
                    } else {
                        Ok(builder.ins().ineg(value))
                    }
                }
                UnaryOp::Not => Ok(builder.ins().bxor_imm(value, 1)),
                UnaryOp::BitNot => Ok(emit_bit_not(builder, value, &operand_ty)),
                UnaryOp::Await if polling => Ok(value),
                UnaryOp::Await => Err("'await' in native CFG".to_string()),
            }
        }
        MirRvalue::FloatUnary { op, operand } => {
            let (value, _) = places::eval_op(builder, config, refs, bindings, strings, operand)?;
            Ok(match op {
                FloatUnaryOp::Abs => builder.ins().fabs(value),
                FloatUnaryOp::Sqrt => builder.ins().sqrt(value),
            })
        }
        MirRvalue::FloatMinMax {
            is_max,
            left,
            right,
        } => {
            let (lhs, _) = places::eval_op(builder, config, refs, bindings, strings, left)?;
            let (rhs, _) = places::eval_op(builder, config, refs, bindings, strings, right)?;
            Ok(if *is_max {
                builder.ins().fmax(lhs, rhs)
            } else {
                builder.ins().fmin(lhs, rhs)
            })
        }
        MirRvalue::Binary {
            op: op @ (BinaryOp::And | BinaryOp::Or),
            left,
            right,
        } => {
            let (lv, _) = places::eval_op(builder, config, refs, bindings, strings, left)?;
            let (rv, _) = places::eval_op(builder, config, refs, bindings, strings, right)?;
            Ok(if *op == BinaryOp::And {
                builder.ins().band(lv, rv)
            } else {
                builder.ins().bor(lv, rv)
            })
        }
        MirRvalue::NumericConvert { target, operand } => {
            let (v, from) = places::eval_op(builder, config, refs, bindings, strings, operand)?;
            let trap_operand = trap_plan.narrow(inst).map(|(operand, _, _)| operand);
            Ok(emit_native_numeric_cast(
                builder,
                rt.trap,
                ret_clif_ty,
                v,
                &from,
                target,
                trap_operand,
            ))
        }
        MirRvalue::Binary { op, left, right } => {
            let (lv, lty) = places::eval_op(builder, config, refs, bindings, strings, left)?;
            let (rv, _) = places::eval_op(builder, config, refs, bindings, strings, right)?;
            if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                && let Ty::Map {
                    value: value_ty, ..
                } = &lty
            {
                // DESIGN-FE-003: a structural `Binary` on Maps is left only in
                // the Map's generated equality function; every other
                // structural comparison is already a call.
                let value_ty = value_ty.as_ref().clone();
                let value_fn = (!avocet_hir::has_primitive_equality(&value_ty))
                    .then(|| avocet_mir::value_eq_glue::eq_function_name(&value_ty));
                let eq_refs = MapEqRefs {
                    map_len: core_refs["avocet_map_len"],
                    iter_begin: core_refs["avocet_map_iter_begin_v1"],
                    iter_next: core_refs["avocet_map_iter_next_v1"],
                    iter_end: core_refs["avocet_map_iter_end_v1"],
                    lookup: core_refs["avocet_map_lookup_borrowed_v1"],
                };
                let str_eq = rt.str_eq;
                let mut value_eq = |builder: &mut FunctionBuilder<'_>,
                                    l: Value,
                                    r: Value|
                 -> Result<Value, String> {
                    match &value_fn {
                        None => Ok(emit_primitive_eq(builder, str_eq, l, r, &value_ty)),
                        Some(name) => calls::emit_call(
                            builder,
                            config,
                            refs,
                            traps,
                            strings,
                            name,
                            &[(l, value_ty.clone()), (r, value_ty.clone())],
                            &Ty::Bool,
                            span,
                        ),
                    }
                };
                let eq = emit_map_eq(builder, eq_refs, lv, rv, &value_ty, &mut value_eq)?;
                Ok(if *op == BinaryOp::Ne {
                    builder.ins().bxor_imm(eq, 1)
                } else {
                    eq
                })
            } else if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                && !avocet_hir::has_primitive_equality(&lty)
                && !matches!(
                    (left, right),
                    (MirOperand::ConstNone, _) | (_, MirOperand::ConstNone)
                )
            {
                // Comparing the words of two boxed values compares their
                // addresses, not their contents (RFC-0019).
                Err(format!(
                    "structural equality of '{lty}' reached native code \
                         without its generated equality function"
                ))
            } else if lty == Ty::Str {
                let function = match op {
                    BinaryOp::Add => rt.str_concat,
                    BinaryOp::Eq | BinaryOp::Ne => rt.str_eq,
                    _ => return Err("unsupported CFG string operator".to_string()),
                };
                let call = builder.ins().call(function, &[lv, rv]);
                let result = builder.inst_results(call)[0];
                Ok(if *op == BinaryOp::Ne {
                    builder.ins().bxor_imm(result, 1)
                } else {
                    result
                })
            } else if lty.is_int()
                && matches!(
                    op,
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
                )
            {
                Ok(emit_checked_integer_binop(
                    builder,
                    rt.trap,
                    rt.riscv64,
                    ret_clif_ty,
                    *op,
                    lv,
                    rv,
                    lty == Ty::U64,
                    trap_plan.arithmetic(inst),
                    trap_plan.division(inst),
                ))
            } else if lty.is_int()
                && matches!(
                    op,
                    BinaryOp::BitAnd
                        | BinaryOp::BitXor
                        | BinaryOp::BitOr
                        | BinaryOp::Shl
                        | BinaryOp::Shr
                )
            {
                Ok(emit_cfg_bitop(builder, *op, lv, rv, &lty))
            } else if lty == Ty::U64
                && matches!(
                    op,
                    BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
                )
            {
                let cmp = builder.ins().icmp(unsigned_order(*op), lv, rv);
                Ok(builder.ins().uextend(types::I64, cmp))
            } else {
                emit_cfg_binop(builder, *op, lv, rv, lty.is_float())
            }
        }
        MirRvalue::Shift {
            op,
            left,
            right,
            left_ty,
            right_ty,
        } => {
            let (lv, _) = places::eval_op(builder, config, refs, bindings, strings, left)?;
            let (rv, _) = places::eval_op(builder, config, refs, bindings, strings, right)?;
            emit_checked_shift(
                builder,
                rt.record_shift_context,
                rt.trap,
                ret_clif_ty,
                rv,
                left_ty,
                right_ty,
                integer_bit_width(left_ty),
                trap_plan.shift(inst),
            );
            Ok(emit_cfg_bitop(builder, *op, lv, rv, left_ty))
        }
        MirRvalue::StrAppendOwned { left, right } => {
            let (left, _) = places::eval_op(builder, config, refs, bindings, strings, left)?;
            let (right, _) = places::eval_op(builder, config, refs, bindings, strings, right)?;
            let call = builder.ins().call(rt.str_append_owned, &[left, right]);
            Ok(builder.inst_results(call)[0])
        }
        _ => unreachable!("non-numeric rvalue routed to emit_numeric_rvalue"),
    }
}

/// Emits `MirRvalue::Lambda` and `std.par.{map, zip_map, reduce}` (including fused dot product).
///
/// This is the only rvalue emitter that accesses [`FusedDotState`].
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_par_rvalue<'a>(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'a>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'a>,
    fused_dot: &mut FusedDotState<'a>,
    traps: &mut TrapTable,
    strings: &mut LocalStringSource<'_>,
    place: &MirPlace,
    rvalue: &MirRvalue,
    span: ByteSpan,
) -> Result<Value, String> {
    let BodyConfig {
        cfg,
        meta,
        ptr_ty,
        ret_clif_ty,
        is_aot,
        ..
    } = *config;
    let rt = &refs.rt;

    match rvalue {
        MirRvalue::Lambda { .. } => {
            if let MirPlace::Temp(tid) = place
                && let Some(&lambda) = fused_dot.par_lambdas_by_span.get(&span)
            {
                fused_dot.par_lambda_temps.insert(tid.0, lambda);
            }
            Ok(builder.ins().iconst(types::I64, 0))
        }
        MirRvalue::Call { callee, args }
            if matches!(
                callee.as_str(),
                "std.par.map" | "std.par.zip_map" | "std.par.reduce"
            ) =>
        {
            let par_name = callee.strip_prefix("std.par.").unwrap();
            let kernel_idx = if par_name == "map" { 1 } else { 2 };
            let Some(MirOperand::Place(MirPlace::Temp(tid))) =
                args.get(kernel_idx).map(|a| &a.operand)
            else {
                return Err("std.par requires an inline lambda temp".into());
            };
            let lambda = *fused_dot
                .par_lambda_temps
                .get(&tid.0)
                .ok_or("missing inline std.par lambda body")?;
            let mut values = Vec::with_capacity(args.len());
            for (idx, arg) in args.iter().enumerate() {
                if idx == kernel_idx {
                    values.push((builder.ins().iconst(types::I64, 0), Ty::Unit));
                } else {
                    values.push(places::eval_op(
                        builder,
                        config,
                        refs,
                        bindings,
                        strings,
                        &arg.operand,
                    )?);
                }
            }
            if par_name == "zip_map"
                && let MirPlace::Temp(dst_tid) = place
                && fused_dot.fused_dot_temps.contains(&dst_tid.0)
            {
                fused_dot.fused_dot_inputs = Some((values[0].0, values[1].0));
                Ok(builder.ins().iconst(types::I64, 0))
            } else if par_name == "reduce"
                && let MirOperand::Place(MirPlace::Temp(z_tid)) = &args[0].operand
                && fused_dot.fused_dot_temps.contains(&z_tid.0)
            {
                let (a_ptr, b_ptr) = fused_dot
                    .fused_dot_inputs
                    .take()
                    .ok_or("fused std.par.reduce without its zip_map")?;
                let call = builder
                    .ins()
                    .call(rt.par_dot_f64, &[a_ptr, b_ptr, values[1].0]);
                let dot = builder.inst_results(call)[0];
                for (value, ty) in fused_dot.fused_dot_drops.drain(..) {
                    places::emit_value_drop(builder, config, refs, value, &ty);
                }
                Ok(dot)
            } else {
                let result_ty = jit_ownership::cfg_place_ty(cfg, meta, place).unwrap_or(Ty::Unit);
                let mut read_outer = |b: &mut FunctionBuilder<'_>, id: usize| {
                    if bindings.locals.contains_key(&id) {
                        Ok(places::read_local(b, bindings, id))
                    } else {
                        Err(format!("unknown outer local #{id} in std.par kernel"))
                    }
                };
                jit_par::emit_std_par_call(
                    builder,
                    meta,
                    &cfg.source,
                    rt,
                    ptr_ty,
                    par_name,
                    &values,
                    lambda,
                    &result_ty,
                    span,
                    ret_clif_ty,
                    traps,
                    is_aot,
                    &mut read_outer,
                )
            }
        }
        _ => unreachable!("non-par rvalue routed to emit_par_rvalue"),
    }
}

/// Emits FFI intrinsic rvalues (`ffi.addr_of*` and `ffi.read_field*`).
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_ffi_rvalue(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    strings: &mut LocalStringSource<'_>,
    place: &MirPlace,
    rvalue: &MirRvalue,
) -> Result<Value, String> {
    let BodyConfig {
        cfg, meta, ptr_ty, ..
    } = *config;

    match rvalue {
        MirRvalue::Call { callee, args }
            if callee == "ffi.addr_of" || callee.starts_with("ffi.addr_of$") =>
        {
            let Some(MirOperand::Place(MirPlace::Local { id, .. })) =
                args.first().map(|a| &a.operand)
            else {
                return Err("'ffi.addr_of' requires a local variable".into());
            };
            Ok(builder
                .ins()
                .stack_addr(ptr_ty, bindings.addr_of_slots[&id.0], 0))
        }
        MirRvalue::Call { callee, args }
            if callee == "ffi.read_field" || callee.starts_with("ffi.read_field$") =>
        {
            let (base, _) =
                places::eval_op(builder, config, refs, bindings, strings, &args[0].operand)?;
            let offset = match args.get(1).map(|a| &a.operand) {
                Some(MirOperand::ConstInt(raw)) => raw
                    .parse::<i32>()
                    .map_err(|e| format!("invalid C field offset '{raw}': {e}"))?,
                _ => {
                    return Err("'ffi.read_field' requires a constant offset".into());
                }
            };
            let field_ty = match callee.strip_prefix("ffi.read_field$") {
                Some("i8") => Ty::I8,
                Some("u8") => Ty::U8,
                Some("i16") => Ty::I16,
                Some("u16") => Ty::U16,
                Some("i32") => Ty::I32,
                Some("u32") => Ty::U32,
                Some("bool") => Ty::Bool,
                _ => jit_ownership::cfg_place_ty(cfg, meta, place).unwrap_or(Ty::I64),
            };
            Ok(jit_ffi::load_c_field(
                builder, ptr_ty, base, offset, &field_ty,
            ))
        }
        _ => unreachable!("non-ffi rvalue routed to emit_ffi_rvalue"),
    }
}

/// Emits `Pool.new` and `Pool.with_capacity` constructor calls using [`DescriptorTarget`].
#[allow(clippy::too_many_arguments)]
fn emit_pool_ctor_rvalue<M: Module>(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    descriptors: &mut DescriptorTarget<'_, M>,
    traps: &mut TrapTable,
    strings: &mut LocalStringSource<'_>,
    place: &MirPlace,
    callee: &str,
    args: &[MirCfgArg],
    span: ByteSpan,
) -> Result<Value, String> {
    let BodyConfig {
        cfg,
        meta,
        ptr_ty,
        ret_clif_ty,
        is_aot,
        ..
    } = *config;
    let (rt, core_refs) = (&refs.rt, &refs.core_refs);

    let dest_ty = match place {
        MirPlace::Local { id, .. } => bindings.locals[&id.0].ty.clone(),
        MirPlace::Temp(id) => bindings.temps[id.0].ty.clone(),
        _ => cfg.return_type.clone(),
    };
    let elem =
        jit_ownership::pool_elem(&dest_ty).ok_or("Pool constructor outside a Pool binding")?;
    // A negative capacity request is treated as "no pre-allocation".
    let cap = match args.first() {
        Some(arg) => {
            let (v, _) = places::eval_op(builder, config, refs, bindings, strings, &arg.operand)?;
            let zero = builder.ins().iconst(types::I64, 0);
            let neg = builder.ins().icmp(IntCC::SignedLessThan, v, zero);
            builder.ins().select(neg, zero, v)
        }
        None => builder.ins().iconst(types::I64, 0),
    };
    let (descriptor, _) = descriptors.map_descriptors.get_or_define(
        descriptors.module,
        descriptors.rt_funcs,
        meta,
        &elem,
        ptr_ty,
    )?;
    let descriptor = descriptors
        .module
        .declare_data_in_func(descriptor, builder.func);
    let descriptor = builder.ins().symbol_value(ptr_ty, descriptor);
    let pool_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let pool_out = builder.ins().stack_addr(ptr_ty, pool_slot, 0);
    let call = builder.ins().call(
        core_refs["avocet_arena_new_v1"],
        &[cap, descriptor, pool_out],
    );
    let status = builder.inst_results(call)[0];
    let (op_name, op_code) = if callee.ends_with(".with_capacity") {
        ("Pool.with_capacity", 3)
    } else {
        ("Pool.new", 2)
    };
    let trap_id = traps.register_pool_identity_exhausted(span, "pool_identity_exhausted", op_name);
    let operand = if is_aot {
        traps.aot_operand(trap_id)
    } else {
        i64::from(trap_id)
    };
    emit_pool_status_check(
        builder,
        rt.record_pool_exhaustion_context,
        rt.trap,
        ret_clif_ty,
        status,
        2,
        op_code,
        operand,
    );
    Ok(builder.ins().stack_load(ptr_ty, pool_slot, 0))
}

/// Emits general `MirRvalue::Call` (receiver CoW, argument evaluation, `mut` spill/reload,
/// `$numeric_clamp:*`, and `calls::emit_call`).
#[allow(clippy::too_many_arguments)]
fn emit_general_call_rvalue<'a>(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'a>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'a>,
    trap_plan: &TrapPlan<'a>,
    traps: &mut TrapTable,
    strings: &mut LocalStringSource<'_>,
    inst: &'a MirInst,
    place: &MirPlace,
    callee: &str,
    args: &[MirCfgArg],
    span: ByteSpan,
) -> Result<Value, String> {
    let BodyConfig {
        cfg,
        meta,
        ret_clif_ty,
        ..
    } = *config;
    let (rt, c_refs) = (&refs.rt, &refs.c_refs);

    let (callee, args) = jit_ownership::native_call_parts(cfg, meta, callee, args);
    if let Some(receiver) = jit_cow::updated_receiver(
        &callee,
        |p| jit_ownership::cfg_place_ty(cfg, meta, p),
        &args,
    ) {
        for step in jit_cow::place_path(receiver) {
            places::emit_make_unique(builder, config, refs, bindings, strings, step)?;
        }
    }
    let mut values = Vec::with_capacity(args.len());
    for arg in &args {
        values.push(places::eval_op(
            builder,
            config,
            refs,
            bindings,
            strings,
            &arg.operand,
        )?);
    }
    // C writes a `mut` list in place; it is not passed by address.
    let spills = if c_refs.contains_key(callee.as_str()) {
        Vec::new()
    } else {
        let addresses = places::mut_arg_addresses(builder, config, refs, bindings, strings, &args)?;
        places::spill_mut_args(builder, config, bindings, &args, &mut values, &addresses)?
    };
    let result_ty = jit_ownership::cfg_place_ty(cfg, meta, place).unwrap_or(Ty::Unit);
    let result = if let Some(ty) = callee
        .strip_prefix("$numeric_clamp:")
        .and_then(Ty::from_primitive_name)
    {
        let [(x, _), (lo, _), (hi, _)] = values.as_slice() else {
            return Err("numeric clamp requires three operands".into());
        };
        emit_checked_clamp(
            builder,
            rt.record_clamp_context,
            rt.trap,
            ret_clif_ty,
            *x,
            *lo,
            *hi,
            &ty,
            args.get(1).zip(args.get(2)).is_some_and(|(lo, hi)| {
                clamp_bounds_are_proven_valid(&ty, &lo.operand, &hi.operand)
            }),
            trap_plan.clamp(inst),
        )
    } else {
        calls::emit_call(
            builder, config, refs, traps, strings, &callee, &values, &result_ty, span,
        )?
    };
    places::reload_mut_args(builder, &spills);
    Ok(result)
}

/// Emits FBIP reuse rvalues (`DropReuse` and `AllocAt`).
#[allow(clippy::too_many_arguments)]
fn emit_reuse_rvalue(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    strings: &mut LocalStringSource<'_>,
    place: &MirPlace,
    rvalue: &MirRvalue,
) -> Result<Value, String> {
    let BodyConfig {
        cfg,
        meta,
        ptr_ty,
        is_aot,
        ..
    } = *config;
    let rt = &refs.rt;

    match rvalue {
        MirRvalue::DropReuse {
            place: old_p,
            type_name,
        } => {
            let (old_ptr, old_ty) =
                places::eval_place(builder, config, refs, bindings, strings, old_p)?;
            let heap_fields = reuse_released_fields(cfg, meta, place, type_name);
            let token = if is_aot {
                // Inline RFC-0001 §4.1 Perceus uniqueness check:
                // `*(old_ptr - 8) == 0` iff `rc == 0 && kind == ThreadLocal && !pinned`.
                let fast_bb = builder.create_block();
                let slow_bb = builder.create_block();
                let merge_bb = builder.create_block();
                builder.append_block_param(merge_bb, types::I64);

                let hdr = builder.ins().load(types::I64, MemFlags::new(), old_ptr, -8);
                let zero = builder.ins().iconst(types::I64, 0);
                let is_unique = builder.ins().icmp(IntCC::Equal, hdr, zero);
                builder.ins().brif(is_unique, fast_bb, &[], slow_bb, &[]);

                builder.switch_to_block(fast_bb);
                builder.ins().jump(merge_bb, &[old_ptr]);

                builder.switch_to_block(slow_bb);
                let slow_tok = emit_drop_reuse(builder, rt, meta, old_ptr, &old_ty)?;
                builder.ins().jump(merge_bb, &[slow_tok]);

                builder.switch_to_block(merge_bb);
                builder.block_params(merge_bb)[0]
            } else {
                emit_drop_reuse(builder, rt, meta, old_ptr, &old_ty)?
            };
            if !heap_fields.is_empty() {
                let release_bb = builder.create_block();
                let done_bb = builder.create_block();
                builder.ins().brif(token, release_bb, &[], done_bb, &[]);
                builder.switch_to_block(release_bb);
                for (index, ty) in &heap_fields {
                    let offset = meta.record_offset(&old_ty, *index)?;
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), token, offset);
                    places::emit_value_drop(builder, config, refs, child, ty);
                }
                builder.ins().jump(done_bb, &[]);
                builder.switch_to_block(done_bb);
            }
            Ok(token)
        }
        MirRvalue::AllocAt {
            token,
            type_name,
            fields,
            ..
        } => {
            let record_ty =
                jit_ownership::cfg_place_ty(cfg, meta, place).unwrap_or_else(|| Ty::Named {
                    name: type_name.clone(),
                    args: Vec::new(),
                });
            let ptr = match token {
                Some(tok_op) if is_aot => {
                    // On `fbip.fast` in AOT mode, `tok_op` is already verified non-null and
                    // unique — reuse memory in-place with 0 calls!
                    places::eval_op(builder, config, refs, bindings, strings, tok_op)?.0
                }
                Some(tok_op) => {
                    let tok_v =
                        places::eval_op(builder, config, refs, bindings, strings, tok_op)?.0;
                    let sz = meta.record_size(&record_ty)? as i64;
                    let sz_v = builder.ins().iconst(types::I64, sz);
                    let al_v = builder.ins().iconst(types::I64, 8);
                    let call = builder.ins().call(rt.alloc_at, &[tok_v, sz_v, al_v]);
                    builder.inst_results(call)[0]
                }
                None => {
                    let tok_v = builder.ins().iconst(types::I64, 0);
                    let sz = meta.record_size(&record_ty)? as i64;
                    let sz_v = builder.ins().iconst(types::I64, sz);
                    let al_v = builder.ins().iconst(types::I64, 8);
                    let call = builder.ins().call(rt.alloc_at, &[tok_v, sz_v, al_v]);
                    builder.inst_results(call)[0]
                }
            };
            // In `fbip.fast`, `fields` contains ONLY changed fields (preserved fields stay
            // untouched in-place!). In `fbip.cow`, `fields` has all fields. Every operand is read
            // before any store: on `fbip.fast` an operand may read a field of the record being
            // overwritten.
            let mut values = Vec::with_capacity(fields.len());
            for (fname, fop) in fields {
                let fval = if matches!(fop, MirOperand::ConstNone) {
                    let (_, field_ty) = meta
                        .record_slot(&record_ty, fname)
                        .ok_or_else(|| format!("unknown field '{type_name}.{fname}'"))?;
                    zero_value(builder, clif_val_ty(&field_ty))
                } else {
                    places::eval_op(builder, config, refs, bindings, strings, fop)?.0
                };
                values.push((fname, fval));
            }
            for (fname, fval) in values {
                let (offset, field_ty) = meta
                    .record_slot(&record_ty, fname)
                    .ok_or_else(|| format!("no layout for field '{type_name}.{fname}'"))?;
                store_layout_value(builder, fval, ptr, offset as i32, &field_ty);
            }
            Ok(ptr)
        }
        _ => unreachable!("non-reuse rvalue routed to emit_reuse_rvalue"),
    }
}

/// Emits aggregate construction and string interpolation rvalues: `StructInit`/`StackStructInit`,
/// `TupleInit`, `MapInit` (using [`DescriptorTarget`]), `ListInit`/`StackListInit`, and
/// `StringInterp`.
#[allow(clippy::too_many_arguments)]
fn emit_aggregate_rvalue<M: Module>(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    descriptors: &mut DescriptorTarget<'_, M>,
    strings: &mut LocalStringSource<'_>,
    place: &MirPlace,
    rvalue: &MirRvalue,
) -> Result<Value, String> {
    let BodyConfig {
        cfg, meta, ptr_ty, ..
    } = *config;
    let (rt, core_refs) = (&refs.rt, &refs.core_refs);

    match rvalue {
        // A struct variant owns its field values, stored in declaration order after the tag like
        // a tuple variant's payload.
        MirRvalue::StructInit {
            type_name, fields, ..
        } if jit_ownership::struct_variant(meta, type_name).is_some() => {
            let (tag, _, slots) =
                jit_ownership::struct_variant(meta, type_name).ok_or("unknown struct variant")?;
            let layout = jit_ownership::cfg_place_ty(cfg, meta, place)
                .and_then(|ty| meta.variant_box(&ty, tag as usize))
                .ok_or_else(|| format!("no box layout for '{type_name}'"))?;
            let mut payloads = Vec::with_capacity(slots.len());
            for slot in slots {
                let (_, op) = fields
                    .iter()
                    .find(|(field, _)| *field == slot.name)
                    .ok_or_else(|| format!("missing field '{type_name}.{}'", slot.name))?;
                let (value, _) = places::eval_op(builder, config, refs, bindings, strings, op)?;
                payloads.push(value);
            }
            Ok(emit_enum_box_new(builder, rt, &layout, tag, &payloads))
        }
        MirRvalue::StructInit {
            type_name, fields, ..
        }
        | MirRvalue::StackStructInit {
            type_name, fields, ..
        } => {
            let record_ty =
                jit_ownership::cfg_place_ty(cfg, meta, place).unwrap_or_else(|| Ty::Named {
                    name: type_name.clone(),
                    args: Vec::new(),
                });
            let sz = meta.record_size(&record_ty)?;
            let ptr = if matches!(rvalue, MirRvalue::StackStructInit { .. }) {
                stack_object(builder, ptr_ty, sz)
            } else {
                let sz_v = builder.ins().iconst(types::I64, sz as i64);
                let al_v = builder.ins().iconst(types::I64, 8);
                let call = builder.ins().call(rt.alloc, &[sz_v, al_v]);
                builder.inst_results(call)[0]
            };
            for (fname, fop) in fields {
                let fval = if matches!(fop, MirOperand::ConstNone) {
                    let (_, field_ty) = meta
                        .record_slot(&record_ty, fname)
                        .ok_or_else(|| format!("unknown field '{type_name}.{fname}'"))?;
                    zero_value(builder, clif_val_ty(&field_ty))
                } else {
                    places::eval_op(builder, config, refs, bindings, strings, fop)?.0
                };
                let (offset, field_ty) = meta
                    .record_slot(&record_ty, fname)
                    .ok_or_else(|| format!("no layout for field '{type_name}.{fname}'"))?;
                store_layout_value(builder, fval, ptr, offset as i32, &field_ty);
            }
            Ok(ptr)
        }
        MirRvalue::TupleInit(items) => {
            let tuple_ty = jit_ownership::cfg_place_ty(cfg, meta, place).ok_or("untyped tuple")?;
            let elem_tys = match &tuple_ty {
                Ty::Tuple(elems) => elems.clone(),
                _ => return Err("invalid tuple type".into()),
            };
            let tuple_size = meta.record_size(&tuple_ty)?;
            let sz_v = builder.ins().iconst(types::I64, tuple_size as i64);
            let al_v = builder.ins().iconst(types::I64, 8);
            let call = builder.ins().call(rt.alloc, &[sz_v, al_v]);
            let ptr = builder.inst_results(call)[0];
            for (i, operand) in items.iter().enumerate() {
                let (value, _) =
                    places::eval_op(builder, config, refs, bindings, strings, operand)?;
                let offset = meta.record_offset(&tuple_ty, i)?;
                let elem_ty = elem_tys.get(i).unwrap_or(&Ty::I64);
                store_layout_value(builder, value, ptr, offset, elem_ty);
            }
            Ok(ptr)
        }
        MirRvalue::MapInit(entries) => {
            let Ty::Map { key, value } =
                jit_ownership::cfg_place_ty(cfg, meta, place).ok_or("untyped map")?
            else {
                return Err("invalid map type".into());
            };
            let key = jit_values::map_key_kind(&key).ok_or("unsupported map key type")?;
            let key_kind = builder.ins().iconst(types::I32, key as i64);
            let (desc_data_id, _plan) = descriptors.map_descriptors.get_or_define(
                descriptors.module,
                descriptors.rt_funcs,
                meta,
                &value,
                ptr_ty,
            )?;
            let desc_gv = descriptors
                .module
                .declare_data_in_func(desc_data_id, builder.func);
            let descriptor = builder.ins().symbol_value(ptr_ty, desc_gv);
            let map_slot = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                8,
                3,
            ));
            let map_out = builder.ins().stack_addr(ptr_ty, map_slot, 0);
            let null_map = builder.ins().iconst(ptr_ty, 0);
            builder.ins().stack_store(null_map, map_slot, 0);
            let new_call = builder.ins().call(
                core_refs["avocet_map_new_v1"],
                &[key_kind, descriptor, map_out],
            );
            let new_status = builder.inst_results(new_call)[0];
            let new_ok = builder.ins().icmp_imm(IntCC::Equal, new_status, 0);
            let map_created = builder.create_block();
            let new_failed = builder.create_block();
            builder
                .ins()
                .brif(new_ok, map_created, &[], new_failed, &[]);
            builder.switch_to_block(new_failed);
            let trap_id = builder.ins().iconst(
                types::I64,
                avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
            );
            builder.ins().call(rt.trap, &[trap_id]);
            builder.ins().jump(map_created, &[]);
            builder.switch_to_block(map_created);
            let map = builder.ins().stack_load(ptr_ty, map_slot, 0);
            for (key, entry) in entries {
                let (key, _) = places::eval_op(builder, config, refs, bindings, strings, key)?;
                let word = if matches!(entry, MirOperand::ConstNone) {
                    zero_value(builder, clif_val_ty(&value))
                } else {
                    places::eval_op(builder, config, refs, bindings, strings, entry)?.0
                };
                emit_map_insert_owned(
                    builder, rt, core_refs, meta, map, key, word, &value, ptr_ty,
                )?;
            }
            Ok(map)
        }
        MirRvalue::ListInit(items) | MirRvalue::StackListInit(items) => {
            let len = builder.ins().iconst(types::I64, items.len() as i64);
            let list_ty = jit_ownership::cfg_place_ty(cfg, meta, place).ok_or("untyped list")?;
            let Ty::List(elem_ty) = list_ty else {
                return Err("invalid list type".into());
            };
            let stride = list_element_stride(&elem_ty, meta.structs);
            let stride_v = builder.ins().iconst(types::I64, stride as i64);
            // `StackListInit` is stack-backed for every inline element layout. Falling back to a
            // heap list for a multiword stride would violate MIR's stack lifetime and omit its
            // Perceus drop.
            let stack = matches!(rvalue, MirRvalue::StackListInit(_));
            let (list, data) = if stack {
                let data_offset = 40;
                let list = stack_object(builder, ptr_ty, data_offset + items.len() * stride);
                let data = builder.ins().iadd_imm(list, data_offset as i64);
                let zero = builder.ins().iconst(types::I64, 0);
                for (offset, value) in [(0, len), (8, len), (16, data), (24, zero), (32, stride_v)]
                {
                    builder.ins().store(MemFlags::new(), value, list, offset);
                }
                (list, data)
            } else {
                let call = builder
                    .ins()
                    .call(rt.par_alloc_list_layout, &[len, stride_v]);
                let list = builder.inst_results(call)[0];
                let data = builder.ins().load(ptr_ty, MemFlags::new(), list, 16);
                (list, data)
            };
            for (i, operand) in items.iter().enumerate() {
                let value = if matches!(operand, MirOperand::ConstNone) {
                    zero_value(builder, clif_val_ty(&elem_ty))
                } else {
                    places::eval_op(builder, config, refs, bindings, strings, operand)?.0
                };
                let value = if builder.func.dfg.value_type(value) == types::F32 {
                    float_to_word(builder, value)
                } else {
                    value
                };
                if stride < 8 {
                    let addr = builder.ins().iadd_imm(data, (i * stride) as i64);
                    store_elem_word(builder, value, addr, stride);
                } else {
                    builder
                        .ins()
                        .store(MemFlags::new(), value, data, (i * stride) as i32);
                }
            }
            Ok(list)
        }
        MirRvalue::StringInterp {
            parts,
            has_format_spec: false,
        } => {
            let mut result = builder.ins().iconst(ptr_ty, 0);
            for part in parts {
                let (value, ty) = places::eval_op(builder, config, refs, bindings, strings, part)?;
                // The tree translator formats an `f32` through its `f64` value.
                let value = if ty == Ty::F32 {
                    builder.ins().fpromote(types::F64, value)
                } else {
                    value
                };
                // A sized integer element (`bytes[0]` of a `[u8]`) prints as its i64 value.
                let value = if ty.is_int()
                    && ty != Ty::U64
                    && builder.func.dfg.value_type(value) != types::I64
                {
                    if matches!(ty, Ty::I8 | Ty::I16 | Ty::I32) {
                        builder.ins().sextend(types::I64, value)
                    } else {
                        builder.ins().uextend(types::I64, value)
                    }
                } else {
                    value
                };
                let conversion = match ty {
                    Ty::Str => None,
                    ty if ty.is_int() && ty != Ty::U64 => Some(rt.str_from_i64),
                    Ty::F64 | Ty::F32 => Some(rt.str_from_f64),
                    Ty::Bool => Some(rt.str_from_bool),
                    _ => {
                        return Err("unsupported CFG interpolation type".to_string());
                    }
                };
                let text = if let Some(conversion) = conversion {
                    let call = builder.ins().call(conversion, &[value]);
                    builder.inst_results(call)[0]
                } else {
                    value
                };
                let call = builder.ins().call(rt.str_concat, &[result, text]);
                let next = builder.inst_results(call)[0];
                builder.ins().call(rt.str_drop, &[result]);
                if conversion.is_some() {
                    builder.ins().call(rt.str_drop, &[text]);
                }
                result = next;
            }
            Ok(result)
        }
        _ => unreachable!("non-aggregate rvalue routed to emit_aggregate_rvalue"),
    }
}
