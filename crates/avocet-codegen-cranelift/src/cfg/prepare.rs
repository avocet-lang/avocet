//! Pre-pass preparation for `compile_native_cfg_body`: adapter compilation, trap registration,
//! fused-dot analysis, and deterministic Cranelift reference declaration (DESIGN-CG-007).

use std::collections::{BTreeMap, HashMap, HashSet};

use avocet_diag::ByteSpan;
use avocet_hir::{MemoryLayout, Ty};
use avocet_mir::par_kernel::{match_reduce_add_expr, match_zip_binop_expr};
use avocet_mir::{
    MirBlock, MirCfgBody, MirFn, MirInst, MirOperand, MirPlace, MirRvalue, MirTerminator,
};
use avocet_parser::{AssignOp, BinaryOp, UnaryOp};
use cranelift_codegen::ir::{FuncRef, Type};
use cranelift_module::{DataId, FuncId, Module};

use crate::checked_ops::integer_bit_width;
use crate::meta::ProgramMeta;
use crate::runtime::TrapTable;
use crate::runtime_abi::RtFuncs;
use crate::strings::StringSource;
use crate::support::ownership::MapDescriptorCache;
use crate::support::{
    contracts as jit_contracts, cow as jit_cow, ffi as jit_ffi, ownership as jit_ownership,
    par as jit_par, task as jit_task, values as jit_values,
};

use super::state::{BodyConfig, BodyRefs, FusedDotState, InstKey, TrapPlan};

pub(super) struct PreparedAdapters {
    pub(super) closure_adapters: BTreeMap<String, (FuncId, Option<(DataId, MemoryLayout)>)>,
    pub(super) spawn_adapters: BTreeMap<String, (FuncId, FuncId)>,
}

/// Pre-compiles closure and task-spawn adapters in deterministic `BTreeMap` key order so that
/// subsequent function reference indices in the body CLIF do not depend on hash order.
#[allow(clippy::too_many_arguments)]
pub(super) fn compile_body_adapters<M: Module>(
    module: &mut M,
    cfg: &MirCfgBody,
    meta: &ProgramMeta<'_>,
    rt_funcs: &RtFuncs,
    traps: &mut TrapTable,
    string_src: &mut StringSource<'_>,
    map_descriptors: &mut MapDescriptorCache,
    ptr_ty: Type,
) -> Result<PreparedAdapters, String> {
    // Ordered maps: their function references are declared in key order, so the function's
    // CLIF does not depend on hash order (DESIGN-CG-007).
    let mut spawn_adapters = BTreeMap::new();
    let mut closure_adapters = BTreeMap::new();
    for inst in cfg.blocks.iter().flat_map(|bb| &bb.insts) {
        if let MirInst::Assign {
            place,
            rvalue: MirRvalue::Call { callee, args },
            ..
        } = inst
            && let Some(target) = jit_values::closure_target(callee)
            && !closure_adapters.contains_key(callee)
        {
            let (id, _) = meta
                .cfg_callees
                .get(target)
                .ok_or("missing native closure body")?;
            let ty = jit_ownership::cfg_place_ty(cfg, meta, place).ok_or("closure has no type")?;
            let captures = args
                .iter()
                .map(|arg| {
                    let MirOperand::Place(place) = &arg.operand else {
                        return None;
                    };
                    jit_ownership::cfg_place_ty(cfg, meta, place)
                })
                .collect::<Option<Vec<_>>>()
                .ok_or("closure capture has no type")?;
            let env = map_descriptors
                .get_or_define_closure_env(module, rt_funcs, meta, &captures, ptr_ty)?;
            let adapter = jit_values::compile_adapter(
                module,
                rt_funcs,
                *id,
                &ty,
                &captures,
                env.as_ref().map(|(_, layout)| layout),
                meta.fn_ids
                    .iter()
                    .position(|candidate| *candidate == Some(*id))
                    .and_then(|index| meta.owned_params.get(index))
                    .map_or(&[], Vec::as_slice),
            )?;
            closure_adapters.insert(callee.clone(), (adapter, env));
        }
        let (MirInst::Assign {
            rvalue: MirRvalue::Call { callee, args },
            ..
        }
        | MirInst::Eval {
            rvalue: MirRvalue::Call { callee, args },
            ..
        }) = inst
        else {
            continue;
        };
        let Some(("spawn" | "timeout", target)) = jit_task::closure_call(callee) else {
            continue;
        };
        if !spawn_adapters.contains_key(callee) {
            let captures = args
                .iter()
                .skip(1)
                .map(|arg| {
                    match &arg.operand {
                        MirOperand::Place(place) => jit_ownership::cfg_place_ty(cfg, meta, place),
                        _ => None,
                    }
                    .ok_or("spawn capture has no typed slot")
                })
                .collect::<Result<Vec<_>, _>>()?;
            let (target_id, result_ty) = meta
                .cfg_callees
                .get(target)
                .ok_or("missing native spawn body")?;
            let adapters = jit_task::compile_adapters(
                module,
                *target_id,
                result_ty,
                &captures,
                meta,
                rt_funcs,
                traps,
                string_src.reborrow(),
                map_descriptors,
                ptr_ty,
            )?;
            spawn_adapters.insert(callee.clone(), adapters);
        }
    }
    Ok(PreparedAdapters {
        closure_adapters,
        spawn_adapters,
    })
}

