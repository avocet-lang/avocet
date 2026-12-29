//! Contract and struct `invariant` lowering for MIR → `avocet` MLIR lowering.

use avocet_hir::{HirExpr, HirExprKind, Ty};
use avocet_mir::{ContractCheckKind, MirOperand, MirPlace};
use avocet_parser::{BinaryOp, UnaryOp};

use super::consts::literal_word;
use super::layout::int_signed;
use super::{FnLowerer, ty_to_mlir};
use crate::dialect::{
    ArithFloatBinOp, ArithIntBinOp, CmpIPred, MlirAttr, MlirOp, MlirType, MlirValue,
};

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

    /// Lowers the typed condition of an `invariant` to an `i1`, or `None` (and no operations)
    /// when it uses a form without a lowering here: literals, the fields of the record,
    /// `str.len`, arithmetic, comparisons, `and`/`or`/`not` and negation are lowered. Integer
    /// `/` and `%` keep their zero-divisor checks.
    fn lower_invariant_condition(
        &mut self,
        expr: &HirExpr,
        ops: &mut Vec<MlirOp>,
    ) -> Option<MlirValue> {
        let mut scratch = Vec::new();
        let saved = self.next_ssa;
        match self.lower_invariant_expr(expr, &mut scratch) {
            Some((value, MlirType::I1)) => {
                ops.extend(scratch);
                Some(value)
            }
            _ => {
                self.next_ssa = saved;
                None
            }
        }
    }

    fn lower_invariant_expr(
        &mut self,
        expr: &HirExpr,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        match &expr.kind {
            HirExprKind::IntLit(text) => {
                let value = literal_word(text);
                let res = self.fresh_val();
                ops.push(MlirOp::ConstInt {
                    result: res.clone(),
                    value,
                    ty: MlirType::I64,
                });
                Some((res, MlirType::I64))
            }
            HirExprKind::FloatLit(text) => {
                let ty = ty_to_mlir(&expr.ty);
                if !matches!(ty, MlirType::F32 | MlirType::F64) {
                    return None;
                }
                let res = self.fresh_val();
                ops.push(MlirOp::ConstFloat {
                    result: res.clone(),
                    raw: text.replace('_', ""),
                    ty: ty.clone(),
                });
                Some((res, ty))
            }
            HirExprKind::BoolLit(value) => {
                let res = self.fresh_val();
                ops.push(MlirOp::ConstBool {
                    result: res.clone(),
                    value: *value,
                });
                Some((res, MlirType::I1))
            }
            HirExprKind::StringLit(value) if self.native_release => {
                Some(self.lower_operand(&MirOperand::ConstStr(value.clone()), ops))
            }
            HirExprKind::NoneLit if self.native_release => {
                let ty = ty_to_mlir(&expr.ty);
                Some(self.lower_typed_operand(&MirOperand::ConstNone, Some(&ty), ops))
            }
            HirExprKind::ConstRef { name, .. } => {
                let (_, _, literal) = self.const_literals.iter().find(|(n, ..)| n == name)?;
                Some(self.lower_operand(&literal.clone(), ops))
            }
            // Locals name fields of the checked record, not function locals.
            HirExprKind::Local(id) => self.invariant_field(id.0, ops),
            HirExprKind::Field { base, field, .. }
                if self.native_release && field == "len" && base.ty == Ty::Str =>
            {
                let base = self.lower_invariant_expr(base, ops)?;
                let result = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.len".into(),
                    result: Some((result.clone(), MlirType::I64)),
                    operands: vec![base],
                    attrs: Vec::new(),
                });
                Some((result, MlirType::I64))
            }
            HirExprKind::Unary { op, operand } => {
                let (value, ty) = self.lower_invariant_expr(operand, ops)?;
                if self.native_release && *op == UnaryOp::BitNot && ty == MlirType::I64 {
                    let mask = match operand.ty {
                        Ty::U8 => i64::from(u8::MAX),
                        Ty::U16 => i64::from(u16::MAX),
                        Ty::U32 => i64::from(u32::MAX),
                        _ => -1,
                    };
                    let bits = self.fresh_val();
                    let res = self.fresh_val();
                    ops.push(MlirOp::ConstInt {
                        result: bits.clone(),
                        value: mask,
                        ty: ty.clone(),
                    });
                    ops.push(MlirOp::ArithIntBin {
                        result: res.clone(),
                        op: ArithIntBinOp::XorI,
                        lhs: value,
                        rhs: bits,
                        ty: ty.clone(),
                    });
                    return Some((res, ty));
                }
                if *op == UnaryOp::Neg && matches!(ty, MlirType::F32 | MlirType::F64) {
                    if self.native_release {
                        let res = self.fresh_val();
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.float_neg".into(),
                            result: Some((res.clone(), ty.clone())),
                            operands: vec![(value, ty.clone())],
                            attrs: Vec::new(),
                        });
                        return Some((res, ty));
                    }
                    let zero = self.fresh_val();
                    ops.push(MlirOp::ConstFloat {
                        result: zero.clone(),
                        raw: "0.0".to_string(),
                        ty: ty.clone(),
                    });
                    let res = self.fresh_val();
                    ops.push(MlirOp::ArithFloatBin {
                        result: res.clone(),
                        op: ArithFloatBinOp::SubF,
                        lhs: zero,
                        rhs: value,
                        ty: ty.clone(),
                    });
                    return Some((res, ty));
                }
                let (rhs_op, lhs) = match (op, &ty) {
                    (UnaryOp::Not, MlirType::I1) => (ArithIntBinOp::XorI, (true, MlirType::I1)),
                    (UnaryOp::Neg, MlirType::I64) => (ArithIntBinOp::SubI, (false, MlirType::I64)),
                    _ => return None,
                };
                let konst = self.fresh_val();
                ops.push(match lhs {
                    (true, _) => MlirOp::ConstBool {
                        result: konst.clone(),
                        value: true,
                    },
                    (false, ty) => MlirOp::ConstInt {
                        result: konst.clone(),
                        value: 0,
                        ty,
                    },
                });
                if *op == UnaryOp::Neg && (self.native_release || self.wasm) {
                    let signed = int_signed(&operand.ty);
                    let (konst, value) =
                        self.guard_invariant_operands(BinaryOp::Sub, konst, value, ops);
                    let (res, ty) = self.lower_binop(
                        BinaryOp::Sub,
                        (konst, ty.clone()),
                        (value, ty),
                        [signed; 2],
                        ops,
                    );
                    if let Some((min, max)) = expr.ty.narrow_int_range() {
                        self.int_range_assert(&res, min, CmpIPred::Sge, &expr.ty, ops);
                        self.int_range_assert(&res, max, CmpIPred::Sle, &expr.ty, ops);
                    }
                    return Some((res, ty));
                }
                let res = self.fresh_val();
                let (l, r) = if rhs_op == ArithIntBinOp::XorI {
                    (value, konst)
                } else {
                    (konst, value)
                };
                ops.push(MlirOp::ArithIntBin {
                    result: res.clone(),
                    op: rhs_op,
                    lhs: l,
                    rhs: r,
                    ty: ty.clone(),
                });
                Some((res, ty))
            }
            HirExprKind::Binary { op, left, right } => {
                // This lowering evaluates both operands. Preserve short-circuit semantics by
                // rejecting logical invariants until they have control-flow lowering.
                if self.wasm && matches!(op, BinaryOp::And | BinaryOp::Or) {
                    return None;
                }
                if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
                    let left_none = matches!(left.kind, HirExprKind::NoneLit);
                    let right_none = matches!(right.kind, HirExprKind::NoneLit);
                    if left_none && right_none {
                        let res = self.fresh_val();
                        ops.push(MlirOp::ConstBool {
                            result: res.clone(),
                            value: *op == BinaryOp::Eq,
                        });
                        return Some((res, MlirType::I1));
                    }
                    if left_none || right_none {
                        let other = if left_none { right } else { left };
                        if matches!(&other.ty, Ty::Optional(_)) {
                            let (val, ty) = self.lower_invariant_expr(other, ops)?;
                            let res = self.fresh_val();
                            ops.push(MlirOp::AvocetGeneric {
                                op_name: "avocet.none_eq".into(),
                                result: Some((res.clone(), MlirType::I1)),
                                operands: vec![(val, ty.clone())],
                                attrs: vec![
                                    ("two_word".into(), MlirAttr::Bool(ty == MlirType::I128)),
                                    ("negate".into(), MlirAttr::Bool(*op == BinaryOp::Ne)),
                                ],
                            });
                            return Some((res, MlirType::I1));
                        }
                    }
                }
                let (mut lv, mut lty) = self.lower_invariant_expr(left, ops)?;
                let outer_guard = self.invariant_guard.clone();
                if matches!(op, BinaryOp::And | BinaryOp::Or)
                    && lty == MlirType::I1
                    && int_op_may_trap(right)
                {
                    self.invariant_guard =
                        Some(self.invariant_right_guard(*op, &lv, outer_guard.clone(), ops));
                }
                let lowered_right = self.lower_invariant_expr(right, ops);
                self.invariant_guard = outer_guard;
                let (mut rv, mut rty) = lowered_right?;
                if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                    && !avocet_hir::has_primitive_equality(&left.ty)
                {
                    // DESIGN-FE-003: the same generated equality function the body calls.
                    let callee = avocet_mir::value_eq_glue::eq_function_name(&left.ty);
                    if !matches!(self.fn_ret_tys.get(&callee), Some(Some(MlirType::I1))) {
                        return None;
                    }
                    let equal = self.fresh_val();
                    ops.push(MlirOp::FuncCall {
                        result: Some((equal.clone(), MlirType::I1)),
                        callee,
                        args: vec![(lv, lty), (rv, rty)],
                    });
                    if *op == BinaryOp::Eq {
                        return Some((equal, MlirType::I1));
                    }
                    let truth = self.fresh_val();
                    ops.push(MlirOp::ConstBool {
                        result: truth.clone(),
                        value: true,
                    });
                    let res = self.fresh_val();
                    ops.push(MlirOp::ArithIntBin {
                        result: res.clone(),
                        op: ArithIntBinOp::XorI,
                        lhs: equal,
                        rhs: truth,
                        ty: MlirType::I1,
                    });
                    return Some((res, MlirType::I1));
                }
                // WASM reads a narrow integer in its own width; `Id<T>` and `Id<T>?` are the
                // two words of an `i128`, which only `==`/`!=` compare.
                let scalar = |ty: &MlirType| {
                    matches!(
                        ty,
                        MlirType::I1
                            | MlirType::I8
                            | MlirType::I16
                            | MlirType::I32
                            | MlirType::I64
                            | MlirType::F32
                            | MlirType::F64
                    )
                };
                let narrow =
                    |ty: &MlirType| matches!(ty, MlirType::I8 | MlirType::I16 | MlirType::I32);
                let comparison = matches!(
                    op,
                    BinaryOp::Eq
                        | BinaryOp::Ne
                        | BinaryOp::Lt
                        | BinaryOp::Le
                        | BinaryOp::Gt
                        | BinaryOp::Ge
                );
                // A literal is an `i64`: compare it with a narrow integer in that width.
                if comparison && narrow(&lty) && rty == MlirType::I64 {
                    lv = self.coerce_int(lv, &lty, &rty, int_signed(&left.ty), ops);
                    lty = MlirType::I64;
                } else if comparison && narrow(&rty) && lty == MlirType::I64 {
                    rv = self.coerce_int(rv, &rty, &lty, int_signed(&right.ty), ops);
                    rty = MlirType::I64;
                }
                let supported = match op {
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
                        lty == rty && matches!(lty, MlirType::I64 | MlirType::F32 | MlirType::F64)
                    }
                    BinaryOp::Mod => lty == MlirType::I64 && rty == MlirType::I64,
                    BinaryOp::Eq | BinaryOp::Ne if lty == MlirType::I128 => lty == rty,
                    BinaryOp::Eq
                    | BinaryOp::Ne
                    | BinaryOp::Lt
                    | BinaryOp::Le
                    | BinaryOp::Gt
                    | BinaryOp::Ge => lty == rty && (scalar(&lty) || lty == MlirType::AvocetStr),
                    BinaryOp::And | BinaryOp::Or => lty == MlirType::I1 && rty == MlirType::I1,
                    _ => false,
                };
                if !supported {
                    return None;
                }
                if lty == MlirType::I64
                    && matches!(
                        op,
                        BinaryOp::Add
                            | BinaryOp::Sub
                            | BinaryOp::Mul
                            | BinaryOp::Div
                            | BinaryOp::Mod
                    )
                {
                    (lv, rv) = self.guard_invariant_operands(*op, lv, rv, ops);
                }
                let result = self.lower_binop(
                    *op,
                    (lv, lty),
                    (rv, rty),
                    [int_signed(&left.ty), int_signed(&right.ty)],
                    ops,
                );
                if (self.native_release || self.wasm)
                    && matches!(
                        op,
                        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div
                    )
                    && let Some((min, max)) = expr.ty.narrow_int_range()
                {
                    self.int_range_assert(&result.0, min, CmpIPred::Sge, &expr.ty, ops);
                    self.int_range_assert(&result.0, max, CmpIPred::Sle, &expr.ty, ops);
                }
                Some(result)
            }
            _ => None,
        }
    }

    /// The `i1` under which the right operand of an invariant's `and`/`or` is evaluated: the
    /// left operand allows it, and so does the guard of the enclosing operand.
    fn invariant_right_guard(
        &mut self,
        op: BinaryOp,
        left: &MlirValue,
        outer: Option<MlirValue>,
        ops: &mut Vec<MlirOp>,
    ) -> MlirValue {
        let mut guard = left.clone();
        if op == BinaryOp::Or {
            guard = self.not_i1(&guard, ops);
        }
        let Some(outer) = outer else {
            return guard;
        };
        let res = self.fresh_val();
        ops.push(MlirOp::ArithIntBin {
            result: res.clone(),
            op: ArithIntBinOp::AndI,
            lhs: outer,
            rhs: guard,
            ty: MlirType::I1,
        });
        res
    }

    /// The `i64` operands of an integer operation in an invariant, for a check that must not
    /// trap where `and`/`or` skips it. Both operands of `and`/`or` are lowered in line, which
    /// is unobservable but for these traps, so a skipped operation computes `0 op 0`, or
    /// `0 / 1` for `/` and `%`. Outside a right operand the values are unchanged.
    fn guard_invariant_operands(
        &mut self,
        op: BinaryOp,
        lhs: MlirValue,
        rhs: MlirValue,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirValue) {
        let Some(guard) = self.invariant_guard.clone() else {
            return (lhs, rhs);
        };
        let word = |this: &mut Self, bit: MlirValue, ops: &mut Vec<MlirOp>| {
            this.coerce_int(bit, &MlirType::I1, &MlirType::I64, Some(false), ops)
        };
        let binary = |this: &mut Self, op, lhs, rhs, ops: &mut Vec<MlirOp>| {
            let result = this.fresh_val();
            ops.push(MlirOp::ArithIntBin {
                result: result.clone(),
                op,
                lhs,
                rhs,
                ty: MlirType::I64,
            });
            result
        };
        // All ones where the operation is evaluated, zero where it is skipped.
        let zero = self.fresh_val();
        ops.push(MlirOp::ConstInt {
            result: zero.clone(),
            value: 0,
            ty: MlirType::I64,
        });
        let evaluated = word(self, guard.clone(), ops);
        let mask = binary(self, ArithIntBinOp::SubI, zero, evaluated, ops);
        let lhs = binary(self, ArithIntBinOp::AndI, lhs, mask.clone(), ops);
        let mut rhs = binary(self, ArithIntBinOp::AndI, rhs, mask, ops);
        if matches!(op, BinaryOp::Div | BinaryOp::Mod) {
            let skipped = self.not_i1(&guard, ops);
            let skipped = word(self, skipped, ops);
            rhs = binary(self, ArithIntBinOp::OrI, rhs, skipped, ops);
        }
        (lhs, rhs)
    }

    /// Field `index` of the record whose invariant is being lowered, read as
    /// [`Self::lower_place_read`] reads a field.
    fn invariant_field(
        &mut self,
        index: usize,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        let (record_v, record_ty) = self.invariant_record.clone()?;
        let Ty::Named { name, .. } = &record_ty else {
            return None;
        };
        let field = self.struct_fields.get(name)?.get(index)?.0.clone();
        let field_avo = self.field_avo_ty(&record_ty, &field)?;
        let offset = self.field_offset(&record_ty, &field)?;
        let field_ty = ty_to_mlir(&field_avo);
        let res = self.fresh_val();
        if self.zero_sized(&field_avo) {
            ops.push(MlirOp::ConstInt {
                result: res.clone(),
                value: 0,
                ty: field_ty.clone(),
            });
            return Some((res, field_ty));
        }
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.field_get".to_string(),
            result: Some((res.clone(), field_ty.clone())),
            operands: vec![(record_v, MlirType::AvocetObj)],
            attrs: vec![
                ("offset".to_string(), MlirAttr::Int(offset as i64)),
                ("field".to_string(), MlirAttr::Str(field)),
            ],
        });
        if matches!(field_ty, MlirType::I8 | MlirType::I16 | MlirType::I32)
            && let Some(signed) = int_signed(&field_avo)
        {
            let wide = self.coerce_int(res, &field_ty, &MlirType::I64, Some(signed), ops);
            return Some((wide, MlirType::I64));
        }
        Some((res, field_ty))
    }

    /// The condition of the struct `invariant` of `struct_name` written `text`, over the
    /// record `record` of type `record_ty` (Week 97), or `None` when it has no lowering here.
    fn lower_invariant(
        &mut self,
        struct_name: &str,
        text: &str,
        (record, record_ty): (MlirValue, Ty),
        ops: &mut Vec<MlirOp>,
    ) -> Option<MlirValue> {
        // A generic struct's record is an instance such as `Checked<str>`, which MIR names
        // either way.
        let Ty::Named { name, .. } = &record_ty else {
            return None;
        };
        let base = name.split_once('<').map_or(name.as_str(), |(base, _)| base);
        if base
            != struct_name
                .split_once('<')
                .map_or(struct_name, |(base, _)| base)
        {
            return None;
        }
        let def = self
            .value_layouts
            .struct_def(name)
            .or_else(|| self.value_layouts.struct_def(base))?;
        let condition = def
            .invariants
            .iter()
            .find(|inv| {
                let raw = inv.raw_text.trim();
                raw.strip_prefix("invariant").unwrap_or(raw).trim() == text.trim()
            })?
            .condition
            .clone();
        self.invariant_record = Some((record, record_ty));
        let value = self.lower_invariant_condition(&condition, ops);
        self.invariant_record = None;
        value
    }

    /// Lowers one contract check: an `avocet.assume` for a `requires` of this function, and an
    /// `avocet.assert` for the others.
    pub(super) fn lower_contract_check(
        &mut self,
        kind: &ContractCheckKind,
        condition: &str,
        operand: Option<&MirOperand>,
        target: Option<&str>,
        ops: &mut Vec<MlirOp>,
    ) {
        let cond_v = self.lower_contract_condition(kind, condition, operand, target, ops);
        // A `requires` of a built-in function is checked at the call.
        let at_call = *kind == ContractCheckKind::Requires && target.is_some();
        match kind {
            ContractCheckKind::Requires => {
                if self.wasm || at_call {
                    ops.push(MlirOp::AvocetAssert {
                        cond: cond_v.clone(),
                        contract_kind: "requires".to_string(),
                        expr_text: condition.to_string(),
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
                    });
                }
            }
            ContractCheckKind::Ensures => {
                ops.push(MlirOp::AvocetAssert {
                    cond: cond_v,
                    contract_kind: "ensures".to_string(),
                    expr_text: condition.to_string(),
                });
            }
            ContractCheckKind::Invariant { struct_name, phase } => {
                ops.push(MlirOp::AvocetAssert {
                    cond: cond_v,
                    contract_kind: format!("invariant:{struct_name}@{phase}"),
                    expr_text: condition.to_string(),
                });
            }
            ContractCheckKind::Assert => {
                ops.push(MlirOp::AvocetAssert {
                    cond: cond_v,
                    contract_kind: "assert".to_string(),
                    expr_text: condition.to_string(),
                });
            }
        }
    }

    /// The `i1` that a contract check tests.
    fn lower_contract_condition(
        &mut self,
        kind: &ContractCheckKind,
        condition: &str,
        operand: Option<&MirOperand>,
        target: Option<&str>,
        ops: &mut Vec<MlirOp>,
    ) -> MlirValue {
        // A struct invariant checks the record `operand` holds after a field
        // assignment, or the binding `target` names (Week 97).
        let invariant = match kind {
            ContractCheckKind::Invariant { struct_name, .. }
                if self.native_release || self.wasm =>
            {
                let place = match (operand, target) {
                    (Some(MirOperand::Place(place)), _) => Some(place.clone()),
                    (None, Some("_ret")) => Some(MirPlace::ReturnSlot),
                    (None, Some(name)) => self.name_to_local.get(name).map(|&id| MirPlace::Local {
                        id: avocet_hir::LocalId(id),
                        name: name.to_string(),
                    }),
                    _ => None,
                };
                // The record's type carries the arguments of a generic struct.
                place.and_then(|place| {
                    let record_ty = self.place_avo_ty(&place)?;
                    let record = self.lower_place_read(&place, ops).0;
                    self.lower_invariant(struct_name, condition, (record, record_ty), ops)
                })
            }
            _ => None,
        };
        if let Some(value) = invariant {
            value
        } else if self.wasm && matches!(kind, ContractCheckKind::Invariant { .. }) {
            let value = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.unsupported_invariant".into(),
                result: Some((value.clone(), MlirType::I1)),
                operands: Vec::new(),
                attrs: vec![("expr".into(), MlirAttr::Str(condition.to_string()))],
            });
            value
        } else if !matches!(kind, ContractCheckKind::Invariant { .. })
            && let Some(operand) = operand
        {
            let (value, ty) = self.lower_operand(operand, ops);
            self.coerce_type(value, &ty, &MlirType::I1, ops)
        } else {
            self.opaque_condition(condition, ops)
        }
    }
}

/// Whether an invariant contains integer arithmetic, whose checks can trap.
fn int_op_may_trap(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::Unary { op, operand } => {
            *op == UnaryOp::Neg && int_signed(&operand.ty).is_some() || int_op_may_trap(operand)
        }
        HirExprKind::Binary { op, left, right } => {
            matches!(
                op,
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
            ) && int_signed(&left.ty).is_some()
                || int_op_may_trap(left)
                || int_op_may_trap(right)
        }
        HirExprKind::Field { base, .. } => int_op_may_trap(base),
        _ => false,
    }
}
