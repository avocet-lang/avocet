//! Basic block loop, AOT `DropReuse`+`SwitchReuse` fusion, non-assign instruction lowering,
//! assignment target storage, and terminator emission for native CFG lowering.

use avocet_hir::Ty;
use avocet_mir::{
    BasicBlock, BlockId, ContractCheckKind, MirInst, MirOperand, MirPlace, MirRvalue, MirTerminator,
};
use avocet_parser::{AssignOp, BinaryOp};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, MemFlags, StackSlotData, StackSlotKind, Value, types};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::Module;

use crate::checked_ops::{
    emit_cfg_bitop, emit_checked_shift, emit_invariant_condition, emit_native_narrow_check,
    emit_native_numeric_cast, integer_bit_width,
};
use crate::map_ops::emit_map_insert_owned;
use crate::runtime::TrapTable;
use crate::strings::LocalStringSource;
use crate::support::{cow as jit_cow, ownership as jit_ownership, task as jit_task};
use crate::value_ops::{
    float_to_word, list_element_stride, load_layout_value, store_layout_value, zero_value,
};

use super::fbip::{emit_drop_reuse, reuse_released_fields};
use super::state::{BodyBindings, BodyConfig, BodyRefs, DescriptorTarget, FusedDotState, TrapPlan};
use super::{calls, places, rvalues};

/// Fused AOT `tok = DropReuse(old_p)` + `SwitchReuse(tok, reuse_bb, cow_bb)` pattern.
pub(super) struct FusedReuse<'a> {
    pub(super) tok_place: &'a MirPlace,
    pub(super) old_p: &'a MirPlace,
    pub(super) reuse_bb: BlockId,
    pub(super) cow_bb: BlockId,
}

/// Detects whether the tail of `bb` can be fused in AOT mode into a single header uniqueness
/// check (`*(old_ptr - 8) == 0 -> reuse_bb`) with the CoW branch marked cold.
pub(super) fn detect_fused_reuse<'a>(
    config: &BodyConfig<'a>,
    bb: &'a BasicBlock,
) -> Option<FusedReuse<'a>> {
    if !config.is_aot {
        return None;
    }
    let (
        Some(MirInst::Assign {
            place: tok_place,
            rvalue:
                MirRvalue::DropReuse {
                    place: old_p,
                    type_name,
                },
            ..
        }),
        MirTerminator::SwitchReuse {
            token: MirOperand::Place(sw_place),
            reuse_bb,
            cow_bb,
        },
    ) = (bb.insts.last(), &bb.terminator)
    else {
        return None;
    };
    // A reused record releases the heap fields it does not keep, which the unfused `DropReuse`
    // emission does.
    if sw_place == tok_place
        && reuse_released_fields(config.cfg, config.meta, tok_place, type_name).is_empty()
    {
        Some(FusedReuse {
            tok_place,
            old_p,
            reuse_bb: *reuse_bb,
            cow_bb: *cow_bb,
        })
    } else {
        None
    }
}

/// Emits one basic block: instructions (`MirInst::Assign` via [`rvalues::emit_rvalue`] +
/// [`store_assign_place`] and non-assign instructions via [`emit_non_assign_inst`]), optional AOT
/// fused reuse trampoline, and block terminator.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_block<'a, M: Module>(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'a>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'a>,
    trap_plan: &TrapPlan<'a>,
    fused_dot: &mut FusedDotState<'a>,
    descriptors: &mut DescriptorTarget<'_, M>,
    traps: &mut TrapTable,
    strings: &mut LocalStringSource<'_>,
    bb_idx: usize,
    bb: &'a BasicBlock,
) -> Result<(), String> {
    if bb_idx > 0 {
        builder.switch_to_block(bindings.blocks[bb_idx]);
    }
    let fused_reuse = detect_fused_reuse(config, bb);
    let inst_limit = if fused_reuse.is_some() {
        bb.insts.len() - 1
    } else {
        bb.insts.len()
    };
    for inst in &bb.insts[..inst_limit] {
        if let MirInst::Assign {
            place,
            rvalue,
            span,
        } = inst
        {
            let val = rvalues::emit_rvalue(
                builder,
                config,
                refs,
                bindings,
                trap_plan,
                fused_dot,
                descriptors,
                traps,
                strings,
                inst,
                place,
                rvalue,
                *span,
            )?;
            store_assign_place(builder, config, refs, bindings, strings, place, val)?;
        } else {
            emit_non_assign_inst(
                builder, config, refs, bindings, trap_plan, fused_dot, traps, strings, inst,
            )?;
        }
    }

    if let Some(reuse) = fused_reuse {
        return emit_fused_reuse(builder, config, refs, bindings, strings, reuse);
    }

    emit_terminator(builder, config, refs, bindings, strings, &bb.terminator)
}