/// Pre-registers assertion, contract, invariant, arithmetic, division, shift, clamp, and narrow
/// range traps in deterministic instruction order before `FunctionBuilder` emission begins.
pub(super) fn preregister_traps<'a>(
    config: &BodyConfig<'a>,
    contracted: Option<&MirFn>,
    traps: &mut TrapTable,
) -> Result<TrapPlan<'a>, String> {
    let cfg = config.cfg;
    let meta = config.meta;
    let is_aot = config.is_aot;
    let assert_owner = config.assert_owner;

    let mut assert_traps: HashMap<InstKey<'a>, i64> = HashMap::new();
    // Sized integer arithmetic and conversions: the trap operand and the type's range.
    let mut narrow_checks: HashMap<InstKey<'a>, (i64, i64, i64)> = HashMap::new();
    let mut division_checks = HashMap::new();
    let mut arithmetic_checks = HashMap::new();
    let mut shift_checks = HashMap::new();
    let mut clamp_checks = HashMap::new();
    // A violated `invariant` names the struct literal that built the value, like the tree
    // translator's `construct` traps.
    let mut invariant_checks = HashMap::new();
    let mut struct_sites: HashMap<String, ByteSpan> = HashMap::new();

    for inst in cfg.blocks.iter().flat_map(|bb| &bb.insts) {
        let key = InstKey::from_ref(inst);
        let arithmetic = match inst {
            MirInst::Assign {
                place,
                span,
                rvalue:
                    MirRvalue::Binary {
                        op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div,
                        ..
                    }
                    | MirRvalue::Unary {
                        op: UnaryOp::Neg, ..
                    },
            }
            | MirInst::CompoundAssign { place, span, .. } => {
                jit_ownership::cfg_place_ty(cfg, meta, place)
                    .filter(Ty::is_int)
                    .map(|ty| (ty, *span))
            }
            _ => None,
        };
        if let Some((ty, span)) = arithmetic {
            let id = traps.register_integer_overflow(span, ty.to_string());
            arithmetic_checks.insert(
                key,
                if is_aot {
                    traps.aot_operand(id)
                } else {
                    i64::from(id)
                },
            );
        }
        if let MirInst::Assign {
            rvalue:
                MirRvalue::Binary {
                    op: BinaryOp::Div | BinaryOp::Mod,
                    ..
                },
            span,
            ..
        }
        | MirInst::CompoundAssign {
            op: AssignOp::DivAssign | AssignOp::ModAssign,
            span,
            ..
        } = inst
        {
            let id = traps.register_division_by_zero(*span);
            division_checks.insert(
                key,
                if is_aot {
                    traps.aot_operand(id)
                } else {
                    i64::from(id)
                },
            );
        }
        if let MirInst::Assign {
            rvalue: MirRvalue::Shift {
                left_ty, right_ty, ..
            },
            span,
            ..
        } = inst
        {
            let width = integer_bit_width(left_ty);
            let id = traps.register_invalid_shift_count(
                *span,
                left_ty.to_string(),
                right_ty.to_string(),
                width,
            );
            shift_checks.insert(
                key,
                if is_aot {
                    traps.aot_operand(id)
                } else {
                    i64::from(id)
                },
            );
        }
        if let MirInst::CompoundAssign {
            op: AssignOp::ShlAssign | AssignOp::ShrAssign,
            place_ty,
            operand_ty,
            span,
            ..
        } = inst
        {
            let id = traps.register_invalid_shift_count(
                *span,
                place_ty.to_string(),
                operand_ty.to_string(),
                integer_bit_width(place_ty),
            );
            shift_checks.insert(
                key,
                if is_aot {
                    traps.aot_operand(id)
                } else {
                    i64::from(id)
                },
            );
        }
        if let MirInst::Assign {
            rvalue: MirRvalue::Call { callee, .. },
            span,
            ..
        }
        | MirInst::Eval {
            rvalue: MirRvalue::Call { callee, .. },
            span,
        } = inst
            && let Some(ty) = callee
                .strip_prefix("$numeric_clamp:")
                .and_then(Ty::from_primitive_name)
        {
            let id = traps.register_invalid_clamp_bounds(*span, ty.to_string());
            clamp_checks.insert(
                key,
                if is_aot {
                    traps.aot_operand(id)
                } else {
                    i64::from(id)
                },
            );
        }
        if let MirInst::Assign {
            place,
            rvalue: MirRvalue::StructInit { .. } | MirRvalue::StackStructInit { .. },
            span,
        } = inst
        {
            struct_sites.insert(place.to_string(), *span);
        }
        if let MirInst::ContractCheck {
            kind:
                avocet_mir::ContractCheckKind::Invariant {
                    struct_name,
                    phase:
                        phase @ (avocet_mir::InvariantPhase::Construct
                        | avocet_mir::InvariantPhase::FieldAssign),
                },
            target: Some(target),
            site,
            span,
            ..
        } = inst
        {
            let def = meta
                .struct_by_name
                .get(struct_name)
                .and_then(|&idx| meta.structs.get(idx))
                .ok_or_else(|| format!("unknown struct '{struct_name}' in invariant"))?;
            let inv = def
                .invariants
                .iter()
                .find(|inv| inv.span == *span)
                .ok_or_else(|| format!("unknown invariant of '{struct_name}'"))?;
            // A field assignment names its target, as the tree translator's `field_assign` traps.
            let (site, phase) = if *phase == avocet_mir::InvariantPhase::FieldAssign {
                (site.unwrap_or(*span), "field_assign")
            } else {
                (
                    site.or_else(|| struct_sites.get(target).copied())
                        .unwrap_or(*span),
                    "construct",
                )
            };
            let trap_id = traps.register_invariant(
                def.name.clone(),
                inv.raw_text.clone(),
                inv.span,
                site,
                phase.to_string(),
            );
            let operand = if is_aot {
                traps.aot_operand(trap_id)
            } else {
                i64::from(trap_id)
            };
            invariant_checks.insert(key, (operand, def, inv));
        }
        if let MirInst::ContractCheck {
            kind: avocet_mir::ContractCheckKind::Assert,
            message,
            span,
            ..
        } = inst
        {
            let trap_id =
                traps.register_assertion(assert_owner.to_string(), *span, message.clone());
            let operand = if is_aot {
                traps.aot_operand(trap_id)
            } else {
                i64::from(trap_id)
            };
            assert_traps.insert(key, operand);
        }
        if let MirInst::ContractCheck {
            kind: avocet_mir::ContractCheckKind::Requires,
            condition,
            target: Some(callee),
            span,
            ..
        } = inst
        {
            let trap_id =
                traps.register_builtin_precondition(callee.clone(), condition.clone(), *span);
            let operand = if is_aot {
                traps.aot_operand(trap_id)
            } else {
                i64::from(trap_id)
            };
            assert_traps.insert(key, operand);
        }
        if let MirInst::ContractCheck {
            kind: avocet_mir::ContractCheckKind::Requires | avocet_mir::ContractCheckKind::Ensures,
            condition,
            target: None,
            span,
            ..
        } = inst
        {
            let owner = contracted.ok_or("contract check outside a function")?;
            let clause = owner
                .contracts
                .iter()
                .find(|c| c.span == *span && c.condition() == *condition)
                .ok_or_else(|| format!("unknown contract clause of '{}'", owner.sig.name))?;
            let operand = jit_contracts::register_clause_trap(owner, clause, traps, is_aot);
            assert_traps.insert(key, operand);
        }
        // Any checked integer conversion (`u8(n)`, `u64(x)`, `i64(u)`, also inserted after
        // narrow arithmetic by `check_narrow_results`) and compound assignment to a narrow
        // struct field raise `E3021` for a value outside the type's range.
        let checked: Option<(Ty, ByteSpan)> = match inst {
            MirInst::Assign {
                rvalue: MirRvalue::NumericConvert { target, .. },
                span,
                ..
            }
            | MirInst::Eval {
                rvalue: MirRvalue::NumericConvert { target, .. },
                span,
            } => target.is_int().then(|| (target.clone(), *span)),
            MirInst::CompoundAssign { place, span, .. } => {
                jit_ownership::cfg_place_ty(cfg, meta, place)
                    .filter(|ty| ty.narrow_int_range().is_some())
                    .map(|ty| (ty, *span))
            }
            _ => None,
        };
        if let Some((ty, span)) = checked {
            let trap_id = traps.register_integer_overflow(span, ty.to_string());
            let operand = if is_aot {
                traps.aot_operand(trap_id)
            } else {
                i64::from(trap_id)
            };
            let (min, max) = ty.narrow_int_range().unwrap_or((0, 0));
            narrow_checks.insert(key, (operand, min, max));
        }
    }

    Ok(TrapPlan {
        assert_traps,
        narrow_checks,
        division_checks,
        arithmetic_checks,
        shift_checks,
        clamp_checks,
        invariant_checks,
    })
}

