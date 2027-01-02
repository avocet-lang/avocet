//! Perceus FBIP candidate checks, reuse helpers, and unique-owner leaf specialization.

use std::collections::{HashMap, HashSet};

use avocet_hir::Ty;
use avocet_hir::const_eval::{parse_float_literal, parse_int_literal};
use avocet_mir::{MirCfgBody, MirFn, MirInst, MirOperand, MirPlace, MirRvalue, MirTerminator};
use avocet_parser::BinaryOp;
use cranelift_codegen::ir::{AbiParam, InstBuilder, Type, Value, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{DataId, FuncId, Module};

use crate::checked_ops::{emit_cfg_binop, emit_checked_integer_binop};
use crate::meta::{ProgramMeta, target_type_name};
use crate::runtime::TrapTable;
use crate::runtime_abi::{LocalRtRefs, RtFuncs};
use crate::strings::{LocalStringSource, StringSource};
use crate::support::trap_sites::{
    JitCallSiteSource, attach_aot_call_site_traps, attach_trap_sites,
};
use crate::support::{contracts as jit_contracts, ownership as jit_ownership};
use crate::value_ops::{clif_val_ty, load_layout_value, store_layout_value};

/// `avocet_drop_reuse_sized(old)` for a record of type `old_ty`, allocated as
/// `(record_size, 8)` like `alloc_at`: the reuse token, or null. A pinned record the caller
/// owns alone yields a fresh token holding its fields, and the original stays for foreign code
/// (RFC-0004 rule 2).
pub(crate) fn emit_drop_reuse(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    meta: &ProgramMeta<'_>,
    old_ptr: Value,
    old_ty: &Ty,
) -> Result<Value, String> {
    let size = builder
        .ins()
        .iconst(types::I64, meta.record_size(old_ty)? as i64);
    let align = builder.ins().iconst(types::I64, 8);
    let call = builder.ins().call(rt.drop_reuse, &[old_ptr, size, align]);
    Ok(builder.inst_results(call)[0])
}

/// The heap fields `(index, type)` a record reused through the token `tok` releases: those
/// no `alloc_at` on the token keeps in place.
pub(crate) fn reuse_released_fields(
    cfg: &MirCfgBody,
    meta: &ProgramMeta<'_>,
    tok: &MirPlace,
    type_name: &str,
) -> Vec<(usize, Ty)> {
    let preserved: HashSet<&str> = cfg
        .blocks
        .iter()
        .flat_map(|bb| &bb.insts)
        .filter_map(|inst| match inst {
            MirInst::Assign {
                rvalue:
                    MirRvalue::AllocAt {
                        token: Some(MirOperand::Place(t)),
                        preserved_fields,
                        ..
                    },
                ..
            } if t == tok => Some(preserved_fields),
            _ => None,
        })
        .flatten()
        .map(String::as_str)
        .collect();
    meta.struct_by_name
        .get(type_name)
        .map(|&id| {
            meta.structs[id]
                .fields
                .iter()
                .enumerate()
                .filter(|(_, f)| {
                    avocet_mir::needs_rc(&f.ty) && !preserved.contains(f.name.as_str())
                })
                .map(|(i, f)| (i, f.ty.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// Returns `true` when `mir_fn` is a pure single-site FBIP functional updater on parameter 0
/// whose fast path contains zero calls, allowing AOT codegen to emit a zero-frame `$unique`
/// leaf specialization (`avocet_fn_<id>_<name>_unique`) for uniquely-owned callers.
pub(crate) fn is_leaf_fbip_candidate(mir_fn: &MirFn) -> bool {
    if !mir_fn.contracts.is_empty()
        || mir_fn.sig.params.is_empty()
        || mir_fn.sig.params.iter().any(|p| p.is_mut)
        || mir_fn.cfg.rc_stats().reuse_sites != 1
        || mir_fn.cfg.blocks.len() != 4
    {
        return false;
    }
    let Some(param0) = mir_fn.cfg.params.first() else {
        return false;
    };
    let bb0 = &mir_fn.cfg.blocks[0];
    let Some(MirInst::Assign {
        place: tok_place,
        rvalue:
            MirRvalue::DropReuse {
                place: MirPlace::Local { id: old_id, .. },
                ..
            },
        ..
    }) = bb0.insts.last()
    else {
        return false;
    };
    if *old_id != param0.local {
        return false;
    }
    let MirTerminator::SwitchReuse {
        token: MirOperand::Place(sw_place),
        reuse_bb,
        ..
    } = &bb0.terminator
    else {
        return false;
    };
    if sw_place != tok_place {
        return false;
    }
    let fast_bb = &mir_fn.cfg.blocks[reuse_bb.0];
    let MirTerminator::Goto { target: merge_id } = fast_bb.terminator else {
        return false;
    };
    let merge_bb = &mir_fn.cfg.blocks[merge_id.0];
    if !matches!(merge_bb.terminator, MirTerminator::Return { .. }) {
        return false;
    }
    // The hot path remains call-free; checked arithmetic may branch to a cold trap.
    let block_is_call_free = |insts: &[MirInst]| {
        insts.iter().all(|inst| {
            matches!(
                inst,
                MirInst::Assign {
                    rvalue: MirRvalue::Use(_)
                        | MirRvalue::Binary { .. }
                        | MirRvalue::DropReuse { .. }
                        | MirRvalue::AllocAt { token: Some(_), .. },
                    ..
                }
            )
        })
    };
    block_is_call_free(&bb0.insts)
        && block_is_call_free(&fast_bb.insts)
        && block_is_call_free(&merge_bb.insts)
}

/// Compiles a call-free hot-path `$unique` specialization (with cold arithmetic traps) of a validated
/// single-site FBIP updater (`is_leaf_fbip_candidate`). Dispatched only when the caller statically
/// proves parameter 0 has unique ownership (`rc == 0`, `ThreadLocal`, unpinned).
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_fbip_unique_leaf_fn<M: Module>(
    module: &mut M,
    ctx: &mut cranelift_codegen::Context,
    builder_ctx: &mut FunctionBuilderContext,
    func_id: FuncId,
    mir_fn: &MirFn,
    meta: &ProgramMeta<'_>,
    rt_funcs: &RtFuncs,
    traps: &mut TrapTable,
    string_data_ids: &HashMap<String, DataId>,
    ptr_ty: Type,
) -> Result<(), String> {
    let cfg: &MirCfgBody = &mir_fn.cfg;
    let ret_clif_ty = clif_val_ty(&cfg.return_type);

    ctx.clear();
    ctx.func.signature = module.make_signature();
    for p in &mir_fn.sig.params {
        let param_ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
        ctx.func.signature.params.push(AbiParam::new(param_ty));
    }
    ctx.func.signature.returns.push(AbiParam::new(ret_clif_ty));

    let mut local_strings = StringSource::Aot(string_data_ids).bind_in_func(module, &mut ctx.func);
    let riscv64 = module.isa().name() == "riscv64";
    let trap = module.declare_func_in_func(rt_funcs.trap, &mut ctx.func);

    let bb0 = &cfg.blocks[0];
    let MirInst::Assign {
        place: tok_place,
        rvalue: MirRvalue::DropReuse { place: old_p, .. },
        ..
    } = bb0.insts.last().expect("validated leaf FBIP")
    else {
        unreachable!();
    };
    let MirTerminator::SwitchReuse { reuse_bb, .. } = &bb0.terminator else {
        unreachable!();
    };
    let fast_cfg_bb = &cfg.blocks[reuse_bb.0];
    let MirTerminator::Goto { target: merge_id } = fast_cfg_bb.terminator else {
        unreachable!();
    };
    let merge_cfg_bb = &cfg.blocks[merge_id.0];

    {
        let mut builder = FunctionBuilder::new(&mut ctx.func, builder_ctx);
        let entry_bb = builder.create_block();
        builder.append_block_params_for_function_params(entry_bb);

        let mut next_var = 0u32;
        let mut local_vars: HashMap<usize, (Variable, Type, Ty)> = HashMap::new();
        let mut temp_vars: HashMap<usize, (Variable, Type, Ty)> = HashMap::new();
        for l in &cfg.locals {
            let v = Variable::from_u32(next_var);
            next_var += 1;
            let ct = clif_val_ty(&l.ty);
            builder.declare_var(v, ct);
            local_vars.insert(l.id.0, (v, ct, l.ty.clone()));
        }
        for p in &cfg.params {
            local_vars.entry(p.local.0).or_insert_with(|| {
                let v = Variable::from_u32(next_var);
                next_var += 1;
                let ct = clif_val_ty(&p.ty);
                builder.declare_var(v, ct);
                (v, ct, p.ty.clone())
            });
        }
        for t in &cfg.temps {
            let v = Variable::from_u32(next_var);
            next_var += 1;
            let ct = clif_val_ty(&t.ty);
            builder.declare_var(v, ct);
            temp_vars.insert(t.id.0, (v, ct, t.ty.clone()));
        }
        let ret_var = Variable::from_u32(next_var);
        builder.declare_var(ret_var, ret_clif_ty);

        builder.switch_to_block(entry_bb);
        let entry_params: Vec<Value> = builder.block_params(entry_bb).to_vec();
        for (idx, p) in cfg.params.iter().enumerate() {
            if let Some(&(v, _, _)) = local_vars.get(&p.local.0) {
                builder.def_var(v, entry_params[idx]);
            }
        }

        let eval_place = |builder: &mut FunctionBuilder<'_>,
                          place: &MirPlace,
                          local_vars: &HashMap<usize, (Variable, Type, Ty)>,
                          temp_vars: &HashMap<usize, (Variable, Type, Ty)>|
         -> Result<(Value, Ty), String> {
            match place {
                MirPlace::Local { id, .. } => {
                    let (v, _, ref ty) = local_vars[&id.0];
                    Ok((builder.use_var(v), ty.clone()))
                }
                MirPlace::Temp(tid) => {
                    let (v, _, ref ty) = temp_vars[&tid.0];
                    Ok((builder.use_var(v), ty.clone()))
                }
                MirPlace::ReturnSlot => Ok((builder.use_var(ret_var), cfg.return_type.clone())),
                MirPlace::Field { base, field } => {
                    let (base_ptr, base_ty) = match base.as_ref() {
                        MirPlace::Local { id, .. } => {
                            let (v, _, ref ty) = local_vars[&id.0];
                            (builder.use_var(v), ty.clone())
                        }
                        MirPlace::Temp(tid) => {
                            let (v, _, ref ty) = temp_vars[&tid.0];
                            (builder.use_var(v), ty.clone())
                        }
                        other => {
                            return Err(format!("nested FBIP field base unsupported: {other}"));
                        }
                    };
                    let sname = target_type_name(&base_ty);
                    let (field_offset, fty) = meta
                        .record_slot(&base_ty, field)
                        .ok_or_else(|| format!("unknown field '{sname}.{field}' in FBIP"))?;
                    let offset = field_offset as i32;
                    let val = load_layout_value(&mut *builder, base_ptr, offset, &fty);
                    Ok((val, fty.clone()))
                }
                MirPlace::Index { .. } => Err("index place unsupported in FBIP CFG".to_string()),
            }
        };

        let eval_op = |builder: &mut FunctionBuilder<'_>,
                       op: &MirOperand,
                       strings: &mut LocalStringSource<'_>,
                       local_vars: &HashMap<usize, (Variable, Type, Ty)>,
                       temp_vars: &HashMap<usize, (Variable, Type, Ty)>|
         -> Result<(Value, Ty), String> {
            match op {
                MirOperand::Place(p) => eval_place(builder, p, local_vars, temp_vars),
                MirOperand::ConstInt(s) => Ok((
                    builder.ins().iconst(types::I64, parse_int_literal(s)?),
                    Ty::I64,
                )),
                MirOperand::ConstFloat(s) => Ok((
                    builder.ins().f64const(parse_float_literal::<f64>(s)?),
                    Ty::F64,
                )),
                MirOperand::ConstFloat32(s) => Ok((
                    builder.ins().f32const(parse_float_literal::<f32>(s)?),
                    Ty::F32,
                )),
                MirOperand::ConstBool(b) => {
                    Ok((builder.ins().iconst(types::I64, i64::from(*b)), Ty::Bool))
                }
                MirOperand::ConstNone | MirOperand::ConstUnit => {
                    Ok((builder.ins().iconst(types::I64, 0), Ty::I64))
                }
                MirOperand::ConstStr(s) => {
                    let pv = strings.emit_static_string(builder, ptr_ty, s)?;
                    Ok((pv, Ty::Str))
                }
                other => Err(format!("unsupported operand in unique FBIP leaf: {other}")),
            }
        };

        // Mutate uniquely owned fields in-place; only arithmetic failure needs a cold call.
        let (old_ptr, _) = eval_place(&mut builder, old_p, &local_vars, &temp_vars)?;
        if let MirPlace::Temp(tid) = tok_place {
            builder.def_var(temp_vars[&tid.0].0, old_ptr);
        }
        for inst in bb0.insts[..bb0.insts.len() - 1]
            .iter()
            .chain(fast_cfg_bb.insts.iter())
            .chain(merge_cfg_bb.insts.iter())
        {
            if let MirInst::Assign {
                place,
                rvalue,
                span,
            } = inst
            {
                let val = match rvalue {
                    MirRvalue::Use(op) => {
                        eval_op(
                            &mut builder,
                            op,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?
                        .0
                    }
                    MirRvalue::Binary { op, left, right } => {
                        let (lv, lty) = eval_op(
                            &mut builder,
                            left,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        let (rv, _) = eval_op(
                            &mut builder,
                            right,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        if lty.is_int() {
                            let id = traps.register_integer_overflow(*span, lty.to_string());
                            let overflow = traps.aot_operand(id);
                            let division = if matches!(op, BinaryOp::Div | BinaryOp::Mod) {
                                let id = traps.register_division_by_zero(*span);
                                Some(traps.aot_operand(id))
                            } else {
                                None
                            };
                            emit_checked_integer_binop(
                                &mut builder,
                                trap,
                                riscv64,
                                ret_clif_ty,
                                *op,
                                lv,
                                rv,
                                lty == Ty::U64,
                                Some(overflow),
                                division,
                            )
                        } else {
                            emit_cfg_binop(&mut builder, *op, lv, rv, lty.is_float())?
                        }
                    }
                    MirRvalue::AllocAt {
                        type_name, fields, ..
                    } => {
                        let record_ty = jit_ownership::cfg_place_ty(cfg, meta, place)
                            .unwrap_or_else(|| Ty::Named {
                                name: type_name.clone(),
                                args: Vec::new(),
                            });
                        for (fname, fop) in fields {
                            let (fval, _) = eval_op(
                                &mut builder,
                                fop,
                                &mut local_strings,
                                &local_vars,
                                &temp_vars,
                            )?;
                            if let Some((offset, field_ty)) = meta.record_slot(&record_ty, fname) {
                                store_layout_value(
                                    &mut builder,
                                    fval,
                                    old_ptr,
                                    offset as i32,
                                    &field_ty,
                                );
                            }
                        }
                        old_ptr
                    }
                    other => {
                        return Err(format!("unexpected rvalue in unique FBIP leaf: {other}"));
                    }
                };
                match place {
                    MirPlace::Local { id, .. } => builder.def_var(local_vars[&id.0].0, val),
                    MirPlace::Temp(tid) => builder.def_var(temp_vars[&tid.0].0, val),
                    MirPlace::ReturnSlot => builder.def_var(ret_var, val),
                    other => {
                        return Err(format!("unexpected target in unique FBIP leaf: {other}"));
                    }
                }
            }
        }
        match &merge_cfg_bb.terminator {
            MirTerminator::Return { value: Some(v) } => {
                let (rv, _) =
                    eval_op(&mut builder, v, &mut local_strings, &local_vars, &temp_vars)?;
                builder.ins().return_(&[rv]);
            }
            _ => {
                builder.ins().return_(&[old_ptr]);
            }
        }

        builder.seal_all_blocks();
        builder.finalize();
    }

    let call_site = mir_fn
        .sig
        .params
        .iter()
        .position(|p| p.name == "$call_site")
        .map(JitCallSiteSource::Param);
    attach_aot_call_site_traps(
        module,
        &mut ctx.func,
        call_site,
        rt_funcs,
        traps,
        &cfg.source,
        ptr_ty,
    )?;
    attach_trap_sites(module, &mut ctx.func, rt_funcs, traps, &cfg.source, ptr_ty)?;
    module.define_function(func_id, ctx).map_err(|e| {
        format!(
            "failed to compile AOT unique FBIP leaf '{}': {e}",
            mir_fn.sig.name
        )
    })
}

/// Compiles a function whose Week 19 CFG MIR contains Perceus FBIP reuse sites
/// (`DropReuse` + `SwitchReuse` + `AllocAt`) directly to native Cranelift machine code,
/// fusing `DropReuse` + `SwitchReuse` into a single header branch with cold CoW blocks in AOT mode.
/// Whether [`compile_native_cfg_fn`] handles every instruction of `f`, and so whether `f` should
/// take the native FBIP CFG path: it needs reuse sites, no contracts or struct invariant checks, and only the leaf
/// constructs that path implements (scalar arithmetic, struct init/reuse, branches). Anything
/// else ??calls, list literals, comparisons ??goes through the general tree-MIR translator,
/// which allocates fresh instead of reusing in place but supports the whole language.
/// The FBIP body of a function whose only contracts are `requires`: the function without its
/// `requires` checks, when that takes the FBIP CFG path. A tree wrapper checks the clauses and
/// calls it with the arguments it received (see `compile_user_fn`).
pub(crate) fn contracted_fbip_general(f: &MirFn) -> Option<MirFn> {
    jit_contracts::without_requires(f).filter(use_fbip_cfg_path)
}

pub(crate) fn use_fbip_cfg_path(f: &MirFn) -> bool {
    fn place_ok(p: &MirPlace) -> bool {
        match p {
            MirPlace::Local { .. } | MirPlace::Temp(_) | MirPlace::ReturnSlot => true,
            MirPlace::Field { base, .. } => {
                matches!(**base, MirPlace::Local { .. } | MirPlace::Temp(_))
            }
            MirPlace::Index { .. } => false,
        }
    }
    fn operand_ok(o: &MirOperand) -> bool {
        match o {
            MirOperand::Place(p) => place_ok(p),
            MirOperand::ConstInt(_)
            | MirOperand::ConstFloat(_)
            | MirOperand::ConstFloat32(_)
            | MirOperand::ConstStr(_)
            | MirOperand::ConstBool(_)
            | MirOperand::ConstNone
            | MirOperand::ConstUnit => true,
            _ => false,
        }
    }
    fn rvalue_ok(r: &MirRvalue) -> bool {
        match r {
            MirRvalue::Use(op) => operand_ok(op),
            MirRvalue::Binary { op, left, right } => {
                // `/` and `%` need the general translator's divide-by-zero trap (E3020) and
                // `i64::MIN / -1` overflow unless the divisor is a constant other than 0 and -1.
                let divisor_safe = || match right {
                    MirOperand::ConstInt(v) => v
                        .replace('_', "")
                        .parse::<i64>()
                        .is_ok_and(|n| n != 0 && n != -1),
                    MirOperand::ConstFloat(_) | MirOperand::ConstFloat32(_) => true,
                    _ => false,
                };
                let op_ok = match op {
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => true,
                    BinaryOp::Div | BinaryOp::Mod => divisor_safe(),
                    _ => false,
                };
                op_ok && operand_ok(left) && operand_ok(right)
            }
            MirRvalue::DropReuse { place, .. } => place_ok(place),
            MirRvalue::StructInit { fields, .. } => fields.iter().all(|(_, op)| operand_ok(op)),
            MirRvalue::AllocAt { token, fields, .. } => {
                token.as_ref().is_none_or(operand_ok) && fields.iter().all(|(_, op)| operand_ok(op))
            }
            _ => false,
        }
    }
    let cfg = &f.cfg;
    if cfg.rc_stats().reuse_sites == 0 || !f.contracts.is_empty() {
        return false;
    }
    // Sized integers narrower than 64 bits need the general translator's range check (E3021).
    let excluded = |ty: &Ty| {
        matches!(ty, Ty::Tuple(elems) if !elems.is_empty()) || ty.narrow_int_range().is_some()
    };
    if excluded(&cfg.return_type)
        || cfg.params.iter().any(|p| excluded(&p.ty))
        || cfg.locals.iter().any(|l| excluded(&l.ty))
        || cfg.temps.iter().any(|t| excluded(&t.ty))
    {
        return false;
    }
    cfg.blocks.iter().all(|bb| {
        let insts_ok = bb.insts.iter().all(|inst| match inst {
            MirInst::StorageLive { .. }
            | MirInst::StorageDead { .. }
            | MirInst::DeferCleanup { .. } => true,
            // Struct `invariant` checks run only in the general translator.
            MirInst::ContractCheck { .. } => false,
            MirInst::Dup { place, .. }
            | MirInst::Drop { place, .. }
            | MirInst::PromoteAtomic { place, .. } => place_ok(place),
            MirInst::ListMove {
                dst,
                src,
                dst_index,
                src_index,
                ..
            } => place_ok(dst) && place_ok(src) && operand_ok(dst_index) && operand_ok(src_index),
            MirInst::Assign { place, rvalue, .. } => {
                matches!(
                    place,
                    MirPlace::Local { .. } | MirPlace::Temp(_) | MirPlace::ReturnSlot
                ) && rvalue_ok(rvalue)
            }
            _ => false,
        });
        let term_ok = match &bb.terminator {
            MirTerminator::Goto { .. }
            | MirTerminator::Unreachable
            | MirTerminator::Return { value: None } => true,
            MirTerminator::Return { value: Some(v) } => operand_ok(v),
            MirTerminator::SwitchReuse { token, .. } => operand_ok(token),
            MirTerminator::SwitchBool { cond, .. } => operand_ok(cond),
            _ => false,
        };
        insts_ok && term_ok
    })
}
