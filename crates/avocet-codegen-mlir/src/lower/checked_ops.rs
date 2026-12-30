//! Checked integer arithmetic, shifts, numeric conversions, and comparisons for MIR → MLIR lowering.

use avocet_hir::Ty;
use avocet_parser::BinaryOp;

use super::layout::{ensure_int_ty, int_signed, int_width};
use super::{FnLowerer, ty_to_mlir};
use crate::dialect::{
    ArithFloatBinOp, ArithIntBinOp, CmpFPred, CmpIPred, MlirAttr, MlirOp, MlirType, MlirValue,
};

impl FnLowerer<'_> {
    /// Narrow arithmetic must check the mathematical result before narrowing the representation.
    /// Two signed or unsigned operands of at most 32 bits fit in a 64-bit product; for an unsigned
    /// product with the top bit set, the signed range check also rejects it (the minimum is zero).
    pub(super) fn lower_wasm_narrow_binop(
        &mut self,
        op: BinaryOp,
        (lhs, lhs_ty): (MlirValue, MlirType),
        (rhs, rhs_ty): (MlirValue, MlirType),
        target: &Ty,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let signed = int_signed(target);
        let lhs = self.coerce_int(lhs, &lhs_ty, &MlirType::I64, signed, ops);
        let rhs = self.coerce_int(rhs, &rhs_ty, &MlirType::I64, signed, ops);
        let (wide, _) = self.lower_binop(
            op,
            (lhs, MlirType::I64),
            (rhs, MlirType::I64),
            [signed; 2],
            ops,
        );
        self.check_wasm_narrow_result(wide, target, ops)
    }

    /// RFC-0022 `<<`/`>>` with the `E3024` count check. WASM shifts 64-bit words: each
    /// operand widens with its signedness, so the check sees the count's value, and the
    /// result narrows back to `result_ty`.
    pub(super) fn lower_checked_shift(
        &mut self,
        shl: bool,
        (lv, lty): (MlirValue, MlirType),
        (rv, rty): (MlirValue, MlirType),
        (left_ty, right_ty): (&Ty, &Ty),
        result_ty: MlirType,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let (lv, lty, rv, rty, shift_ty) = if self.wasm {
            let lv = self.coerce_int(lv, &lty, &MlirType::I64, int_signed(left_ty), ops);
            let rv = self.coerce_int(rv, &rty, &MlirType::I64, int_signed(right_ty), ops);
            (lv, MlirType::I64, rv, MlirType::I64, MlirType::I64)
        } else {
            (lv, lty, rv, rty, result_ty.clone())
        };
        let res = self.fresh_val();
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.checked_shift".into(),
            result: Some((res.clone(), shift_ty.clone())),
            operands: vec![(lv, lty), (rv, rty)],
            attrs: vec![
                (
                    "operation".into(),
                    MlirAttr::Str(if shl { "shl" } else { "shr" }.into()),
                ),
                ("value_type".into(), MlirAttr::Str(left_ty.to_string())),
                ("count_type".into(), MlirAttr::Str(right_ty.to_string())),
                ("width".into(), MlirAttr::Int(i64::from(int_width(left_ty)))),
            ],
        });
        if shift_ty == result_ty {
            return (res, result_ty);
        }
        let narrow = self.coerce_type(res, &shift_ty, &result_ty, ops);
        (narrow, result_ty)
    }

    pub(super) fn check_wasm_narrow_result(
        &mut self,
        value: MlirValue,
        target: &Ty,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let (min, max) = target.narrow_int_range().expect("narrow integer required");
        for (bound, pred) in [(min, CmpIPred::Sge), (max, CmpIPred::Sle)] {
            self.int_range_assert(&value, bound, pred, target, ops);
        }
        let ty = ty_to_mlir(target);
        let value = self.coerce_type(value, &MlirType::I64, &ty, ops);
        (value, ty)
    }

    pub(super) fn int_range_assert(
        &mut self,
        value: &MlirValue,
        bound: i64,
        pred: CmpIPred,
        target: &Ty,
        ops: &mut Vec<MlirOp>,
    ) {
        let limit = self.fresh_val();
        ops.push(MlirOp::ConstInt {
            result: limit.clone(),
            value: bound,
            ty: MlirType::I64,
        });
        let valid = self.fresh_val();
        ops.push(MlirOp::CmpI {
            result: valid.clone(),
            pred,
            lhs: value.clone(),
            rhs: limit,
            ty: MlirType::I64,
        });
        ops.push(MlirOp::AvocetAssert {
            cond: valid,
            contract_kind: "integer_overflow".into(),
            expr_text: format!("result fits {target}"),
            site: None,
        });
    }

    /// Traps with `E3021` unless the float `value` of type `ty` is in the 64-bit range of the
    /// integer type `target`: `[0, 2^64)` for `u64`, `[-2^63, 2^63)` otherwise. NaN is in neither.
    pub(super) fn float_range_assert(
        &mut self,
        value: &MlirValue,
        ty: &MlirType,
        target: &Ty,
        ops: &mut Vec<MlirOp>,
    ) {
        let (low, high) = if *target == Ty::U64 {
            ("0.0", "18446744073709551616.0")
        } else {
            ("-9223372036854775808.0", "9223372036854775808.0")
        };
        let [ge_low, lt_high] = [(CmpFPred::Oge, low), (CmpFPred::Olt, high)].map(|(pred, raw)| {
            let limit = self.fresh_val();
            ops.push(MlirOp::ConstFloat {
                result: limit.clone(),
                raw: raw.into(),
                ty: ty.clone(),
            });
            let result = self.fresh_val();
            ops.push(MlirOp::CmpF {
                result: result.clone(),
                pred,
                lhs: value.clone(),
                rhs: limit,
                ty: ty.clone(),
            });
            result
        });
        let fits = self.fresh_val();
        ops.push(MlirOp::ArithIntBin {
            result: fits.clone(),
            op: ArithIntBinOp::AndI,
            lhs: ge_low,
            rhs: lt_high,
            ty: MlirType::I1,
        });
        ops.push(MlirOp::AvocetAssert {
            cond: fits,
            contract_kind: "integer_overflow".into(),
            expr_text: format!("result fits {target}"),
            site: None,
        });
    }

    /// `signs` tells whether each integer operand is signed, when its type is known, so an
    /// operand narrower than the other is widened as Cranelift holds it (Week 95).
    pub(super) fn lower_binop(
        &mut self,
        op: BinaryOp,
        (lv, lty): (MlirValue, MlirType),
        (rv, rty): (MlirValue, MlirType),
        signs: [Option<bool>; 2],
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        if op == BinaryOp::Add && lty == MlirType::AvocetStr && rty == MlirType::AvocetStr {
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.str_concat".into(),
                result: Some((res.clone(), MlirType::AvocetStr)),
                operands: vec![(lv, lty), (rv, rty)],
                attrs: vec![],
            });
            return (res, MlirType::AvocetStr);
        }
        let is_float = matches!(lty, MlirType::F32 | MlirType::F64)
            || matches!(rty, MlirType::F32 | MlirType::F64);
        match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                if is_float {
                    let fty = if matches!(lty, MlirType::F32) && matches!(rty, MlirType::F32) {
                        MlirType::F32
                    } else {
                        MlirType::F64
                    };
                    let lhs = self.coerce_type(lv, &lty, &fty, ops);
                    let rhs = self.coerce_type(rv, &rty, &fty, ops);
                    let fop = match op {
                        BinaryOp::Add => ArithFloatBinOp::AddF,
                        BinaryOp::Sub => ArithFloatBinOp::SubF,
                        BinaryOp::Mul => ArithFloatBinOp::MulF,
                        BinaryOp::Div | BinaryOp::Mod => ArithFloatBinOp::DivF,
                        _ => unreachable!(),
                    };
                    let res = self.fresh_val();
                    ops.push(MlirOp::ArithFloatBin {
                        result: res.clone(),
                        op: fop,
                        lhs,
                        rhs,
                        ty: fty.clone(),
                    });
                    (res, fty)
                } else {
                    let ity = ensure_int_ty(&lty);
                    let lhs = self.coerce_int(lv, &lty, &ity, signs[0], ops);
                    let rhs = self.coerce_int(rv, &rty, &ity, signs[1], ops);
                    if (self.wasm || self.native_release) && ity == MlirType::I64 {
                        let res = self.fresh_val();
                        let operation = match op {
                            BinaryOp::Add => "add",
                            BinaryOp::Sub => "sub",
                            BinaryOp::Mul => "mul",
                            BinaryOp::Div => "div",
                            BinaryOp::Mod => "rem",
                            _ => unreachable!(),
                        };
                        let signed = signs[0].or(signs[1]).unwrap_or(true);
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.checked_int".into(),
                            result: Some((res.clone(), ity.clone())),
                            operands: vec![(lhs, ity.clone()), (rhs, ity.clone())],
                            attrs: vec![
                                ("operation".into(), MlirAttr::Str(operation.into())),
                                ("signed".into(), MlirAttr::Bool(signed)),
                            ],
                        });
                        return (res, ity);
                    }
                    let iop = match op {
                        BinaryOp::Add => ArithIntBinOp::AddI,
                        BinaryOp::Sub => ArithIntBinOp::SubI,
                        BinaryOp::Mul => ArithIntBinOp::MulI,
                        BinaryOp::Div => ArithIntBinOp::DivSI,
                        BinaryOp::Mod => ArithIntBinOp::RemSI,
                        _ => unreachable!(),
                    };
                    let res = self.fresh_val();
                    ops.push(MlirOp::ArithIntBin {
                        result: res.clone(),
                        op: iop,
                        lhs,
                        rhs,
                        ty: ity.clone(),
                    });
                    (res, ity)
                }
            }
            BinaryOp::BitAnd
            | BinaryOp::BitXor
            | BinaryOp::BitOr
            | BinaryOp::Shl
            | BinaryOp::Shr => {
                let ity = ensure_int_ty(&lty);
                let lhs = self.coerce_int(lv, &lty, &ity, signs[0], ops);
                let rhs = self.coerce_int(rv, &rty, &ity, signs[1], ops);
                let iop = match op {
                    BinaryOp::BitAnd => ArithIntBinOp::AndI,
                    BinaryOp::BitXor => ArithIntBinOp::XorI,
                    BinaryOp::BitOr => ArithIntBinOp::OrI,
                    BinaryOp::Shl => ArithIntBinOp::ShlI,
                    BinaryOp::Shr if signs[0] == Some(false) => ArithIntBinOp::ShRUI,
                    BinaryOp::Shr => ArithIntBinOp::ShRSI,
                    _ => unreachable!(),
                };
                let result = self.fresh_val();
                ops.push(MlirOp::ArithIntBin {
                    result: result.clone(),
                    op: iop,
                    lhs,
                    rhs,
                    ty: ity.clone(),
                });
                (result, ity)
            }
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => {
                let res = self.fresh_val();
                if is_float {
                    let fty = if matches!(lty, MlirType::F32) && matches!(rty, MlirType::F32) {
                        MlirType::F32
                    } else {
                        MlirType::F64
                    };
                    let lhs = self.coerce_type(lv, &lty, &fty, ops);
                    let rhs = self.coerce_type(rv, &rty, &fty, ops);
                    let pred = match op {
                        BinaryOp::Eq => CmpFPred::Oeq,
                        BinaryOp::Ne if self.native_release => CmpFPred::Une,
                        BinaryOp::Ne => CmpFPred::One,
                        BinaryOp::Lt => CmpFPred::Olt,
                        BinaryOp::Le => CmpFPred::Ole,
                        BinaryOp::Gt => CmpFPred::Ogt,
                        BinaryOp::Ge => CmpFPred::Oge,
                        _ => unreachable!(),
                    };
                    ops.push(MlirOp::CmpF {
                        result: res.clone(),
                        pred,
                        lhs,
                        rhs,
                        ty: fty,
                    });
                } else if self.native_release
                    && (lty == MlirType::I128 || rty == MlirType::I128)
                    && matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                {
                    // `Id<T>` and `Id<T>?` compare as `i128` words; `none` is 0 (Week 97).
                    let mut word = |value: MlirValue, ty: &MlirType, ops: &mut Vec<MlirOp>| {
                        if *ty == MlirType::I128 {
                            return value;
                        }
                        let zero = self.fresh_val();
                        ops.push(MlirOp::ConstInt {
                            result: zero.clone(),
                            value: 0,
                            ty: MlirType::I128,
                        });
                        zero
                    };
                    let lhs = word(lv, &lty, ops);
                    let rhs = word(rv, &rty, ops);
                    ops.push(MlirOp::CmpI {
                        result: res.clone(),
                        pred: if matches!(op, BinaryOp::Eq) {
                            CmpIPred::Eq
                        } else {
                            CmpIPred::Ne
                        },
                        lhs,
                        rhs,
                        ty: MlirType::I128,
                    });
                } else if matches!(
                    lty,
                    MlirType::I1 | MlirType::I8 | MlirType::I16 | MlirType::I32 | MlirType::I64
                ) {
                    let rhs = self.coerce_int(rv, &rty, &lty, signs[1], ops);
                    let (lv, rhs, lty) = if signs[0] == Some(false)
                        && matches!(
                            op,
                            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
                        ) {
                        let lv = self.coerce_int(lv, &lty, &MlirType::I64, Some(false), ops);
                        let rhs = self.coerce_int(rhs, &lty, &MlirType::I64, Some(false), ops);
                        let bias = self.fresh_val();
                        ops.push(MlirOp::ConstInt {
                            result: bias.clone(),
                            value: i64::MIN,
                            ty: MlirType::I64,
                        });
                        let mut flip = |value| {
                            let result = self.fresh_val();
                            ops.push(MlirOp::ArithIntBin {
                                result: result.clone(),
                                op: ArithIntBinOp::XorI,
                                lhs: value,
                                rhs: bias.clone(),
                                ty: MlirType::I64,
                            });
                            result
                        };
                        (flip(lv), flip(rhs), MlirType::I64)
                    } else {
                        (lv, rhs, lty)
                    };
                    let pred = match op {
                        BinaryOp::Eq => CmpIPred::Eq,
                        BinaryOp::Ne => CmpIPred::Ne,
                        BinaryOp::Lt => CmpIPred::Slt,
                        BinaryOp::Le => CmpIPred::Sle,
                        BinaryOp::Gt => CmpIPred::Sgt,
                        BinaryOp::Ge => CmpIPred::Sge,
                        _ => unreachable!(),
                    };
                    ops.push(MlirOp::CmpI {
                        result: res.clone(),
                        pred,
                        lhs: lv,
                        rhs,
                        ty: lty,
                    });
                } else {
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.cmp_eq".to_string(),
                        result: Some((res.clone(), MlirType::I1)),
                        operands: vec![(lv, lty), (rv, rty)],
                        attrs: vec![("op".to_string(), MlirAttr::Str(format!("{op:?}")))],
                    });
                }
                (res, MlirType::I1)
            }
            BinaryOp::And | BinaryOp::Or => {
                let lhs = self.coerce_type(lv, &lty, &MlirType::I1, ops);
                let rhs = self.coerce_type(rv, &rty, &MlirType::I1, ops);
                let res = self.fresh_val();
                let iop = if matches!(op, BinaryOp::And) {
                    ArithIntBinOp::AndI
                } else {
                    ArithIntBinOp::OrI
                };
                ops.push(MlirOp::ArithIntBin {
                    result: res.clone(),
                    op: iop,
                    lhs,
                    rhs,
                    ty: MlirType::I1,
                });
                (res, MlirType::I1)
            }
            BinaryOp::Coalesce => {
                let res_ty = rty.clone();
                let lhs = if self.wasm {
                    (lv, lty)
                } else {
                    (self.coerce_type(lv, &lty, &res_ty, ops), res_ty.clone())
                };
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.coalesce".to_string(),
                    result: Some((res.clone(), res_ty.clone())),
                    operands: vec![lhs, (rv, rty)],
                    attrs: Vec::new(),
                });
                (res, res_ty)
            }
        }
    }

    pub(super) fn lower_native_numeric_convert(
        &mut self,
        value: (MlirValue, MlirType),
        target: &Ty,
        from_u64: bool,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let result_ty = if target.is_int() {
            MlirType::I64
        } else {
            ty_to_mlir(target)
        };
        let result = self.fresh_val();
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.numeric_convert".into(),
            result: Some((result.clone(), result_ty.clone())),
            operands: vec![value],
            attrs: vec![
                ("target".into(), MlirAttr::Type(ty_to_mlir(target))),
                (
                    "unsigned".into(),
                    MlirAttr::Bool(int_signed(target) == Some(false)),
                ),
                ("from_u64".into(), MlirAttr::Bool(from_u64)),
            ],
        });
        (result, result_ty)
    }

    pub(super) fn not_i1(&mut self, value: &MlirValue, ops: &mut Vec<MlirOp>) -> MlirValue {
        let truth = self.fresh_val();
        ops.push(MlirOp::ConstBool {
            result: truth.clone(),
            value: true,
        });
        let res = self.fresh_val();
        ops.push(MlirOp::ArithIntBin {
            result: res.clone(),
            op: ArithIntBinOp::XorI,
            lhs: value.clone(),
            rhs: truth,
            ty: MlirType::I1,
        });
        res
    }
}
