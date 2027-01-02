//! Contract and struct `invariant` lowering for MIR → `avocet` MLIR lowering.

use avocet_mir::{ContractCheckKind, MirOperand};

use super::FnLowerer;
use crate::dialect::{MlirAttr, MlirOp, MlirType, MlirValue};

impl FnLowerer<'_> {
    /// A condition that this pipeline only shows, by its source text.
    fn opaque_condition(&mut self, expr: &str, ops: &mut Vec<MlirOp>) -> MlirValue {
        let res = self.fresh_val();
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.contract_cond".to_string(),
            result: Some((res.clone(), MlirType::I1)),
            operands: Vec::new(),
            attrs: vec![("expr".to_string(), MlirAttr::Str(expr.trim().to_string()))],
        });
        res
    }

    /// Lowers one contract check: an `avocet.assume` for a `requires` of this function, and an
    /// `avocet.assert` for the others.
    pub(super) fn lower_contract_check(
        &mut self,
        kind: &ContractCheckKind,
        condition: &str,
        operand: Option<&MirOperand>,
        target: Option<&str>,
        site: Option<(u32, u32)>,
        ops: &mut Vec<MlirOp>,
    ) {
        let cond_v = match operand {
            Some(operand) => {
                let (value, ty) = self.lower_operand(operand, ops);
                self.coerce_type(value, &ty, &MlirType::I1, ops)
            }
            None => self.opaque_condition(condition, ops),
        };
        // A `requires` of a built-in function is checked at the call.
        let at_call = *kind == ContractCheckKind::Requires && target.is_some();
        match kind {
            ContractCheckKind::Requires => {
                if self.wasm || at_call {
                    ops.push(MlirOp::AvocetAssert {
                        cond: cond_v.clone(),
                        contract_kind: "requires".to_string(),
                        expr_text: condition.to_string(),
                        site,
                    });
                }
                // `contract_opt` reads an assumption as a fact about the whole
                // block and the parameters of this function. A check at a call is
                // neither: it names the callee's parameters.
                if !at_call {
                    ops.push(MlirOp::AvocetAssume {
                        cond: cond_v,
                        contract_kind: "requires".to_string(),
                        expr_text: condition.to_string(),
                        site,
                    });
                }
            }
            ContractCheckKind::Ensures => {
                ops.push(MlirOp::AvocetAssert {
                    cond: cond_v,
                    contract_kind: "ensures".to_string(),
                    expr_text: condition.to_string(),
                    site,
                });
            }
            ContractCheckKind::Invariant { struct_name, phase } => {
                ops.push(MlirOp::AvocetAssert {
                    cond: cond_v,
                    contract_kind: format!("invariant:{struct_name}@{phase}"),
                    expr_text: condition.to_string(),
                    site,
                });
            }
            ContractCheckKind::Assert => {
                ops.push(MlirOp::AvocetAssert {
                    cond: cond_v,
                    contract_kind: "assert".to_string(),
                    expr_text: condition.to_string(),
                    site,
                });
            }
        }
    }
}