/// Collects inline `std.par` lambdas and identifies `zip_map`+`reduce` dot products that can be
/// fused without materializing an intermediate `[f64]` list.
pub(super) fn analyze_fused_dot<'a>(
    cfg: &MirCfgBody,
    meta: &ProgramMeta<'_>,
    source_body: Option<&'a MirBlock>,
) -> FusedDotState<'a> {
    let par_lambdas_by_span = source_body
        .map(jit_par::collect_par_lambdas)
        .unwrap_or_default();
    // Fused `std.par.reduce(std.par.zip_map(a, b, |x, y| x * y), init, |acc, v| acc + v)` on `[f64]`:
    // skip materializing the intermediate product list when its sole non-drop use is the sum reduce.
    // The reduce reads the inputs of the `zip_map`, so nothing in between may change them, suspend
    // or leave the function. The drops in between wait until the reduce has read the inputs.
    let fused_dot_temps: HashSet<usize> = {
        let mut lam_by_temp: HashMap<usize, ByteSpan> = HashMap::new();
        let mut mul_zips: HashSet<usize> = HashSet::new();
        for inst in cfg.blocks.iter().flat_map(|bb| &bb.insts) {
            if let MirInst::Assign {
                place: MirPlace::Temp(tid),
                rvalue: MirRvalue::Lambda { .. },
                span,
            } = inst
            {
                lam_by_temp.insert(tid.0, *span);
            }
        }
        for inst in cfg.blocks.iter().flat_map(|bb| &bb.insts) {
            if let MirInst::Assign {
                place: MirPlace::Temp(tid),
                rvalue: MirRvalue::Call { callee, args },
                ..
            } = inst
                && callee == "std.par.zip_map"
                && args.len() == 3
                && matches!(cfg.temps.get(tid.0).map(|t| &t.ty), Some(Ty::List(e)) if **e == Ty::F64)
                && let MirOperand::Place(MirPlace::Temp(lam_tid)) = &args[2].operand
                && let Some(span) = lam_by_temp.get(&lam_tid.0)
                && let Some(&(params, body)) = par_lambdas_by_span.get(span)
                && params.len() == 2
                && match_zip_binop_expr(body, params[0].local_id, params[1].local_id) == Some(2)
            {
                mul_zips.insert(tid.0);
            }
        }
        let mut use_counts: HashMap<usize, usize> = HashMap::new();
        let mut reduce_candidates: HashSet<usize> = HashSet::new();
        for bb in &cfg.blocks {
            for (index, inst) in bb.insts.iter().enumerate() {
                if let MirInst::Assign {
                    place,
                    rvalue: MirRvalue::Call { callee, args },
                    ..
                } = inst
                    && callee == "std.par.reduce"
                    && args.len() == 3
                    && jit_ownership::cfg_place_ty(cfg, meta, place) == Some(Ty::F64)
                    && let MirOperand::Place(MirPlace::Temp(z_tid)) = &args[0].operand
                    && mul_zips.contains(&z_tid.0)
                    && bb.insts[..index]
                        .iter()
                        .rev()
                        .take_while(|inst| !assigns_temp(inst, z_tid.0))
                        .all(can_run_inside_fused_dot)
                    && bb.insts[..index]
                        .iter()
                        .any(|inst| assigns_temp(inst, z_tid.0))
                    && let MirOperand::Place(MirPlace::Temp(lam_tid)) = &args[2].operand
                    && let Some(span) = lam_by_temp.get(&lam_tid.0)
                    && let Some(&(params, body)) = par_lambdas_by_span.get(span)
                    && params.len() == 2
                    && match_reduce_add_expr(body, params[0].local_id, params[1].local_id)
                {
                    reduce_candidates.insert(z_tid.0);
                }
                if !matches!(inst, MirInst::Drop { .. }) {
                    let mut count_op = |op: &MirOperand| {
                        if let MirOperand::Place(MirPlace::Temp(id)) = op
                            && mul_zips.contains(&id.0)
                        {
                            *use_counts.entry(id.0).or_insert(0) += 1;
                        }
                    };
                    if let MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } = inst {
                        match rvalue {
                            MirRvalue::Use(op)
                            | MirRvalue::Unary { operand: op, .. }
                            | MirRvalue::NumericConvert { operand: op, .. }
                            | MirRvalue::UnwrapTry(op)
                            | MirRvalue::PropagateTry(op) => count_op(op),
                            MirRvalue::Binary { left, right, .. }
                            | MirRvalue::StrAppendOwned { left, right } => {
                                count_op(left);
                                count_op(right);
                            }
                            MirRvalue::Call { args, .. } => {
                                args.iter().for_each(|a| count_op(&a.operand));
                            }
                            MirRvalue::ListInit(ops)
                            | MirRvalue::StackListInit(ops)
                            | MirRvalue::TupleInit(ops) => ops.iter().for_each(&mut count_op),
                            MirRvalue::StructInit { fields, .. }
                            | MirRvalue::StackStructInit { fields, .. }
                            | MirRvalue::AllocAt { fields, .. } => {
                                fields.iter().for_each(|(_, op)| count_op(op));
                            }
                            _ => {}
                        }
                    }
                }
            }
            if let MirTerminator::Return {
                value: Some(MirOperand::Place(MirPlace::Temp(id))),
            } = &bb.terminator
                && mul_zips.contains(&id.0)
            {
                *use_counts.entry(id.0).or_insert(0) += 1;
            }
        }
        reduce_candidates
            .into_iter()
            .filter(|id| use_counts.get(id).copied() == Some(1))
            .collect()
    };
    FusedDotState {
        par_lambdas_by_span,
        par_lambda_temps: HashMap::new(),
        fused_dot_temps,
        fused_dot_inputs: None,
        fused_dot_drops: Vec::new(),
    }
}

