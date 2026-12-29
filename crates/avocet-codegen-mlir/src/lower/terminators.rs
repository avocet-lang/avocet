//! CFG terminator and match-dispatch block lowering for MIR → `avocet` MLIR lowering.

use avocet_mir::{BlockId, MirOperand};

use super::FnLowerer;
use crate::dialect::{MlirAttr, MlirBlock, MlirOp, MlirTerminator, MlirType};

pub(super) fn lower_switch_match(
    lowerer: &mut FnLowerer<'_>,
    bb_idx: usize,
    scrutinee: &MirOperand,
    arms: &[(String, BlockId)],
    otherwise: Option<BlockId>,
    ops: &mut Vec<MlirOp>,
) -> MlirTerminator {
    if arms.is_empty() {
        return match otherwise {
            Some(target) => MlirTerminator::Br {
                target: format!("bb{}", target.0),
            },
            None => match lowerer.return_ty.clone() {
                Some(rty) => {
                    let v = lowerer.emit_default_value(&rty, ops);
                    MlirTerminator::Return {
                        value: Some((v, rty)),
                    }
                }
                None => MlirTerminator::Return { value: None },
            },
        };
    }

    if arms.len() == 1 && otherwise.is_none() {
        return MlirTerminator::Br {
            target: format!("bb{}", arms[0].1.0),
        };
    }

    let (scrut_v, scrut_ty) = lowerer.lower_operand(scrutinee, ops);
    let fallback_label = match otherwise {
        Some(target) => format!("bb{}", target.0),
        None => format!("bb{}", arms.last().unwrap().1.0),
    };

    let check_count = if otherwise.is_some() {
        arms.len()
    } else {
        arms.len() - 1
    };

    // Emit the first arm check in the current block, and chain remaining arm checks into
    // synthetic dispatch blocks `bb{bb_idx}_match_{i}`.
    let first_cond = lowerer.fresh_val();
    ops.push(MlirOp::AvocetGeneric {
        op_name: "avocet.match_pattern".to_string(),
        result: Some((first_cond.clone(), MlirType::I1)),
        operands: vec![(scrut_v.clone(), scrut_ty.clone())],
        attrs: vec![("pattern".to_string(), MlirAttr::Str(arms[0].0.clone()))],
    });
    let first_else = if check_count == 1 {
        fallback_label.clone()
    } else {
        format!("bb{bb_idx}_match_1")
    };

    for (i, (pat, target_bb)) in arms.iter().enumerate().take(check_count).skip(1) {
        let mut d_ops = Vec::new();
        let cond = lowerer.fresh_val();
        d_ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.match_pattern".to_string(),
            result: Some((cond.clone(), MlirType::I1)),
            operands: vec![(scrut_v.clone(), scrut_ty.clone())],
            attrs: vec![("pattern".to_string(), MlirAttr::Str(pat.clone()))],
        });
        let next_else = if i + 1 == check_count {
            fallback_label.clone()
        } else {
            format!("bb{bb_idx}_match_{}", i + 1)
        };
        lowerer.extra_blocks.push(MlirBlock {
            label: format!("bb{bb_idx}_match_{i}"),
            ops: d_ops,
            terminator: MlirTerminator::CondBr {
                cond,
                then_target: format!("bb{}", target_bb.0),
                else_target: next_else,
            },
        });
    }

    MlirTerminator::CondBr {
        cond: first_cond,
        then_target: format!("bb{}", arms[0].1.0),
        else_target: first_else,
    }
}
