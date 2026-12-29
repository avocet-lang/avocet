//! CFG terminator and match-dispatch block lowering for MIR → `avocet` MLIR lowering.

use avocet_hir::Ty;
use avocet_mir::{BlockId, MirOperand, MirTerminator};

use super::FnLowerer;
use crate::dialect::{MlirAttr, MlirBlock, MlirOp, MlirTerminator, MlirType};

impl FnLowerer<'_> {
    /// Lowers the terminator of block `bb_idx`. A `match` adds its dispatch blocks to
    /// `extra_blocks`.
    pub(super) fn lower_terminator(
        &mut self,
        bb_idx: usize,
        terminator: &MirTerminator,
        async_poll_frame: bool,
        ops: &mut Vec<MlirOp>,
    ) -> MlirTerminator {
        match terminator {
            MirTerminator::Goto { target } => MlirTerminator::Br {
                target: format!("bb{}", target.0),
            },
            MirTerminator::SwitchBool {
                cond,
                then_bb,
                else_bb,
            } => {
                let (cv, cty) = self.lower_operand(cond, ops);
                let c_bool = self.coerce_type(cv, &cty, &MlirType::I1, ops);
                MlirTerminator::CondBr {
                    cond: c_bool,
                    then_target: format!("bb{}", then_bb.0),
                    else_target: format!("bb{}", else_bb.0),
                }
            }
            MirTerminator::SwitchTry {
                scrutinee,
                ok_bb,
                err_bb,
            } => {
                let (sv, sty) = self.lower_operand(scrutinee, ops);
                let is_ok = self.fresh_val();
                let optional = match scrutinee {
                    MirOperand::Place(place) => {
                        matches!(self.place_avo_ty(place), Some(Ty::Optional(_)))
                    }
                    MirOperand::ConstNone => true,
                    _ => false,
                };
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.try_is_ok".to_string(),
                    result: Some((is_ok.clone(), MlirType::I1)),
                    operands: vec![(sv, sty)],
                    attrs: if self.wasm || self.native_release {
                        vec![("optional".into(), MlirAttr::Bool(optional))]
                    } else {
                        vec![]
                    },
                });
                MlirTerminator::CondBr {
                    cond: is_ok,
                    then_target: format!("bb{}", ok_bb.0),
                    else_target: format!("bb{}", err_bb.0),
                }
            }
            MirTerminator::SwitchReuse {
                token,
                reuse_bb,
                cow_bb,
            } => {
                let (tv, tty) = self.lower_operand(token, ops);
                let tok = self.coerce_type(tv, &tty, &MlirType::AvocetReuseToken, ops);
                let is_valid = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.token_is_valid".to_string(),
                    result: Some((is_valid.clone(), MlirType::I1)),
                    operands: vec![(tok, MlirType::AvocetReuseToken)],
                    attrs: Vec::new(),
                });
                MlirTerminator::CondBr {
                    cond: is_valid,
                    then_target: format!("bb{}", reuse_bb.0),
                    else_target: format!("bb{}", cow_bb.0),
                }
            }
            MirTerminator::SwitchMatch {
                scrutinee,
                arms,
                otherwise,
            } => lower_switch_match(self, bb_idx, scrutinee, arms, *otherwise, ops),
            MirTerminator::Return { value } => match (&self.return_ty.clone(), value) {
                (Some(rty), Some(op)) => {
                    let (v, vty) = self.lower_operand(op, ops);
                    let signed = self.operand_signed(op);
                    let rv = self.coerce_int(v, &vty, rty, signed, ops);
                    MlirTerminator::Return {
                        value: Some((rv, rty.clone())),
                    }
                }
                (Some(rty), None) => {
                    if async_poll_frame {
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.async_exit_none".to_string(),
                            result: None,
                            operands: Vec::new(),
                            attrs: Vec::new(),
                        });
                    }
                    let v = self.emit_default_value(rty, ops);
                    MlirTerminator::Return {
                        value: Some((v, rty.clone())),
                    }
                }
                (None, _) => MlirTerminator::Return { value: None },
            },
            MirTerminator::Unreachable => {
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.trap".to_string(),
                    result: None,
                    operands: Vec::new(),
                    attrs: vec![(
                        "reason".to_string(),
                        MlirAttr::Str("unreachable".to_string()),
                    )],
                });
                match self.return_ty.clone() {
                    Some(rty) => {
                        let v = self.emit_default_value(&rty, ops);
                        MlirTerminator::Return {
                            value: Some((v, rty)),
                        }
                    }
                    None => MlirTerminator::Return { value: None },
                }
            }
        }
    }
}

fn lower_switch_match(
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