/// Emits any non-`MirInst::Assign` MIR instruction.
#[allow(clippy::too_many_arguments)]
fn emit_non_assign_inst<'a>(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'a>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'a>,
    trap_plan: &TrapPlan<'a>,
    fused_dot: &mut FusedDotState<'a>,
    traps: &mut TrapTable,
    strings: &mut LocalStringSource<'_>,
    inst: &'a MirInst,
) -> Result<(), String> {
    let BodyConfig {
        cfg,
        meta,
        ptr_ty,
        ret_clif_ty,
        is_aot,
        bounds_id,
        ..
    } = *config;
    let (rt, core_refs, c_refs) = (&refs.rt, &refs.core_refs, &refs.c_refs);

    match inst {
        MirInst::ContractCheck {
            kind:
                ContractCheckKind::Assert | ContractCheckKind::Requires | ContractCheckKind::Ensures,
            operand: Some(condition),
            ..
        } => {
            let (cond, _) = places::eval_op(builder, config, refs, bindings, strings, condition)?;
            let operand = trap_plan.assert_trap(inst);
            let pass = builder.create_block();
            let fail = builder.create_block();
            builder.set_cold_block(fail);
            builder.ins().brif(cond, pass, &[], fail, &[]);
            builder.switch_to_block(fail);
            let id = builder.ins().iconst(types::I64, operand);
            builder.ins().call(rt.trap, &[id]);
            let zero = zero_value(builder, ret_clif_ty);
            builder.ins().return_(&[zero]);
            builder.switch_to_block(pass);
        }
        MirInst::ContractCheck {
            target: Some(target),
            operand: record,
            ..
        } if let Some((operand, def, inv)) = trap_plan.invariant(inst) => {
            // `field_assign` checks name the changed record; `construct` checks the
            // temp the struct literal built.
            let ptr = if let Some(MirOperand::Place(record)) = record {
                places::eval_place(builder, config, refs, bindings, strings, record)?.0
            } else {
                let temp: usize = target
                    .strip_prefix("_t")
                    .and_then(|n| n.parse().ok())
                    .ok_or_else(|| format!("invariant target '{target}' is not a temp"))?;
                builder.use_var(bindings.temp_vars[&temp].0)
            };
            let record_ty = Ty::Named {
                name: def.name.clone(),
                args: Vec::new(),
            };
            let fields: Vec<(Value, Ty)> = def
                .fields
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let offset = meta.record_offset(&record_ty, i)?;
                    let value = load_layout_value(builder, ptr, offset, &f.ty);
                    Ok((value, f.ty.clone()))
                })
                .collect::<Result<_, String>>()?;
            let (cond, _) = emit_invariant_condition(
                builder,
                &inv.condition,
                &fields,
                rt,
                strings,
                ptr_ty,
                ret_clif_ty,
                traps,
                is_aot,
            )?;
            let pass = builder.create_block();
            let fail = builder.create_block();
            builder.set_cold_block(fail);
            builder.ins().brif(cond, pass, &[], fail, &[]);
            builder.switch_to_block(fail);
            let id = builder.ins().iconst(types::I64, operand);
            builder.ins().call(rt.trap, &[id]);
            let zero = zero_value(builder, ret_clif_ty);
            builder.ins().return_(&[zero]);
            builder.switch_to_block(pass);
        }
        MirInst::StorageLive { .. }
        | MirInst::StorageDead { .. }
        | MirInst::ContractCheck { .. }
        | MirInst::DeferCleanup { .. } => {}
        MirInst::Dup { place, .. } => {
            let (val, _) = places::eval_place(builder, config, refs, bindings, strings, place)?;
            builder.ins().call(rt.dup, &[val]);
        }
        MirInst::Drop { place, ty } => {
            if let MirPlace::Temp(tid) = place
                && fused_dot.par_lambda_temps.contains_key(&tid.0)
            {
                return Ok(());
            }
            let (val, _) = places::eval_place(builder, config, refs, bindings, strings, place)?;
            if fused_dot.fused_dot_inputs.is_some() {
                fused_dot.fused_dot_drops.push((val, ty.clone()));
            } else {
                places::emit_value_drop(builder, config, refs, val, ty);
            }
        }
        MirInst::MakeUnique { place, .. } => {
            places::emit_make_unique(builder, config, refs, bindings, strings, place)?;
        }
        MirInst::ListMove {
            dst,
            dst_index,
            src,
            src_index,
            site,
            ..
        } => {
            let (dst_list, _) = places::eval_place(builder, config, refs, bindings, strings, dst)?;
            let (src_list, _) = places::eval_place(builder, config, refs, bindings, strings, src)?;
            let (dst_idx, _) =
                places::eval_op(builder, config, refs, bindings, strings, dst_index)?;
            let (src_idx, _) =
                places::eval_op(builder, config, refs, bindings, strings, src_index)?;
            for (list, index) in [(dst_list, dst_idx), (src_list, src_idx)] {
                let len_ptr = builder
                    .ins()
                    .iadd_imm(list, avocet_rt::AVOCET_LIST_LEN_OFFSET as i64);
                let len = builder.ins().load(types::I64, MemFlags::new(), len_ptr, 0);
                let valid = builder.ins().icmp(IntCC::UnsignedLessThan, index, len);
                let pass = builder.create_block();
                let fail = builder.create_block();
                builder.set_cold_block(fail);
                builder.ins().brif(valid, pass, &[], fail, &[]);
                builder.switch_to_block(fail);
                let line = builder.ins().iconst(types::I32, i64::from(site.0));
                let col = builder.ins().iconst(types::I32, i64::from(site.1));
                builder.ins().call(rt.list_bounds, &[index, len, line, col]);
                if let Some(id) = bounds_id {
                    let id = builder.ins().iconst(types::I64, i64::from(id));
                    builder.ins().call(rt.trap, &[id]);
                }
                let zero = zero_value(builder, ret_clif_ty);
                builder.ins().return_(&[zero]);
                builder.switch_to_block(pass);
            }
            let src_data_field = builder
                .ins()
                .iadd_imm(src_list, avocet_rt::AVOCET_LIST_DATA_OFFSET as i64);
            let src_data = builder
                .ins()
                .load(ptr_ty, MemFlags::new(), src_data_field, 0);
            let src_off = builder.ins().imul_imm(src_idx, 8);
            let src_addr = builder.ins().iadd(src_data, src_off);
            let word = builder.ins().load(types::I64, MemFlags::new(), src_addr, 0);
            let dst_data_field = builder
                .ins()
                .iadd_imm(dst_list, avocet_rt::AVOCET_LIST_DATA_OFFSET as i64);
            let dst_data = builder
                .ins()
                .load(ptr_ty, MemFlags::new(), dst_data_field, 0);
            let dst_off = builder.ins().imul_imm(dst_idx, 8);
            let dst_addr = builder.ins().iadd(dst_data, dst_off);
            builder.ins().store(MemFlags::new(), word, dst_addr, 0);
        }
        MirInst::CompoundAssign {
            place:
                MirPlace::Field {
                    base: field_base,
                    field,
                },
            op,
            operand,
            ..
        } => {
            let (base_ptr, base_ty) =
                places::eval_place(builder, config, refs, bindings, strings, field_base)?;
            let (field_offset, fty) = meta
                .record_slot(&base_ty, field)
                .ok_or_else(|| format!("unknown field '{field}' of {base_ty}"))?;
            let offset = field_offset as i32;
            let lhs = load_layout_value(builder, base_ptr, offset, &fty);
            let (rhs, _) = places::eval_op(builder, config, refs, bindings, strings, operand)?;
            if matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign) {
                let MirInst::CompoundAssign {
                    operand_ty,
                    place_ty,
                    ..
                } = inst
                else {
                    unreachable!()
                };
                emit_checked_shift(
                    builder,
                    rt.record_shift_context,
                    rt.trap,
                    ret_clif_ty,
                    rhs,
                    place_ty,
                    operand_ty,
                    integer_bit_width(place_ty),
                    trap_plan.shift(inst),
                );
            }
            let mut result = if matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign) {
                let MirInst::CompoundAssign { place_ty, .. } = inst else {
                    unreachable!()
                };
                emit_cfg_bitop(
                    builder,
                    if *op == AssignOp::ShlAssign {
                        BinaryOp::Shl
                    } else {
                        BinaryOp::Shr
                    },
                    lhs,
                    rhs,
                    place_ty,
                )
            } else {
                places::emit_compound(builder, config, refs, trap_plan, inst, *op, lhs, rhs, &fty)?
            };
            if let Some(check) = trap_plan.narrow(inst) {
                emit_native_narrow_check(builder, rt.trap, ret_clif_ty, result, check);
            }
            if matches!(base_ty, Ty::Tuple(_)) {
                result = float_to_word(builder, result);
                builder
                    .ins()
                    .store(MemFlags::new(), result, base_ptr, offset);
            } else {
                // A narrow field is stored at its own width.
                store_layout_value(builder, result, base_ptr, offset, &fty);
            }
        }
        MirInst::CompoundAssign {
            place: place @ MirPlace::Index { base, index, .. },
            op,
            operand,
            ..
        } => {
            let (lhs, elem_ty) =
                places::eval_place(builder, config, refs, bindings, strings, place)?;
            let (rhs, _) = places::eval_op(builder, config, refs, bindings, strings, operand)?;
            if matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign) {
                let MirInst::CompoundAssign {
                    operand_ty,
                    place_ty,
                    ..
                } = inst
                else {
                    unreachable!()
                };
                emit_checked_shift(
                    builder,
                    rt.record_shift_context,
                    rt.trap,
                    ret_clif_ty,
                    rhs,
                    place_ty,
                    operand_ty,
                    integer_bit_width(place_ty),
                    trap_plan.shift(inst),
                );
            }
            let result = if matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign) {
                let MirInst::CompoundAssign { place_ty, .. } = inst else {
                    unreachable!()
                };
                emit_cfg_bitop(
                    builder,
                    if *op == AssignOp::ShlAssign {
                        BinaryOp::Shl
                    } else {
                        BinaryOp::Shr
                    },
                    lhs,
                    rhs,
                    place_ty,
                )
            } else {
                places::emit_compound(
                    builder, config, refs, trap_plan, inst, *op, lhs, rhs, &elem_ty,
                )?
            };
            if let Some(check) = trap_plan.narrow(inst) {
                emit_native_narrow_check(builder, rt.trap, ret_clif_ty, result, check);
            }
            let (list, _) = places::eval_place(builder, config, refs, bindings, strings, base)?;
            let (index, _) = places::eval_op(builder, config, refs, bindings, strings, index)?;
            let bits = float_to_word(builder, result);
            builder.ins().call(rt.list_set, &[list, index, bits]);
        }
        MirInst::CompoundAssign {
            place, op, operand, ..
        } => {
            let (lhs, dst_ty) = match place {
                MirPlace::Local { id, .. } => (
                    places::read_local(builder, bindings, id.0),
                    &bindings.local_vars[&id.0].2,
                ),
                MirPlace::Temp(tid) => {
                    let (var, _, ref ty) = bindings.temp_vars[&tid.0];
                    (builder.use_var(var), ty)
                }
                _ => {
                    return Err("unsupported CFG compound assignment target".to_string());
                }
            };
            let (rhs, _) = places::eval_op(builder, config, refs, bindings, strings, operand)?;
            if matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign) {
                let MirInst::CompoundAssign {
                    operand_ty,
                    place_ty,
                    ..
                } = inst
                else {
                    unreachable!()
                };
                emit_checked_shift(
                    builder,
                    rt.record_shift_context,
                    rt.trap,
                    ret_clif_ty,
                    rhs,
                    place_ty,
                    operand_ty,
                    integer_bit_width(place_ty),
                    trap_plan.shift(inst),
                );
            }
            let result = if matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign) {
                let MirInst::CompoundAssign { place_ty, .. } = inst else {
                    unreachable!()
                };
                emit_cfg_bitop(
                    builder,
                    if *op == AssignOp::ShlAssign {
                        BinaryOp::Shl
                    } else {
                        BinaryOp::Shr
                    },
                    lhs,
                    rhs,
                    place_ty,
                )
            } else {
                places::emit_compound(
                    builder, config, refs, trap_plan, inst, *op, lhs, rhs, dst_ty,
                )?
            };
            if let Some(check) = trap_plan.narrow(inst) {
                emit_native_narrow_check(builder, rt.trap, ret_clif_ty, result, check);
            }
            match place {
                MirPlace::Local { id, .. } => {
                    places::write_local(builder, bindings, id.0, result);
                }
                MirPlace::Temp(tid) => {
                    builder.def_var(bindings.temp_vars[&tid.0].0, result);
                }
                _ => unreachable!(),
            }
        }
        // RFC-0004 rule 1: the native C call pins its list arguments itself, after
        // the `make_unique` of a `mut` list that follows `ffi_pin` in the CFG.
        MirInst::FfiPin { .. } | MirInst::FfiUnpin { .. } => {}
        MirInst::PromoteAtomic { place, ty, .. } => {
            let (val, _) = places::eval_place(builder, config, refs, bindings, strings, place)?;
            jit_task::promote_capture(
                meta,
                builder,
                val,
                ty,
                rt.promote_atomic,
                core_refs["avocet_promote_list"],
                ptr_ty,
            );
        }
        MirInst::Eval {
            rvalue: MirRvalue::NumericConvert { target, operand },
            ..
        } => {
            let (v, from) = places::eval_op(builder, config, refs, bindings, strings, operand)?;
            let trap_operand = trap_plan.narrow(inst).map(|(operand, _, _)| operand);
            let _ = emit_native_numeric_cast(
                builder,
                rt.trap,
                ret_clif_ty,
                v,
                &from,
                target,
                trap_operand,
            );
        }
        MirInst::Eval {
            rvalue: MirRvalue::Call { callee, args },
            span,
        } => {
            if let Some(async_state) = &bindings.async_state
                && let Some((state, resume)) = async_state.resume_site(inst)
            {
                let frame = async_state.frame;
                let (delay, _) =
                    places::eval_op(builder, config, refs, bindings, strings, &args[0].operand)?;
                for &(var, _, offset) in &async_state.frame_vars {
                    let value = builder.use_var(var);
                    builder.ins().store(MemFlags::new(), value, frame, offset);
                }
                let state = builder.ins().iconst(types::I64, state);
                builder.ins().store(
                    MemFlags::new(),
                    state,
                    frame,
                    async_state.frame_layout.state,
                );
                let suspend = builder.create_block();
                let positive = builder.ins().icmp_imm(IntCC::SignedGreaterThan, delay, 0);
                builder.ins().brif(positive, suspend, &[], resume, &[]);
                builder.switch_to_block(suspend);
                builder.ins().return_(&[delay]);
                builder.switch_to_block(resume);
                places::reload_frame(builder, async_state);
                return Ok(());
            }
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
                let addresses =
                    places::mut_arg_addresses(builder, config, refs, bindings, strings, &args)?;
                places::spill_mut_args(builder, config, bindings, &args, &mut values, &addresses)?
            };
            calls::emit_call(
                builder,
                config,
                refs,
                traps,
                strings,
                &callee,
                &values,
                &Ty::Unit,
                *span,
            )?;
            places::reload_mut_args(builder, &spills);
        }
        other => return Err(format!("unsupported FBIP CFG inst: {other}")),
    }
    Ok(())
}