/// Declares all runtime, release-plan, adapter, core, FFI, and user callee references inside
/// `func` in the exact deterministic order required by the persistent function cache (DESIGN-CG-007).
#[allow(clippy::too_many_arguments)]
pub(super) fn declare_body_refs<M: Module>(
    module: &mut M,
    func: &mut cranelift_codegen::ir::Function,
    config: &BodyConfig<'_>,
    rt_funcs: &RtFuncs,
    map_descriptors: &mut MapDescriptorCache,
    adapters: PreparedAdapters,
) -> Result<BodyRefs, String> {
    let cfg = config.cfg;
    let meta = config.meta;
    let ptr_ty = config.ptr_ty;

    let rt = rt_funcs.import_into(module, func);

    // Heap fields and list elements overwritten in place, plus heap fields released when
    // `DropReuse` reuses a record, are dropped through `emit_value_drop` even when no local
    // or temp of their type appears in the body (e.g. `b.status = none`).
    let displaced_drop_types: Vec<Ty> = cfg
        .blocks
        .iter()
        .flat_map(|bb| &bb.insts)
        .flat_map(|inst| match inst {
            MirInst::Assign {
                place: place @ (MirPlace::Field { .. } | MirPlace::Index { .. }),
                ..
            } => jit_ownership::cfg_place_ty(cfg, meta, place)
                .filter(avocet_mir::needs_rc)
                .into_iter()
                .collect::<Vec<_>>(),
            MirInst::Assign {
                rvalue: MirRvalue::DropReuse { type_name, .. },
                ..
            } => meta
                .struct_by_name
                .get(type_name.as_str())
                .into_iter()
                .flat_map(|&id| &meta.structs[id].fields)
                .filter(|f| avocet_mir::needs_rc(&f.ty))
                .map(|f| f.ty.clone())
                .collect(),
            _ => Vec::new(),
        })
        .chain(
            cfg.params
                .iter()
                .filter(|p| p.is_mut && avocet_mir::needs_rc(&p.ty))
                .map(|p| p.ty.clone()),
        )
        .collect();
    // Collect every concrete managed type that `emit_value_drop` may release in deterministic
    // sorted order (DESIGN-CG-007) and compile its `ReleasePlan` function once per module.
    let mut candidate_drops: BTreeMap<String, Ty> = BTreeMap::new();
    let mut register_drop_ty = |ty: &Ty| {
        if avocet_mir::needs_rc(ty) {
            candidate_drops
                .entry(ty.to_string())
                .or_insert_with(|| ty.clone());
        }
    };
    for ty in cfg
        .blocks
        .iter()
        .flat_map(|bb| &bb.insts)
        .filter_map(|inst| match inst {
            MirInst::Drop { ty, .. } | MirInst::MakeUnique { ty, .. } => Some(ty),
            _ => None,
        })
        .chain(displaced_drop_types.iter())
        .chain(cfg.locals.iter().map(|l| &l.ty))
        .chain(cfg.temps.iter().map(|t| &t.ty))
        .chain(cfg.params.iter().map(|p| &p.ty))
        .chain(std::iter::once(&cfg.return_type))
    {
        register_drop_ty(ty);
    }
    // Expand transitive child types from each root `ReleasePlan` (field reads, list/map
    // indexing, `MakeUnique`, `DropReuse`) so `emit_value_drop` never misses a reachable type.
    let roots: Vec<Ty> = candidate_drops.values().cloned().collect();
    for root_ty in roots {
        if let Ok(plan) = meta.plan_release(&root_ty) {
            for node in &plan.nodes {
                if avocet_mir::needs_rc(&node.ty) {
                    candidate_drops
                        .entry(node.ty.to_string())
                        .or_insert_with(|| node.ty.clone());
                }
            }
        }
    }
    let mut planned_drops: HashMap<String, FuncRef> = HashMap::new();
    for (key, ty) in candidate_drops {
        let plan = meta
            .plan_release(&ty)
            .map_err(|e| format!("unsupported release for '{ty}': {e}"))?;
        let is_inline_fast_path = match &plan.root().release {
            avocet_mir::ReleaseClass::Trivial | avocet_mir::ReleaseClass::Runtime(_) => true,
            avocet_mir::ReleaseClass::List(child) => match &plan.nodes[*child].release {
                avocet_mir::ReleaseClass::Trivial
                | avocet_mir::ReleaseClass::Runtime(
                    avocet_mir::RuntimeRelease::String | avocet_mir::RuntimeRelease::Closure,
                ) => true,
                avocet_mir::ReleaseClass::List(inner) => matches!(
                    plan.nodes[*inner].release,
                    avocet_mir::ReleaseClass::Trivial
                        | avocet_mir::ReleaseClass::Runtime(avocet_mir::RuntimeRelease::String)
                ),
                _ => false,
            },
            _ => false,
        };
        if !is_inline_fast_path {
            let release_id =
                map_descriptors.get_or_define_release(module, rt_funcs, meta, &ty, ptr_ty)?;
            planned_drops.insert(key, module.declare_func_in_func(release_id, func));
        }
    }
    let mut callee_refs: HashMap<String, FuncRef> = HashMap::new();
    let mut core_refs: HashMap<&'static str, FuncRef> = HashMap::new();
    let mut c_refs: HashMap<String, jit_ffi::ForeignRef> = HashMap::new();
    let closure_refs: HashMap<_, _> = adapters
        .closure_adapters
        .into_iter()
        .map(|(name, (id, env))| {
            let adapter = module.declare_func_in_func(id, func);
            let env = env.map(|(data, layout)| (module.declare_data_in_func(data, func), layout));
            (name, (adapter, env))
        })
        .collect();
    let spawn_refs: HashMap<_, _> = adapters
        .spawn_adapters
        .into_iter()
        .map(|(name, (poll, cleanup))| {
            (
                name,
                (
                    module.declare_func_in_func(poll, func),
                    module.declare_func_in_func(cleanup, func),
                ),
            )
        })
        .collect();
    for symbol in [
        "avocet_py_object_drop",
        "avocet_py_error_drop",
        "avocet_map_len",
        "avocet_map_new_v1",
        "avocet_map_insert_owned_v1",
        "avocet_map_get_owned_v1",
        "avocet_map_iter_begin_v1",
        "avocet_map_iter_end_v1",
        "avocet_map_iter_next_v1",
        "avocet_map_lookup_borrowed_v1",
        "avocet_map_copy_v1",
        "avocet_map_cow_owned_v1",
        "avocet_map_drop_v1",
        "avocet_arena_new_v1",
        "avocet_arena_drop",
        "avocet_optional_str_drop",
        "avocet_json_encode",
        "avocet_json_decode",
        "avocet_http_get_json",
        "avocet_net_drop",
        "avocet_db_drop",
        "avocet_tensor_drop",
        "avocet_list_drop_optional_str_lists",
        "avocet_list_drop_str_pairs",
        "avocet_list_drop_sized",
        "avocet_list_drop_closures",
        "avocet_list_insert_bytes",
        "avocet_list_remove_bytes",
        "avocet_closure_new_v1",
        "avocet_closure_entry",
        "avocet_closure_drop",
        "avocet_callback_new",
        "avocet_callback_poll",
        "avocet_callback_release",
        "avocet_task_scope_enter",
        "avocet_task_scope_close",
        "avocet_task_scope_cancel",
        "avocet_task_spawn_words",
        "avocet_task_await_words",
        "avocet_task_timeout_words",
        "avocet_task_timeout_message",
        "avocet_task_restore_trap",
        "avocet_promote_list",
    ] {
        let index = avocet_rt::core_fn_index(symbol).unwrap();
        core_refs.insert(
            symbol,
            module.declare_func_in_func(rt_funcs.core[index], func),
        );
    }
    let cow = jit_cow::CowRefs::from_core(|symbol| {
        let idx = avocet_rt::core_fn_index(symbol)?;
        Some(module.declare_func_in_func(rt_funcs.core[idx], func))
    })?;
    if config.polling {
        // An exit without a value reports whether the task was cancelled, also in a body that
        // has no `await` and so no cancellation checkpoint.
        let symbol = "avocet_task_current_cancelled";
        let idx = avocet_rt::core_fn_index(symbol)
            .ok_or_else(|| format!("runtime symbol '{symbol}' is not in CORE_FNS"))?;
        core_refs.insert(
            symbol,
            module.declare_func_in_func(rt_funcs.core[idx], func),
        );
    }
    for inst in cfg.blocks.iter().flat_map(|bb| &bb.insts) {
        let (MirInst::Assign {
            rvalue: MirRvalue::Call { callee, args },
            ..
        }
        | MirInst::Eval {
            rvalue: MirRvalue::Call { callee, args },
            ..
        }) = inst
        else {
            continue;
        };
        let (normalized, _) = jit_ownership::native_call_parts(cfg, meta, callee, args);
        if let Some((namespace, name)) = avocet_ffi::split_foreign_callee(callee)
            && let Some(foreign) = meta
                .foreign_fns
                .get(&(namespace.to_string(), name.to_string()))
        {
            let one = HashMap::from([((namespace.to_string(), name.to_string()), foreign.clone())]);
            let refs = jit_ffi::foreign_refs(module, func, &one);
            c_refs.insert(
                callee.clone(),
                refs.into_values().next().expect("one import"),
            );
            continue;
        }
        if let Some(("scope", target)) = jit_task::closure_call(callee) {
            let &(id, _) = meta
                .cfg_callees
                .get(target)
                .ok_or("missing native scope body")?;
            callee_refs.insert(target.to_string(), module.declare_func_in_func(id, func));
            continue;
        }
        let symbols: Vec<&'static str> = if normalized == "task.is_cancelled" {
            vec!["avocet_task_current_cancelled"]
        } else if let Some(method) = normalized.strip_prefix('.') {
            jit_ownership::CORE_RECEIVERS
                .iter()
                .filter_map(|recv| jit_ownership::native_method(recv, method))
                .flat_map(|(kind, ..)| kind.symbol().into_iter().chain(kind.word_symbol()))
                .collect()
        } else {
            jit_ownership::native_sys_call(&normalized)
                .and_then(|op| op.symbol())
                .into_iter()
                .collect()
        };
        if normalized.starts_with('.') || !symbols.is_empty() {
            for symbol in symbols {
                if !core_refs.contains_key(symbol) {
                    let idx = avocet_rt::core_fn_index(symbol)
                        .ok_or_else(|| format!("runtime symbol '{symbol}' is not in CORE_FNS"))?;
                    let id = rt_funcs.core[idx];
                    core_refs.insert(symbol, module.declare_func_in_func(id, func));
                }
            }
        } else if let Some(&(id, _)) = meta.cfg_callees.get(&normalized)
            && !callee_refs.contains_key(&normalized)
        {
            let func_ref = module.declare_func_in_func(id, func);
            callee_refs.insert(normalized, func_ref);
        }
    }

    for name in avocet_mir::value_eq_glue::map_equality_callees(cfg) {
        if let Some(&(id, _)) = meta.cfg_callees.get(&name)
            && !callee_refs.contains_key(&name)
        {
            let func_ref = module.declare_func_in_func(id, func);
            callee_refs.insert(name, func_ref);
        }
    }

    Ok(BodyRefs {
        rt,
        cow,
        planned_drops,
        callee_refs,
        core_refs,
        c_refs,
        closure_refs,
        spawn_refs,
    })
}

fn assigns_temp(inst: &MirInst, temp: usize) -> bool {
    matches!(inst, MirInst::Assign { place: MirPlace::Temp(id), .. } if id.0 == temp)
}

/// Can `inst` run between the `zip_map` and the reduce of a fused dot product? It may only
/// release values or compute a new temporary: calls and writes could change the inputs, and a
/// call could also suspend the task.
fn can_run_inside_fused_dot(inst: &MirInst) -> bool {
    match inst {
        MirInst::Drop { .. } | MirInst::StorageLive { .. } | MirInst::StorageDead { .. } => true,
        MirInst::Assign {
            place: MirPlace::Temp(_),
            rvalue,
            ..
        } => matches!(
            rvalue,
            MirRvalue::Lambda { .. }
                | MirRvalue::Use(_)
                | MirRvalue::Unary { .. }
                | MirRvalue::Binary { .. }
                | MirRvalue::NumericConvert { .. }
        ),
        _ => false,
    }
}
