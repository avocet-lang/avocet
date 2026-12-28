//! Slot-use analysis and direct-list parameter helpers for MIR → `avocet` MLIR lowering.

use std::collections::{HashMap, HashSet};

use avocet_hir::Ty;
use avocet_mir::{MirCfgBody, MirInst, MirOperand, MirPlace, MirRvalue, ParamOwnership};

use super::{DirectListParams, SlotKey};

/// Finds the [`DirectListParams`] of `bodies`. MIR marks every operation that can replace the
/// list of a variable: assignment, `make_unique`, a `mut` method such as `push`, and a `mut`
/// argument of a function that itself replaces it.
pub(super) fn direct_list_params(bodies: &[&MirCfgBody]) -> DirectListParams {
    let mut direct: DirectListParams = bodies
        .iter()
        .flat_map(|cfg| {
            cfg.params
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    p.ownership == ParamOwnership::MutRef
                        && matches!(&p.ty, Ty::List(elem) if **elem == Ty::I64)
                })
                .map(|(i, _)| (cfg.name.clone(), i))
        })
        .collect();
    loop {
        let replaced: Vec<_> = bodies
            .iter()
            .flat_map(|cfg| {
                cfg.params
                    .iter()
                    .enumerate()
                    .map(move |(i, p)| (*cfg, i, p))
            })
            .filter(|(cfg, i, _)| direct.contains(&(cfg.name.clone(), *i)))
            .filter(|(cfg, _, p)| replaces_list(cfg, p, &direct))
            .map(|(cfg, i, _)| (cfg.name.clone(), i))
            .collect();
        if replaced.is_empty() {
            return direct;
        }
        for param in replaced {
            direct.remove(&param);
        }
    }
}

/// Whether `cfg` can store another list in its parameter `param`.
fn replaces_list(
    cfg: &MirCfgBody,
    param: &avocet_mir::MirCfgParam,
    direct: &DirectListParams,
) -> bool {
    let (key, name) = (SlotKey::Local(param.local.0), param.name.as_str());
    let rooted = |place: &MirPlace| place_root_slot(place) == Some(key);
    let is_variable = |place: &MirPlace| rooted(place) && !matches!(place, MirPlace::Index { .. });
    let replaced_by = |rvalue: &MirRvalue| match rvalue {
        MirRvalue::Call { callee, args } => {
            // The receiver of a built-in method is its first argument (`.push`) or is named by
            // the callee (`xs.push`).
            let mutating = callee
                .rsplit_once('.')
                .filter(|(_, method)| avocet_mir::MUTATING_METHODS.contains(method));
            mutating.is_some_and(|(receiver, _)| receiver == name)
                || args.iter().enumerate().any(|(i, arg)| {
                    (arg.pass_by_mut || i == 0 && mutating.is_some())
                        && matches!(&arg.operand, MirOperand::Place(place) if rooted(place))
                        && !direct.contains(&(callee.clone(), i))
                })
        }
        MirRvalue::DropReuse { place, .. } => rooted(place),
        _ => false,
    };
    cfg.blocks
        .iter()
        .flat_map(|bb| &bb.insts)
        .any(|inst| match inst {
            MirInst::Assign { place, rvalue, .. } => is_variable(place) || replaced_by(rvalue),
            MirInst::CompoundAssign { place, .. } => is_variable(place),
            MirInst::Eval { rvalue, .. } => replaced_by(rvalue),
            MirInst::MakeUnique { place, .. } => rooted(place),
            _ => false,
        })
}

pub(super) fn place_root_slot(place: &MirPlace) -> Option<SlotKey> {
    match place {
        MirPlace::Local { id, .. } => Some(SlotKey::Local(id.0)),
        MirPlace::Temp(t) => Some(SlotKey::Temp(t.0)),
        MirPlace::ReturnSlot => Some(SlotKey::ReturnSlot),
        MirPlace::Field { base, .. } | MirPlace::Index { base, .. } => place_root_slot(base),
    }
}

pub(super) fn collect_operand_slot_uses(
    op: &MirOperand,
    bb_idx: usize,
    used_blocks: &mut HashMap<SlotKey, HashSet<usize>>,
) {
    if let MirOperand::Place(p) = op {
        if let Some(k) = place_root_slot(p) {
            used_blocks.entry(k).or_default().insert(bb_idx);
        }
        if let MirPlace::Index { index, .. } = p {
            collect_operand_slot_uses(index, bb_idx, used_blocks);
        }
    }
}

pub(super) fn collect_rvalue_slot_uses(
    rvalue: &MirRvalue,
    bb_idx: usize,
    used_blocks: &mut HashMap<SlotKey, HashSet<usize>>,
) {
    match rvalue {
        MirRvalue::Use(op)
        | MirRvalue::Unary { operand: op, .. }
        | MirRvalue::NumericConvert { operand: op, .. }
        | MirRvalue::FloatUnary { operand: op, .. }
        | MirRvalue::UnwrapTry(op)
        | MirRvalue::PropagateTry(op)
        | MirRvalue::IterNext(op)
        | MirRvalue::VariantTag(op)
        | MirRvalue::VariantField { operand: op, .. } => {
            collect_operand_slot_uses(op, bb_idx, used_blocks)
        }
        MirRvalue::Binary { left, right, .. }
        | MirRvalue::FloatMinMax { left, right, .. }
        | MirRvalue::Shift { left, right, .. }
        | MirRvalue::StrAppendOwned { left, right } => {
            collect_operand_slot_uses(left, bb_idx, used_blocks);
            collect_operand_slot_uses(right, bb_idx, used_blocks);
        }
        MirRvalue::Call { args, .. } => {
            for a in args {
                collect_operand_slot_uses(&a.operand, bb_idx, used_blocks);
            }
        }
        MirRvalue::StructInit { fields, .. } | MirRvalue::StackStructInit { fields, .. } => {
            for (_, op) in fields {
                collect_operand_slot_uses(op, bb_idx, used_blocks);
            }
        }
        MirRvalue::ListInit(ops)
        | MirRvalue::StackListInit(ops)
        | MirRvalue::TupleInit(ops)
        | MirRvalue::StringInterp { parts: ops, .. } => {
            for op in ops {
                collect_operand_slot_uses(op, bb_idx, used_blocks);
            }
        }
        MirRvalue::MapInit(entries) => {
            for (k, v) in entries {
                collect_operand_slot_uses(k, bb_idx, used_blocks);
                collect_operand_slot_uses(v, bb_idx, used_blocks);
            }
        }
        MirRvalue::DropReuse { place, .. } => {
            if let Some(k) = place_root_slot(place) {
                used_blocks.entry(k).or_default().insert(bb_idx);
            }
        }
        MirRvalue::AllocAt { token, fields, .. } => {
            if let Some(tok) = token {
                collect_operand_slot_uses(tok, bb_idx, used_blocks);
            }
            for (_, op) in fields {
                collect_operand_slot_uses(op, bb_idx, used_blocks);
            }
        }
        MirRvalue::Lambda { .. } | MirRvalue::AsyncSpawn(_) => {}
    }
}