/// Stores the evaluated value of a `MirInst::Assign` into its destination place, releasing any
/// displaced heap value where required.
pub(super) fn store_assign_place(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    strings: &mut LocalStringSource<'_>,
    place: &MirPlace,
    val: Value,
) -> Result<(), String> {
    let BodyConfig {
        meta,
        ptr_ty,
        ret_clif_ty,
        bounds_id,
        ..
    } = *config;
    let (rt, core_refs) = (&refs.rt, &refs.core_refs);

    match place {
        MirPlace::Local { id, .. } => {
            let displaced = bindings.mut_heap_param_ids.contains(&id.0).then(|| {
                (
                    places::read_local(builder, bindings, id.0),
                    bindings.local_vars[&id.0].2.clone(),
                )
            });
            places::write_local(builder, bindings, id.0, val);
            if let Some((old, ty)) = displaced {
                places::emit_value_drop(builder, config, refs, old, &ty);
            }
        }
        MirPlace::Temp(tid) => {
            builder.def_var(bindings.temp_vars[&tid.0].0, val);
        }
        MirPlace::ReturnSlot => {
            builder.def_var(bindings.ret_var, val);
        }
        // A field of a heap record (see `cfg_body_supported`): a heap field
        // takes the owned value and releases the one it displaces.
        MirPlace::Field { base, field } => {
            let (base_ptr, base_ty) =
                places::eval_place(builder, config, refs, bindings, strings, base)?;
            let (field_offset, field_ty) = meta
                .record_slot(&base_ty, field)
                .ok_or_else(|| format!("unknown field '{field}' of {base_ty}"))?;
            let offset = field_offset as i32;
            let displaced = avocet_mir::needs_rc(&field_ty).then(|| {
                builder
                    .ins()
                    .load(ptr_ty, MemFlags::new(), base_ptr, offset)
            });
            store_layout_value(builder, val, base_ptr, offset, &field_ty);
            if let Some(old) = displaced {
                places::emit_value_drop(builder, config, refs, old, &field_ty);
            }
        }
        // An element of a list (see `cfg_body_supported`).
        MirPlace::Index { base, index, site } => {
            let (list, list_ty) =
                places::eval_place(builder, config, refs, bindings, strings, base)?;
            let (index, key_ty) = places::eval_op(builder, config, refs, bindings, strings, index)?;
            if let Ty::Map { value, .. } = &list_ty {
                if key_ty == Ty::Str {
                    builder.ins().call(rt.dup, &[index]);
                }
                emit_map_insert_owned(
                    builder, rt, core_refs, meta, list, index, val, value, ptr_ty,
                )?;
                return Ok(());
            }
            // Reads and writes share the same unsigned bounds test; a
            // negative i64 therefore fails before any element access.
            let call = builder.ins().call(rt.list_len, &[list]);
            let len = builder.inst_results(call)[0];
            let valid = builder.ins().icmp(IntCC::UnsignedLessThan, index, len);
            let pass = builder.create_block();
            let fail = builder.create_block();
            builder.set_cold_block(fail);
            builder.ins().brif(valid, pass, &[], fail, &[]);
            builder.switch_to_block(fail);
            let line = builder.ins().iconst(types::I32, i64::from(site.0));
            let col = builder.ins().iconst(types::I32, i64::from(site.1));
            builder.ins().call(rt.list_bounds, &[index, len, line, col]);
            if let Some(id) = bounds_id {
                let id = builder.ins().iconst(types::I64, i64::from(id));
                builder.ins().call(rt.trap, &[id]);
            }
            let zero = zero_value(builder, ret_clif_ty);
            builder.ins().return_(&[zero]);
            builder.switch_to_block(pass);
            match &list_ty {
                // The list takes the new element, which Perceus made owned,
                // and the displaced one is released.
                Ty::List(e) if avocet_mir::needs_rc(e) => {
                    let call = builder.ins().call(rt.list_replace, &[list, index, val]);
                    let old = builder.inst_results(call)[0];
                    places::emit_value_drop(builder, config, refs, old, e);
                }
                Ty::List(e) if e.is_float() => {
                    let bits = float_to_word(builder, val);
                    builder.ins().call(rt.list_set, &[list, index, bits]);
                }
                _ => {
                    let stride = list_element_stride(
                        match &list_ty {
                            Ty::List(elem) => elem,
                            _ => unreachable!(),
                        },
                        meta.structs,
                    );
                    if stride > 8 {
                        let slot = builder.create_sized_stack_slot(StackSlotData::new(
                            StackSlotKind::ExplicitSlot,
                            stride as u32,
                            3,
                        ));
                        builder.ins().stack_store(val, slot, 0);
                        let value_ptr = builder.ins().stack_addr(ptr_ty, slot, 0);
                        let size = builder.ins().iconst(types::I64, stride as i64);
                        builder
                            .ins()
                            .call(rt.list_set_bytes, &[list, index, value_ptr, size]);
                    } else {
                        builder.ins().call(rt.list_set, &[list, index, val]);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Emits the AOT fused `DropReuse`+`SwitchReuse` fast/slow trampoline.
fn emit_fused_reuse(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    strings: &mut LocalStringSource<'_>,
    reuse: FusedReuse<'_>,
) -> Result<(), String> {
    let FusedReuse {
        tok_place,
        old_p,
        reuse_bb,
        cow_bb,
    } = reuse;
    let blocks = &bindings.blocks;

    let (old_ptr, old_ty) = places::eval_place(builder, config, refs, bindings, strings, old_p)?;
    let hdr = builder.ins().load(types::I64, MemFlags::new(), old_ptr, -8);
    let zero = builder.ins().iconst(types::I64, 0);
    let is_unique = builder.ins().icmp(IntCC::Equal, hdr, zero);
    let fast_tramp = builder.create_block();
    let slow_tramp = builder.create_block();
    builder.set_cold_block(slow_tramp);
    builder.set_cold_block(blocks[cow_bb.0]);
    builder
        .ins()
        .brif(is_unique, fast_tramp, &[], slow_tramp, &[]);

    builder.switch_to_block(fast_tramp);
    match tok_place {
        MirPlace::Local { id, .. } => {
            places::write_local(builder, bindings, id.0, old_ptr);
        }
        MirPlace::Temp(tid) => builder.def_var(bindings.temp_vars[&tid.0].0, old_ptr),
        MirPlace::ReturnSlot => builder.def_var(bindings.ret_var, old_ptr),
        other => {
            return Err(format!("unsupported FBIP assign target: {other}"));
        }
    }
    builder.ins().jump(blocks[reuse_bb.0], &[]);

    builder.switch_to_block(slow_tramp);
    let slow_tok = emit_drop_reuse(builder, &refs.rt, config.meta, old_ptr, &old_ty)?;
    match tok_place {
        MirPlace::Local { id, .. } => {
            places::write_local(builder, bindings, id.0, slow_tok);
        }
        MirPlace::Temp(tid) => builder.def_var(bindings.temp_vars[&tid.0].0, slow_tok),
        MirPlace::ReturnSlot => builder.def_var(bindings.ret_var, slow_tok),
        other => {
            return Err(format!("unsupported FBIP assign target: {other}"));
        }
    }
    builder
        .ins()
        .brif(slow_tok, blocks[reuse_bb.0], &[], blocks[cow_bb.0], &[]);
    Ok(())
}

/// Emits a `MirTerminator` for a basic block.
pub(super) fn emit_terminator(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    strings: &mut LocalStringSource<'_>,
    terminator: &MirTerminator,
) -> Result<(), String> {
    let blocks = &bindings.blocks;

    match terminator {
        MirTerminator::Goto { target } => {
            builder.ins().jump(blocks[target.0], &[]);
        }
        MirTerminator::SwitchReuse {
            token,
            reuse_bb,
            cow_bb,
        } => {
            let (tok_v, _) = places::eval_op(builder, config, refs, bindings, strings, token)?;
            builder
                .ins()
                .brif(tok_v, blocks[reuse_bb.0], &[], blocks[cow_bb.0], &[]);
        }
        MirTerminator::SwitchBool {
            cond,
            then_bb,
            else_bb,
        } => {
            let (cv, _) = places::eval_op(builder, config, refs, bindings, strings, cond)?;
            builder
                .ins()
                .brif(cv, blocks[then_bb.0], &[], blocks[else_bb.0], &[]);
        }
        MirTerminator::SwitchTry {
            scrutinee,
            ok_bb,
            err_bb,
        } => {
            let (boxed, box_ty) =
                places::eval_op(builder, config, refs, bindings, strings, scrutinee)?;
            let ok = if matches!(box_ty, Ty::Result { .. }) {
                let tag = builder.ins().load(types::I64, MemFlags::new(), boxed, 0);
                builder.ins().icmp_imm(IntCC::Equal, tag, 0)
            } else {
                builder.ins().icmp_imm(IntCC::NotEqual, boxed, 0)
            };
            builder
                .ins()
                .brif(ok, blocks[ok_bb.0], &[], blocks[err_bb.0], &[]);
        }
        MirTerminator::Return { value: Some(v) } => {
            let (rv, _) = places::eval_op(builder, config, refs, bindings, strings, v)?;
            places::write_back(builder, bindings);
            if let Some(async_state) = &bindings.async_state {
                builder
                    .ins()
                    .store(MemFlags::new(), rv, async_state.frame, 0);
                let done = builder.ins().iconst(types::I64, 0);
                builder.ins().return_(&[done]);
            } else {
                builder.ins().return_(&[rv]);
            }
        }
        MirTerminator::Return { value: None } | MirTerminator::Unreachable => {
            places::write_back(builder, bindings);
            let z = if config.polling {
                let call = builder
                    .ins()
                    .call(refs.core_refs["avocet_task_current_cancelled"], &[]);
                let cancelled = builder.inst_results(call)[0];
                builder.ins().ineg(cancelled)
            } else {
                zero_value(builder, config.ret_clif_ty)
            };
            builder.ins().return_(&[z]);
        }
        other => return Err(format!("unsupported FBIP terminator: {other}")),
    }
    Ok(())
}
