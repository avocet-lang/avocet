//! MIR rvalue lowering for MIR → `avocet` MLIR lowering.

use avocet_diag::ByteSpan;
use avocet_hir::Ty;
use avocet_mir::{MirOperand, MirPlace, MirRvalue, clamp_bounds_are_proven_valid};
use avocet_parser::{BinaryOp, UnaryOp};

use super::descriptors::{
    fn_value_words, map_descriptor_attrs, map_key_kind, pool_elem, pool_elem_attrs, release_layout,
};
use super::layout::{ensure_int_ty, int_signed, int_width, layout_attrs};
use super::{FnLowerer, ty_to_mlir};
use crate::dialect::{ArithIntBinOp, CmpFPred, CmpIPred, MlirAttr, MlirOp, MlirType, MlirValue};

impl FnLowerer<'_> {
    pub(super) fn lower_rvalue(
        &mut self,
        rvalue: &MirRvalue,
        expected_ty: Option<&MlirType>,
        expected_avo_ty: Option<&Ty>,
        span: ByteSpan,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        match rvalue {
            MirRvalue::Use(op) => self.lower_typed_operand(op, expected_ty, ops),
            MirRvalue::NumericConvert { target, operand } => {
                if self.wasm && target.narrow_int_range().is_some() {
                    let (value, ty) = self.lower_operand(operand, ops);
                    let signed = self.operand_signed(operand);
                    let wide = self.coerce_int(value, &ty, &MlirType::I64, signed, ops);
                    if matches!(ty, MlirType::F32 | MlirType::F64)
                        && let Some(MlirOp::AvocetGeneric { attrs, .. }) = ops.last_mut()
                    {
                        // Native conversions saturate to i64 first, then check the narrow range.
                        attrs.push(("saturating".into(), MlirAttr::Bool(true)));
                    }
                    if ty == MlirType::I64 && signed == Some(false) {
                        // A u64 with its high bit set cannot fit any narrow signed conversion.
                        self.int_range_assert(&wide, 0, CmpIPred::Sge, target, ops);
                    }
                    return self.check_wasm_narrow_result(wide, target, ops);
                }
                // `i64`, `u64`, `f32` and `f64` conversions match Cranelift and LLVM:
                // narrow integers widen with their signedness, `u64` integer conversions and
                // float-to-`u64` conversions range-check with `E3021`, and `u64`-to-float uses
                // unsigned conversion.
                if self.wasm {
                    let result_ty = if target.is_float() {
                        ty_to_mlir(target)
                    } else {
                        MlirType::I64
                    };
                    let (mut value, mut ty) = self.lower_operand(operand, ops);
                    let from_u64 =
                        ty == MlirType::I64 && self.operand_signed(operand) == Some(false);
                    if matches!(ty, MlirType::I8 | MlirType::I16 | MlirType::I32) {
                        let signed = self.operand_signed(operand);
                        value = self.coerce_int(value, &ty, &MlirType::I64, signed, ops);
                        ty = MlirType::I64;
                    }
                    let float_source = matches!(ty, MlirType::F32 | MlirType::F64);
                    if *target == Ty::U64 && float_source {
                        let zero = self.fresh_val();
                        ops.push(MlirOp::ConstFloat {
                            result: zero.clone(),
                            raw: "0.0".into(),
                            ty: ty.clone(),
                        });
                        let limit = self.fresh_val();
                        ops.push(MlirOp::ConstFloat {
                            result: limit.clone(),
                            raw: "18446744073709551616.0".into(),
                            ty: ty.clone(),
                        });
                        let ge_zero = self.fresh_val();
                        ops.push(MlirOp::CmpF {
                            result: ge_zero.clone(),
                            pred: CmpFPred::Oge,
                            lhs: value.clone(),
                            rhs: zero,
                            ty: ty.clone(),
                        });
                        let lt_limit = self.fresh_val();
                        ops.push(MlirOp::CmpF {
                            result: lt_limit.clone(),
                            pred: CmpFPred::Olt,
                            lhs: value.clone(),
                            rhs: limit,
                            ty: ty.clone(),
                        });
                        let fits = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: fits.clone(),
                            op: ArithIntBinOp::AndI,
                            lhs: ge_zero,
                            rhs: lt_limit,
                            ty: MlirType::I1,
                        });
                        ops.push(MlirOp::AvocetAssert {
                            cond: fits,
                            contract_kind: "integer_overflow".into(),
                            expr_text: "result fits u64".into(),
                        });
                    } else if *target == Ty::U64 && !from_u64 {
                        self.int_range_assert(&value, 0, CmpIPred::Sge, &Ty::U64, ops);
                    } else if *target == Ty::I64 && from_u64 {
                        self.int_range_assert(&value, 0, CmpIPred::Sge, &Ty::I64, ops);
                    }
                    let value = self.coerce_type(value, &ty, &result_ty, ops);
                    if float_source
                        && result_ty == MlirType::I64
                        && let Some(MlirOp::AvocetGeneric { attrs, .. }) = ops.last_mut()
                    {
                        attrs.push(("saturating".into(), MlirAttr::Bool(true)));
                        if *target == Ty::U64 {
                            attrs.push(("unsigned".into(), MlirAttr::Bool(true)));
                        }
                    } else if from_u64
                        && matches!(result_ty, MlirType::F32 | MlirType::F64)
                        && let Some(MlirOp::AvocetGeneric { attrs, .. }) = ops.last_mut()
                    {
                        attrs.push(("unsigned".into(), MlirAttr::Bool(true)));
                    }
                    return (value, result_ty);
                }
                let from_u64 = matches!(operand, MirOperand::ConstU64(_))
                    || matches!(operand, MirOperand::Place(place) if self.place_avo_ty(place) == Some(Ty::U64));
                let value = self.lower_operand(operand, ops);
                self.lower_native_numeric_convert(value, target, from_u64, ops)
            }
            MirRvalue::Unary { op, operand } => {
                let (v, ty) = self.lower_operand(operand, ops);
                match op {
                    UnaryOp::Neg => {
                        if self.wasm
                            && let Some(target) =
                                expected_avo_ty.filter(|ty| ty.narrow_int_range().is_some())
                        {
                            let zero = self.emit_default_value(&MlirType::I64, ops);
                            return self.lower_wasm_narrow_binop(
                                BinaryOp::Sub,
                                (zero, MlirType::I64),
                                (v, ty),
                                target,
                                ops,
                            );
                        }
                        let zero = self.emit_default_value(&ty, ops);
                        if (self.wasm || self.native_release) && ty == MlirType::I64 {
                            let signed = self.operand_signed(operand);
                            return self.lower_binop(
                                BinaryOp::Sub,
                                (zero, ty.clone()),
                                (v, ty),
                                [signed; 2],
                                ops,
                            );
                        }
                        let res = self.fresh_val();
                        if matches!(ty, MlirType::F32 | MlirType::F64) {
                            ops.push(MlirOp::AvocetGeneric {
                                op_name: "avocet.float_neg".into(),
                                result: Some((res.clone(), ty.clone())),
                                operands: vec![(v, ty.clone())],
                                attrs: Vec::new(),
                            });
                        } else {
                            let ity = ensure_int_ty(&ty);
                            let zv = self.coerce_type(zero, &ty, &ity, ops);
                            let vv = self.coerce_type(v, &ty, &ity, ops);
                            ops.push(MlirOp::ArithIntBin {
                                result: res.clone(),
                                op: ArithIntBinOp::SubI,
                                lhs: zv,
                                rhs: vv,
                                ty: ity.clone(),
                            });
                            return (res, ity);
                        }
                        (res, ty)
                    }
                    UnaryOp::Not => {
                        let b = self.coerce_type(v, &ty, &MlirType::I1, ops);
                        let one = self.fresh_val();
                        ops.push(MlirOp::ConstBool {
                            result: one.clone(),
                            value: true,
                        });
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::XorI,
                            lhs: b,
                            rhs: one,
                            ty: MlirType::I1,
                        });
                        (res, MlirType::I1)
                    }
                    UnaryOp::BitNot => {
                        let ity = ensure_int_ty(&ty);
                        let all_ones = self.fresh_val();
                        ops.push(MlirOp::ConstInt {
                            result: all_ones.clone(),
                            value: -1,
                            ty: ity.clone(),
                        });
                        let lhs = self.coerce_type(v, &ty, &ity, ops);
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::XorI,
                            lhs,
                            rhs: all_ones,
                            ty: ity.clone(),
                        });
                        if let Some(target) = expected_avo_ty
                            && matches!(target, Ty::U8 | Ty::U16 | Ty::U32)
                        {
                            let mask = (1_i64 << int_width(target)) - 1;
                            let mask_v = self.fresh_val();
                            ops.push(MlirOp::ConstInt {
                                result: mask_v.clone(),
                                value: mask,
                                ty: ity.clone(),
                            });
                            let masked = self.fresh_val();
                            ops.push(MlirOp::ArithIntBin {
                                result: masked.clone(),
                                op: ArithIntBinOp::AndI,
                                lhs: res,
                                rhs: mask_v,
                                ty: ity.clone(),
                            });
                            return (masked, ity);
                        }
                        (res, ity)
                    }
                    UnaryOp::Await => {
                        if self.native_release {
                            return (v, ty);
                        }
                        let out_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetObj);
                        let res = self.fresh_val();
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.await".to_string(),
                            result: Some((res.clone(), out_ty.clone())),
                            operands: vec![(v, ty)],
                            attrs: Vec::new(),
                        });
                        (res, out_ty)
                    }
                }
            }
            MirRvalue::Binary { op, left, right }
            | MirRvalue::Shift {
                op, left, right, ..
            } => {
                if matches!(rvalue, MirRvalue::Binary { .. })
                    && matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                    && matches!(
                        (left, right),
                        (MirOperand::ConstNone, MirOperand::ConstNone)
                    )
                {
                    let res = self.fresh_val();
                    ops.push(MlirOp::ConstInt {
                        result: res.clone(),
                        value: i64::from(*op == BinaryOp::Eq),
                        ty: MlirType::I1,
                    });
                    return (res, MlirType::I1);
                }
                if matches!(rvalue, MirRvalue::Binary { .. })
                    && (self.wasm || self.native_release)
                    && matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                    && let Some((place, ty)) = match (left, right) {
                        (MirOperand::Place(place), MirOperand::ConstNone)
                        | (MirOperand::ConstNone, MirOperand::Place(place)) => {
                            self.place_avo_ty(place).map(|ty| (place, ty))
                        }
                        _ => None,
                    }
                    && matches!(ty, Ty::Optional(_))
                {
                    // `x == none` and `none == x` read only the tag: a null box or a zero `Id`
                    // handle. Only the non-`none` operand is lowered.
                    let value = self.lower_operand(&MirOperand::Place(place.clone()), ops);
                    let res = self.fresh_val();
                    let negate = ("negate".to_string(), MlirAttr::Bool(*op == BinaryOp::Ne));
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.none_eq".into(),
                        result: Some((res.clone(), MlirType::I1)),
                        operands: vec![value],
                        attrs: vec![
                            (
                                "two_word".into(),
                                MlirAttr::Bool(is_two_word_id_optional(&ty)),
                            ),
                            negate,
                        ],
                    });
                    return (res, MlirType::I1);
                }
                let (lv, lty) = self.lower_operand(left, ops);
                let (rv, rty) = self.lower_operand(right, ops);
                if let MirRvalue::Shift {
                    left_ty, right_ty, ..
                } = rvalue
                {
                    let result_ty = expected_ty.cloned().unwrap_or(MlirType::I64);
                    return self.lower_checked_shift(
                        *op == BinaryOp::Shl,
                        (lv, lty),
                        (rv, rty),
                        (left_ty, right_ty),
                        result_ty,
                        ops,
                    );
                }
                if self.wasm
                    && matches!(
                        op,
                        BinaryOp::Add
                            | BinaryOp::Sub
                            | BinaryOp::Mul
                            | BinaryOp::Div
                            | BinaryOp::Mod
                    )
                    && let Some(target) =
                        expected_avo_ty.filter(|ty| ty.narrow_int_range().is_some())
                {
                    return self.lower_wasm_narrow_binop(*op, (lv, lty), (rv, rty), target, ops);
                }
                let negate = ("negate".to_string(), MlirAttr::Bool(*op == BinaryOp::Ne));
                if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                    && let Some(Ty::Map { value, .. }) =
                        [left, right].into_iter().find_map(|operand| match operand {
                            MirOperand::Place(place) => self.place_avo_ty(place),
                            _ => None,
                        })
                {
                    // DESIGN-FE-003: only the Map primitive of a Map's generated equality
                    // function stays a `Binary`. Values compare by a primitive comparison or by
                    // the value type's generated function; no plan crosses into the backend.
                    let value_attr = match map_value_kind(&value) {
                        Some(kind) => ("value_kind".to_string(), MlirAttr::Str(kind.into())),
                        None => (
                            "value_fn".to_string(),
                            MlirAttr::Str(avocet_mir::value_eq_glue::eq_function_name(&value)),
                        ),
                    };
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_eq".into(),
                        result: Some((res.clone(), MlirType::I1)),
                        operands: vec![(lv, lty), (rv, rty)],
                        attrs: vec![value_attr, negate],
                    });
                    return (res, MlirType::I1);
                }
                let signs = [self.operand_signed(left), self.operand_signed(right)];
                self.lower_binop(*op, (lv, lty), (rv, rty), signs, ops)
            }
            MirRvalue::StrAppendOwned { left, right } => {
                let left = self.lower_operand(left, ops);
                let right = self.lower_operand(right, ops);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: if self.wasm {
                        "avocet.str_concat"
                    } else {
                        "avocet.str_append_owned"
                    }
                    .into(),
                    result: Some((res.clone(), MlirType::AvocetStr)),
                    operands: vec![left, right],
                    attrs: if self.wasm {
                        vec![("owned_left".into(), MlirAttr::Bool(true))]
                    } else {
                        vec![]
                    },
                });
                (res, MlirType::AvocetStr)
            }
            MirRvalue::DropReuse { place, type_name } => {
                let layout = self
                    .place_avo_ty(place)
                    .and_then(|ty| self.value_layouts.record_layout(&ty).ok());
                let (val, val_ty) = self.lower_place_read(place, ops);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetDropReuse {
                    result: res.clone(),
                    value: val,
                    value_ty: val_ty,
                    avocet_ty: type_name.clone(),
                    payload_size: layout.as_ref().map_or(0, |layout| layout.size),
                    payload_align: layout.as_ref().map_or(0, |layout| layout.align),
                });
                (res, MlirType::AvocetReuseToken)
            }
            MirRvalue::AllocAt {
                token,
                type_name,
                fields,
                preserved_fields,
                ..
            } => {
                let tok_val = token.as_ref().map(|t| {
                    let (tv, tty) = self.lower_operand(t, ops);
                    self.coerce_type(tv, &tty, &MlirType::AvocetReuseToken, ops)
                });
                let record_ty = expected_avo_ty.cloned().unwrap_or_else(|| Ty::Named {
                    name: type_name.clone(),
                    args: Vec::new(),
                });
                let mut lowered_fields = Vec::with_capacity(fields.len());
                for (fname, fop) in fields {
                    let (fv, fty) = self.lower_operand(fop, ops);
                    let (fv, fty) = self.coerce_to_field(&record_ty, fname, fv, fty, ops);
                    lowered_fields.push((fname.clone(), fv, fty));
                }
                // A reused cell keeps its preserved fields, so `fields` may skip some: key each
                // `field_offset_<i>` by the position in `fields`, not by the record field index.
                let mut layout_attrs: Vec<(String, MlirAttr)> = self
                    .record_layout_attrs(&record_ty)
                    .into_iter()
                    .filter(|(key, _)| !key.starts_with("field_offset_"))
                    .collect();
                for (index, (fname, _, _)) in lowered_fields.iter().enumerate() {
                    if let Some(offset) = self.field_offset(&record_ty, fname) {
                        layout_attrs.push((
                            format!("field_offset_{index}"),
                            MlirAttr::Int(offset as i64),
                        ));
                    }
                }
                let names: Vec<String> = lowered_fields
                    .iter()
                    .map(|(name, _, _)| name.clone())
                    .collect();
                layout_attrs.extend(self.zero_sized_field_attrs(&record_ty, &names));
                let res = self.fresh_val();
                let res_ty = MlirType::AvocetObj;
                ops.push(MlirOp::AvocetAllocAt {
                    result: res.clone(),
                    token: tok_val,
                    type_name: type_name.clone(),
                    fields: lowered_fields,
                    preserved_fields: preserved_fields.clone(),
                    layout_attrs,
                    result_ty: res_ty.clone(),
                });
                (res, res_ty)
            }
            // A struct variant owns its field values, stored after the tag in declaration order
            // like a tuple variant's payload, as Cranelift's native path builds it (Week 97).
            MirRvalue::StructInit {
                type_name, fields, ..
            } if self.native_release
                && let Some((tag, payload_tys)) =
                    self.native_enum_variant(type_name, fields.len(), expected_avo_ty)
                && let Some(order) = self.struct_variant_fields(type_name) =>
            {
                let mut operands = Vec::with_capacity(order.len());
                for (name, ty) in order.iter().zip(&payload_tys) {
                    let Some((_, op)) = fields.iter().find(|(field, _)| field == name) else {
                        continue;
                    };
                    let (value, value_ty) = self.lower_operand(op, ops);
                    operands.push(self.coerce_none(&ty_to_mlir(ty), value, value_ty, ops));
                }
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.enum_new".into(),
                    result: Some((res.clone(), MlirType::AvocetObj)),
                    operands,
                    attrs: self.enum_box_attrs(type_name, tag, &payload_tys),
                });
                (res, MlirType::AvocetObj)
            }
            MirRvalue::StructInit {
                type_name, fields, ..
            } => {
                let record_ty = expected_avo_ty.cloned().unwrap_or_else(|| Ty::Named {
                    name: type_name.clone(),
                    args: Vec::new(),
                });
                let mut operands = Vec::with_capacity(fields.len());
                let mut names = Vec::with_capacity(fields.len());
                for (fname, fop) in fields {
                    names.push(fname.clone());
                    let (fv, fty) = self.lower_operand(fop, ops);
                    operands.push(self.coerce_to_field(&record_ty, fname, fv, fty, ops));
                }
                // The payloads of a struct variant are stored in declaration order.
                let mut variant_attrs = Vec::new();
                if self.wasm
                    && let Some((_, tys, _)) =
                        self.enum_variant_payloads(type_name, fields.len(), expected_avo_ty)
                    && let Some(order) = self.struct_variant_fields(type_name)
                {
                    let mut ordered = Vec::with_capacity(order.len());
                    for (name, ty) in order.iter().zip(&tys) {
                        if let Some(at) = names.iter().position(|field| field == name) {
                            let (value, value_ty) = operands[at].clone();
                            ordered.push(self.coerce_none(&ty_to_mlir(ty), value, value_ty, ops));
                        }
                    }
                    operands = ordered;
                    names = order;
                    if let Ok(layout) = self.value_layouts.enum_box_layout(&tys) {
                        variant_attrs = layout_attrs(&layout);
                    }
                }
                let res = self.fresh_val();
                let mut attrs = vec![
                    ("ty".to_string(), MlirAttr::Str(type_name.clone())),
                    ("fields".to_string(), MlirAttr::StrArray(names.clone())),
                ];
                if variant_attrs.is_empty() {
                    attrs.extend(self.operand_layout_attrs(&record_ty, &names));
                    attrs.extend(self.zero_sized_field_attrs(&record_ty, &names));
                } else {
                    attrs.extend(variant_attrs);
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.alloc_struct".to_string(),
                    result: Some((res.clone(), MlirType::AvocetObj)),
                    operands,
                    attrs,
                });
                (res, MlirType::AvocetObj)
            }
            MirRvalue::StackStructInit {
                type_name, fields, ..
            } => {
                let record_ty = expected_avo_ty.cloned().unwrap_or_else(|| Ty::Named {
                    name: type_name.clone(),
                    args: Vec::new(),
                });
                let mut operands = Vec::with_capacity(fields.len());
                let mut names = Vec::with_capacity(fields.len());
                for (fname, fop) in fields {
                    names.push(fname.clone());
                    let (fv, fty) = self.lower_operand(fop, ops);
                    operands.push(self.coerce_to_field(&record_ty, fname, fv, fty, ops));
                }
                let res = self.fresh_val();
                let mut attrs = vec![
                    ("ty".to_string(), MlirAttr::Str(type_name.clone())),
                    ("fields".to_string(), MlirAttr::StrArray(names.clone())),
                    ("stack_promoted".to_string(), MlirAttr::Bool(true)),
                ];
                attrs.extend(self.operand_layout_attrs(&record_ty, &names));
                attrs.extend(self.zero_sized_field_attrs(&record_ty, &names));
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.stack_struct".to_string(),
                    result: Some((res.clone(), MlirType::AvocetObj)),
                    operands,
                    attrs,
                });
                (res, MlirType::AvocetObj)
            }
            MirRvalue::ListInit(elems) => {
                let elem_ty = match expected_avo_ty {
                    Some(Ty::List(elem)) => Some(ty_to_mlir(elem)),
                    _ => None,
                };
                let operands: Vec<_> = elems
                    .iter()
                    .map(|elem| {
                        let (value, actual_ty) = self.lower_operand(elem, ops);
                        if let Some(expected) = &elem_ty {
                            let value = self.coerce_type(value, &actual_ty, expected, ops);
                            (value, expected.clone())
                        } else {
                            (value, actual_ty)
                        }
                    })
                    .collect();
                let res_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetList);
                let res = self.fresh_val();
                let attrs = expected_avo_ty
                    .and_then(|ty| match ty {
                        Ty::List(elem) => self.value_layouts.memory_layout(elem).ok(),
                        _ => None,
                    })
                    .map(|layout| {
                        vec![
                            ("stride".into(), MlirAttr::Int(layout.stride as i64)),
                            ("elem_size".into(), MlirAttr::Int(layout.size as i64)),
                            ("elem_align".into(), MlirAttr::Int(layout.align as i64)),
                        ]
                    })
                    .unwrap_or_default();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.alloc_list".to_string(),
                    result: Some((res.clone(), res_ty.clone())),
                    operands,
                    attrs,
                });
                (res, res_ty)
            }
            MirRvalue::StackListInit(elems) => {
                let elem_ty = match expected_avo_ty {
                    Some(Ty::List(elem)) => Some(ty_to_mlir(elem)),
                    _ => None,
                };
                let operands: Vec<_> = elems
                    .iter()
                    .map(|elem| {
                        let (value, actual_ty) = self.lower_operand(elem, ops);
                        if let Some(expected) = &elem_ty {
                            let value = self.coerce_type(value, &actual_ty, expected, ops);
                            (value, expected.clone())
                        } else {
                            (value, actual_ty)
                        }
                    })
                    .collect();
                let res_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetList);
                let res = self.fresh_val();
                let attrs = expected_avo_ty
                    .and_then(|ty| match ty {
                        Ty::List(elem) => self.value_layouts.memory_layout(elem).ok(),
                        _ => None,
                    })
                    .map(|layout| {
                        vec![
                            ("stride".into(), MlirAttr::Int(layout.stride as i64)),
                            ("elem_size".into(), MlirAttr::Int(layout.size as i64)),
                            ("elem_align".into(), MlirAttr::Int(layout.align as i64)),
                        ]
                    })
                    .unwrap_or_default();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.stack_list".to_string(),
                    result: Some((res.clone(), res_ty.clone())),
                    operands,
                    attrs: [
                        attrs,
                        vec![("stack_promoted".to_string(), MlirAttr::Bool(true))],
                    ]
                    .concat(),
                });
                (res, res_ty)
            }
            // The literal `()` has the type `()`, not that of a tuple: it is a word, no record.
            MirRvalue::TupleInit(_) if expected_avo_ty == Some(&Ty::Unit) => {
                self.lower_operand(&MirOperand::ConstUnit, ops)
            }
            MirRvalue::TupleInit(elems) => {
                let record_ty = expected_avo_ty
                    .cloned()
                    .unwrap_or_else(|| Ty::Tuple(Vec::new()));
                let operands: Vec<_> = elems
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        let (ev, ety) = self.lower_operand(e, ops);
                        self.coerce_to_field(&record_ty, &i.to_string(), ev, ety, ops)
                    })
                    .collect();
                let names: Vec<String> = (0..elems.len()).map(|i| i.to_string()).collect();
                let mut attrs = self.record_layout_attrs(&record_ty);
                attrs.extend(self.zero_sized_field_attrs(&record_ty, &names));
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.tuple".to_string(),
                    result: Some((res.clone(), MlirType::AvocetObj)),
                    operands,
                    attrs,
                });
                (res, MlirType::AvocetObj)
            }
            MirRvalue::MapInit(entries) => {
                // The runtime key representation and concrete descriptor for the moved values.
                let kinds = match expected_avo_ty {
                    Some(Ty::Map { key, value }) => map_key_kind(key)
                        .filter(|_| matches!(key.as_ref(), Ty::I64 | Ty::Bool | Ty::Str))
                        .zip(map_descriptor_attrs(
                            self.value_layouts,
                            self.enum_defs,
                            value,
                        ))
                        .map(|(key_kind, descriptor)| (key_kind, descriptor, ty_to_mlir(value))),
                    _ => None,
                };
                let mut operands = Vec::with_capacity(entries.len() * 2);
                for (k, v) in entries {
                    operands.push(self.lower_operand(k, ops));
                    let (value, ty) = self.lower_operand(v, ops);
                    operands.push(match &kinds {
                        Some((_, _, value_ty)) => (
                            self.coerce_type(value, &ty, value_ty, ops),
                            value_ty.clone(),
                        ),
                        None => (value, ty),
                    });
                }
                let res = self.fresh_val();
                let mut attrs = kinds
                    .map(|(key, (size, align, release), value_mlir_ty)| {
                        vec![
                            ("key_kind".to_string(), MlirAttr::Int(key as i64)),
                            ("value_size".to_string(), MlirAttr::Int(size as i64)),
                            ("value_align".to_string(), MlirAttr::Int(align as i64)),
                            ("value_release".to_string(), MlirAttr::Str(release)),
                            ("value_ty".to_string(), MlirAttr::Type(value_mlir_ty)),
                        ]
                    })
                    .unwrap_or_default();
                if self.wasm
                    && let Some(ty @ Ty::Map { key, .. }) = expected_avo_ty
                {
                    attrs.push(("ty".into(), MlirAttr::Str(ty.to_string())));
                    attrs.push(("key_str".into(), MlirAttr::Bool(**key == Ty::Str)));
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.map".to_string(),
                    result: Some((res.clone(), MlirType::AvocetObj)),
                    operands,
                    attrs,
                });
                (res, MlirType::AvocetObj)
            }
            MirRvalue::StringInterp {
                parts,
                has_format_spec,
            } => {
                let mut formatted = Vec::new();
                let operands: Vec<_> = parts
                    .iter()
                    .map(|part| {
                        let value = self.lower_operand(part, ops);
                        // A narrow integer field formats as its `i64` value (Week 96).
                        let value = match value {
                            (v, ty @ (MlirType::I8 | MlirType::I16 | MlirType::I32))
                                if self.native_release || self.wasm =>
                            {
                                let signed = self.operand_signed(part);
                                let v = self.coerce_int(v, &ty, &MlirType::I64, signed, ops);
                                (v, MlirType::I64)
                            }
                            other => other,
                        };
                        if self.wasm
                            && let MirOperand::Place(place) = part
                            && self
                                .place_avo_ty(place)
                                .is_some_and(|ty| ty.named_type_name() == Some("std.time.Duration"))
                        {
                            let res = self.fresh_val();
                            ops.push(MlirOp::AvocetGeneric {
                                op_name: "avocet.call_builtin".into(),
                                result: Some((res.clone(), MlirType::AvocetStr)),
                                operands: vec![value],
                                attrs: vec![(
                                    "callee".into(),
                                    MlirAttr::Str("std.time.Duration.to_str".into()),
                                )],
                            });
                            formatted.push(res.clone());
                            (res, MlirType::AvocetStr)
                        } else {
                            value
                        }
                    })
                    .collect();
                // The Avocet type of each part, which the MLIR type alone does not tell apart
                // (`u64` and `Duration` are `i64` words too): native LLVM formats only the parts
                // Cranelift's native path formats (Week 93).
                let part_tys = parts
                    .iter()
                    .map(|part| match part {
                        MirOperand::Place(place) => self
                            .place_avo_ty(place)
                            .map_or_else(|| "?".to_string(), |ty| ty.to_string()),
                        MirOperand::ConstInt(_)
                        | MirOperand::ConstU64(_)
                        | MirOperand::ConstFloat(_)
                        | MirOperand::ConstFloat32(_)
                        | MirOperand::ConstBool(_)
                        | MirOperand::ConstStr(_) => "const".to_string(),
                        _ => "?".to_string(),
                    })
                    .collect();
                let mut attrs = vec![("part_tys".to_string(), MlirAttr::StrArray(part_tys))];
                if *has_format_spec {
                    attrs.push(("has_format_spec".into(), MlirAttr::Bool(true)));
                }
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.str_interp".to_string(),
                    result: Some((res.clone(), MlirType::AvocetStr)),
                    operands,
                    attrs,
                });
                for text in formatted {
                    self.emit_value_drop(text, MlirType::AvocetStr, &Ty::Str, ops);
                }
                (res, MlirType::AvocetStr)
            }
            MirRvalue::Lambda { params } => {
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.closure".to_string(),
                    result: Some((res.clone(), MlirType::AvocetObj)),
                    operands: Vec::new(),
                    attrs: vec![("params".to_string(), MlirAttr::StrArray(params.clone()))],
                });
                (res, MlirType::AvocetObj)
            }
            MirRvalue::VariantTag(op) => {
                let (v, ty) = self.lower_operand(op, ops);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.variant_tag".to_string(),
                    result: Some((res.clone(), MlirType::I64)),
                    operands: vec![(v, ty)],
                    attrs: Vec::new(),
                });
                (res, MlirType::I64)
            }
            MirRvalue::VariantField {
                operand,
                variant,
                index,
            } => {
                let (v, ty) = self.lower_operand(operand, ops);
                // `ffi.Ptr?` and `Id<T>?` use the zero niche: the value is its own payload.
                if (self.native_release || self.wasm && ty == MlirType::I128)
                    && let MirOperand::Place(place) = operand
                    && let Some(box_ty) = self.place_avo_ty(place)
                    && avocet_hir::is_niche_optional(&box_ty)
                {
                    return (v, ty);
                }
                let out_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetObj);
                let res = self.fresh_val();
                let mut attrs = vec![("index".to_string(), MlirAttr::Int(*index as i64))];
                if let Some(offset) = self.payload_offset(operand, *variant, *index) {
                    attrs.push(("offset".to_string(), MlirAttr::Int(offset as i64)));
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.variant_field".to_string(),
                    result: Some((res.clone(), out_ty.clone())),
                    operands: vec![(v, ty)],
                    attrs,
                });
                (res, out_ty)
            }
            MirRvalue::UnwrapTry(op) => {
                let (v, ty) = self.lower_operand(op, ops);
                // `ffi.Ptr?` and `Id<T>?` use the zero niche: the value is its own payload
                // (Week 97).
                if self.native_release
                    && let MirOperand::Place(place) = op
                    && let Some(Ty::Optional(inner)) = self.place_avo_ty(place)
                    && matches!(
                        inner.named_type_name(),
                        Some(avocet_ffi::FFI_PTR | "std.arena.Id")
                    )
                {
                    return (v, ty);
                }
                let out_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetObj);
                let res = self.fresh_val();
                // Cranelift's native path hands the box to the unwrap: a heap payload is kept
                // and the box released, so a native Release build needs its layout.
                let mut attrs = Vec::new();
                if self.wasm
                    && let MirOperand::Place(place) = op
                    && let Some(box_ty) = self.place_avo_ty(place)
                    && let Ty::Optional(inner) | Ty::Result { ok: inner, .. } = box_ty
                {
                    attrs.push((
                        "payload_rc".to_string(),
                        MlirAttr::Bool(avocet_mir::needs_rc(&inner)),
                    ));
                }
                if self.native_release
                    && let MirOperand::Place(place) = op
                    && let Some(box_ty) = self.place_avo_ty(place)
                    && let Some(layout) =
                        release_layout(self.value_layouts, self.enum_defs, &box_ty)
                    && matches!(layout.chars().next(), Some('O' | 'X'))
                {
                    let payload_rc = match &box_ty {
                        Ty::Optional(inner) | Ty::Result { ok: inner, .. } => {
                            avocet_mir::needs_rc(inner)
                        }
                        _ => false,
                    };
                    attrs.push(("box_layout".to_string(), MlirAttr::Str(layout)));
                    attrs.push(("payload_rc".to_string(), MlirAttr::Bool(payload_rc)));
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.unwrap_try".to_string(),
                    result: Some((res.clone(), out_ty.clone())),
                    operands: vec![(v, ty)],
                    attrs,
                });
                (res, out_ty)
            }
            MirRvalue::PropagateTry(op) => {
                let (v, ty) = self.lower_operand(op, ops);
                let out_ty = self.return_ty.clone().unwrap_or(MlirType::AvocetObj);
                let res = self.fresh_val();
                // Cranelift's native path returns `none` for an optional and the `Err` box
                // itself for a `Result`, re-boxing when source and return `Result` box sizes
                // differ (16B <-> 24B).
                let mut attrs = Vec::new();
                if (self.native_release || self.wasm)
                    && let MirOperand::Place(place) = op
                    && let Some(source) = self.place_avo_ty(place)
                {
                    let optional = matches!(source, Ty::Optional(_));
                    attrs.push(("optional".to_string(), MlirAttr::Bool(optional)));
                    if self.wasm
                        && let Ty::Result { err, .. } = &source
                        && let (Ok(src_size), Ok(dst_size)) = (
                            self.value_layouts.tagged_box_size(&source),
                            self.value_layouts.tagged_box_size(&self.return_avo_ty),
                        )
                    {
                        attrs.push(("source_box_size".into(), MlirAttr::Int(src_size as i64)));
                        attrs.push(("target_box_size".into(), MlirAttr::Int(dst_size as i64)));
                        attrs.push(("err_ty".into(), MlirAttr::Type(ty_to_mlir(err))));
                        attrs.push(("err_rc".into(), MlirAttr::Bool(avocet_mir::needs_rc(err))));
                    }
                    if self.native_release
                        && !optional
                        && let Ty::Result { err, .. } = &source
                        && let (Ok(src_size), Ok(dst_size)) = (
                            self.value_layouts.tagged_box_size(&source),
                            self.value_layouts.tagged_box_size(&self.return_avo_ty),
                        )
                        && src_size != dst_size
                        && let Some(source_layout) =
                            release_layout(self.value_layouts, self.enum_defs, &source)
                    {
                        attrs.push((
                            "target_box_size".to_string(),
                            MlirAttr::Int(dst_size as i64),
                        ));
                        attrs.push(("source_layout".to_string(), MlirAttr::Str(source_layout)));
                        attrs.push(("err_ty".to_string(), MlirAttr::Type(ty_to_mlir(err))));
                        attrs.push((
                            "err_rc".to_string(),
                            MlirAttr::Bool(avocet_mir::needs_rc(err)),
                        ));
                    }
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.propagate_try".to_string(),
                    result: Some((res.clone(), out_ty.clone())),
                    operands: vec![(v, ty)],
                    attrs,
                });
                (res, out_ty)
            }
            MirRvalue::IterNext(op) => {
                let (v, ty) = self.lower_operand(op, ops);
                let out_ty = expected_ty.cloned().unwrap_or(MlirType::I64);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.iter_next".to_string(),
                    result: Some((res.clone(), out_ty.clone())),
                    operands: vec![(v, ty)],
                    attrs: Vec::new(),
                });
                (res, out_ty)
            }
            MirRvalue::AsyncSpawn(desc) => {
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.async_block".to_string(),
                    result: Some((res.clone(), MlirType::AvocetTaskHandle)),
                    operands: Vec::new(),
                    attrs: vec![("desc".to_string(), MlirAttr::Str(desc.clone()))],
                });
                (res, MlirType::AvocetTaskHandle)
            }
            MirRvalue::FloatUnary { op, operand } => {
                let (value, ty) = self.lower_operand(operand, ops);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: format!("avocet.float_{}", op.name()),
                    result: Some((res.clone(), ty.clone())),
                    operands: vec![(value, ty.clone())],
                    attrs: Vec::new(),
                });
                (res, ty)
            }
            MirRvalue::FloatMinMax {
                is_max,
                left,
                right,
            } => {
                let lhs = self.lower_operand(left, ops);
                let rhs = self.lower_operand(right, ops);
                let ty = expected_ty.cloned().unwrap_or_else(|| lhs.1.clone());
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.float_minmax".into(),
                    result: Some((res.clone(), ty.clone())),
                    operands: vec![lhs, rhs],
                    attrs: vec![("is_max".into(), MlirAttr::Bool(*is_max))],
                });
                (res, ty)
            }
            MirRvalue::Call { callee, args } => {
                match (callee.as_str(), args.as_slice()) {
                    ("$map_for_next", [keys, index, len]) => {
                        let result = self.fresh_val();
                        if let Some(cursor) = self.map_cursor_arg(keys) {
                            ops.push(MlirOp::AvocetGeneric {
                                op_name: "avocet.map_iter_next".into(),
                                result: Some((result.clone(), MlirType::I1)),
                                operands: vec![(cursor, MlirType::AvocetPtr)],
                                attrs: Vec::new(),
                            });
                        } else {
                            let (lhs, ty) = self.lower_operand(&index.operand, ops);
                            let (rhs, _) = self.lower_operand(&len.operand, ops);
                            ops.push(MlirOp::CmpI {
                                result: result.clone(),
                                pred: CmpIPred::Slt,
                                lhs,
                                rhs,
                                ty,
                            });
                        }
                        return (result, MlirType::I1);
                    }
                    ("$map_for_advance", [keys, index]) => {
                        if self.map_cursor_arg(keys).is_some() {
                            return self.lower_operand(&MirOperand::ConstInt("0".into()), ops);
                        }
                        let (lhs, ty) = self.lower_operand(&index.operand, ops);
                        let (rhs, _) = self.lower_operand(&MirOperand::ConstInt("1".into()), ops);
                        let result = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: result.clone(),
                            op: ArithIntBinOp::AddI,
                            lhs,
                            rhs,
                            ty: ty.clone(),
                        });
                        return (result, ty);
                    }
                    ("$map_for_end", [_, keys]) => {
                        if let Some(cursor) = self.map_cursor_arg(keys) {
                            ops.push(MlirOp::AvocetGeneric {
                                op_name: "avocet.map_iter_end".into(),
                                result: None,
                                operands: vec![(cursor, MlirType::AvocetPtr)],
                                attrs: Vec::new(),
                            });
                        }
                        return self.lower_operand(&MirOperand::ConstUnit, ops);
                    }
                    _ => {}
                }

                if self.native_release
                    && matches!(
                        callee.as_str(),
                        "std.par.map" | "std.par.zip_map" | "std.par.reduce"
                    )
                    && self.par_lambdas.contains_key(&span)
                {
                    return self.lower_native_par(callee, args, span, ops);
                }
                // A component has no tasks, so the check after `await` never cancels.
                if self.wasm && callee == "task.is_cancelled" && args.is_empty() {
                    return self.lower_operand(&MirOperand::ConstBool(false), ops);
                }
                if (self.native_release || self.wasm)
                    && let Some(type_name) = callee.strip_prefix("$numeric_clamp:")
                    && let Some(ty) = Ty::from_primitive_name(type_name)
                    && let [x, lo, hi] = args.as_slice()
                {
                    let mut operands = vec![
                        self.lower_operand(&x.operand, ops),
                        self.lower_operand(&lo.operand, ops),
                        self.lower_operand(&hi.operand, ops),
                    ];
                    let result_ty = expected_ty.cloned().unwrap_or_else(|| ty_to_mlir(&ty));
                    // WASM compares integers as 64-bit words widened with their signedness.
                    let mut clamp_ty = result_ty.clone();
                    if self.wasm
                        && matches!(result_ty, MlirType::I8 | MlirType::I16 | MlirType::I32)
                    {
                        for (value, value_ty) in &mut operands {
                            *value = self.coerce_int(
                                value.clone(),
                                value_ty,
                                &MlirType::I64,
                                int_signed(&ty),
                                ops,
                            );
                            *value_ty = MlirType::I64;
                        }
                        clamp_ty = MlirType::I64;
                    }
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.checked_clamp".into(),
                        result: Some((res.clone(), clamp_ty.clone())),
                        operands,
                        attrs: vec![
                            ("value_type".into(), MlirAttr::Str(ty.to_string())),
                            (
                                "bounds_proven_valid".into(),
                                MlirAttr::Bool(clamp_bounds_are_proven_valid(
                                    &ty,
                                    &lo.operand,
                                    &hi.operand,
                                )),
                            ),
                        ],
                    });
                    if clamp_ty != result_ty {
                        let narrow = self.coerce_type(res, &clamp_ty, &result_ty, ops);
                        return (narrow, result_ty);
                    }
                    return (res, result_ty);
                }
                if self.native_release
                    && !self.fn_ret_tys.contains_key(callee)
                    && let Some((receiver, "__slice", [start, end])) =
                        Self::wasm_method(&self.wasm_named_receivers, callee, args)
                {
                    let receiver_ty = self.place_avo_ty(&receiver);
                    if matches!(receiver_ty, Some(Ty::List(_))) {
                        let list = self.lower_place_read(&receiver, ops);
                        let operands = vec![
                            list,
                            self.lower_operand(&start.operand, ops),
                            self.lower_operand(&end.operand, ops),
                        ];
                        // A list of boxes or of scalars stored at their natural size (`[i64]`,
                        // `[f64]`, `[bool]`): the runtime copies each element by the list's stride.
                        if let Some(list_ty) = match operands.as_slice() {
                            [
                                (_, list_ty @ (MlirType::AvocetList | MlirType::TensorDyn(_))),
                                (_, MlirType::I64),
                                (_, MlirType::I64),
                            ] => Some(list_ty.clone()),
                            _ => None,
                        } {
                            let result = self.fresh_val();
                            let dup_elements = matches!(
                                receiver_ty,
                                Some(Ty::List(ref elem)) if avocet_mir::needs_rc(elem)
                            );
                            ops.push(MlirOp::AvocetGeneric {
                                op_name: "avocet.list_slice".into(),
                                result: Some((result.clone(), list_ty.clone())),
                                operands,
                                attrs: vec![("dup_elements".into(), MlirAttr::Bool(dup_elements))],
                            });
                            return (result, list_ty);
                        }
                    }
                }
                if (self.native_release || self.wasm)
                    && callee == ".get"
                    && let [map, key] = args.as_slice()
                    && let MirOperand::Place(place) = &map.operand
                    && let Some(ty @ Ty::Map { .. }) = self.place_avo_ty(place)
                    && let Ty::Map { value, .. } = &ty
                    && let Some(mut attrs) = self.map_value_attrs(value)
                {
                    let result = self.fresh_val();
                    let result_ty = Ty::Optional(value.clone());
                    let result_mlir_ty = ty_to_mlir(&result_ty);
                    let operands = vec![
                        self.lower_operand(&map.operand, ops),
                        self.lower_operand(&key.operand, ops),
                    ];
                    attrs.push((
                        "value_signed".into(),
                        MlirAttr::Bool(matches!(value.as_ref(), Ty::I8 | Ty::I16 | Ty::I32)),
                    ));
                    attrs.push((
                        "niche_optional".into(),
                        MlirAttr::Bool(avocet_hir::is_niche_optional(&result_ty)),
                    ));
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_try_get".into(),
                        result: Some((result.clone(), result_mlir_ty.clone())),
                        operands,
                        attrs,
                    });
                    return (result, result_mlir_ty);
                }
                if (self.native_release || self.wasm)
                    && callee == "value.__map_get"
                    && let [map, key] = args.as_slice()
                    && let MirOperand::Place(place) = &map.operand
                    && let Some(ty @ Ty::Map { .. }) = self.place_avo_ty(place)
                    && let Ty::Map { value, .. } = &ty
                    && let Some(attrs) = self.map_value_attrs(value)
                {
                    let result = self.fresh_val();
                    let ty = ty_to_mlir(value);
                    if let Some(cursor) = self.map_cursor_index(&key.operand) {
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.map_iter_value".into(),
                            result: Some((result.clone(), ty.clone())),
                            operands: vec![(cursor, MlirType::AvocetPtr)],
                            attrs,
                        });
                        // The MIR Map read returns an owned value. Retain its heap object
                        // directly without cloning the slot or performing a keyed lookup.
                        if avocet_mir::needs_rc(value) {
                            ops.push(MlirOp::AvocetDup {
                                value: result.clone(),
                                ty: ty.clone(),
                                avocet_ty: value.to_string(),
                            });
                        }
                        return self.read_map_value(result, ty, value, ops);
                    }
                    let operands = vec![
                        self.lower_operand(&map.operand, ops),
                        self.lower_operand(&key.operand, ops),
                    ];
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_get".into(),
                        result: Some((result.clone(), ty.clone())),
                        operands,
                        attrs,
                    });
                    return self.read_map_value(result, ty, value, ops);
                }
                if (self.native_release || self.wasm)
                    && callee == ".remove"
                    && let [map, key] = args.as_slice()
                    && let MirOperand::Place(place) = &map.operand
                    && let Some(ty @ Ty::Map { .. }) = self.place_avo_ty(place)
                    && let Ty::Map { value, .. } = &ty
                    && let Some(mut attrs) = self.map_value_attrs(value)
                {
                    let result = self.fresh_val();
                    let opt_ty = Ty::Optional(value.clone());
                    let result_ty = expected_ty.cloned().unwrap_or_else(|| ty_to_mlir(&opt_ty));
                    let (unique_map, unique_map_ty) = self.lower_wasm_make_unique(place, &ty, ops);
                    let operands = vec![
                        (unique_map, unique_map_ty),
                        self.lower_operand(&key.operand, ops),
                    ];
                    attrs.push((
                        "value_signed".into(),
                        MlirAttr::Bool(matches!(value.as_ref(), Ty::I8 | Ty::I16 | Ty::I32)),
                    ));
                    attrs.push((
                        "niche_optional".into(),
                        MlirAttr::Bool(avocet_hir::is_niche_optional(&opt_ty)),
                    ));
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_remove".into(),
                        result: Some((result.clone(), result_ty.clone())),
                        operands,
                        attrs,
                    });
                    return (result, result_ty);
                }
                if (self.native_release || self.wasm)
                    && callee == ".contains"
                    && let [map, key] = args.as_slice()
                    && let MirOperand::Place(place) = &map.operand
                    && matches!(self.place_avo_ty(place), Some(Ty::Map { .. }))
                {
                    let result = self.fresh_val();
                    let result_ty = MlirType::I1;
                    let operands = vec![
                        self.lower_operand(&map.operand, ops),
                        self.lower_operand(&key.operand, ops),
                    ];
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_contains".into(),
                        result: Some((result.clone(), result_ty.clone())),
                        operands,
                        attrs: Vec::new(),
                    });
                    return (result, result_ty);
                }
                // `map.keys()`: the runtime copies the keys into a new list at the stride
                // Cranelift uses (one byte for `bool`, a word otherwise).
                if (self.native_release || self.wasm || callee == ".__map_for_keys")
                    && matches!(callee.as_str(), ".keys" | ".__map_for_keys")
                    && let [map] = args.as_slice()
                    && let MirOperand::Place(place) = &map.operand
                    && let Some(ty @ Ty::Map { .. }) = self.place_avo_ty(place)
                    && let Ty::Map { key, value } = &ty
                    && map_descriptor_attrs(self.value_layouts, self.enum_defs, value).is_some()
                {
                    let result = self.fresh_val();
                    let list_ty = ty_to_mlir(&Ty::List(key.clone()));
                    let stride = if **key == Ty::Bool { 1 } else { 8 };
                    let operands = vec![self.lower_operand(&map.operand, ops)];
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_keys".into(),
                        result: Some((result.clone(), list_ty.clone())),
                        operands,
                        attrs: vec![("stride".into(), MlirAttr::Int(stride))],
                    });
                    return (result, list_ty);
                }
                // Build a closure whose entry adapts the target to its indirect call ABI.
                if (self.native_release || self.wasm)
                    && let Some(target) = callee.strip_prefix("value.__closure$")
                    && let Some((captures, env)) = self.closure_env_attrs(args)
                {
                    let mut operands = Vec::with_capacity(args.len());
                    for (arg, ty) in args.iter().zip(&captures) {
                        let value = self.lower_operand(&arg.operand, ops);
                        if avocet_mir::needs_rc(ty) {
                            ops.push(MlirOp::AvocetDup {
                                value: value.0.clone(),
                                ty: value.1.clone(),
                                avocet_ty: ty.to_string(),
                            });
                        }
                        operands.push(value);
                    }
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.closure_new".into(),
                        result: Some((res.clone(), MlirType::AvocetObj)),
                        operands,
                        attrs: [
                            vec![("target".into(), MlirAttr::Str(target.to_string()))],
                            env,
                        ]
                        .concat(),
                    });
                    return (res, MlirType::AvocetObj);
                }
                if (self.native_release || self.wasm)
                    && callee == "value.__invoke"
                    && let Some(MirOperand::Place(closure)) = args.first().map(|a| &a.operand)
                    && let Some(Ty::Fn { params, ret }) = self.place_avo_ty(closure)
                    && fn_value_words(&params, &ret)
                    && params.len() + 1 == args.len()
                {
                    let mut operands = vec![self.lower_place_read(closure, ops)];
                    for (arg, ty) in args[1..].iter().zip(&params) {
                        let value = self.lower_operand(&arg.operand, ops);
                        let expected = ty_to_mlir(ty);
                        let value = self.coerce_type(value.0, &value.1, &expected, ops);
                        operands.push((value, expected));
                    }
                    let exts = params
                        .iter()
                        .map(|ty| {
                            if matches!(ty, Ty::I8 | Ty::I16 | Ty::I32) {
                                "s".to_string()
                            } else {
                                "z".to_string()
                            }
                        })
                        .collect();
                    let res_ty = expected_ty.cloned().unwrap_or_else(|| ty_to_mlir(&ret));
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.invoke".into(),
                        result: Some((res.clone(), res_ty.clone())),
                        operands,
                        attrs: vec![("exts".into(), MlirAttr::StrArray(exts))],
                    });
                    return (res, res_ty);
                }
                // `Some(x)` of a zero-niche optional (`Id<T>?`, `ffi.Ptr<T>?`) is `x` itself, as
                // in Cranelift (Week 97).
                if self.native_release
                    && callee == "Some"
                    && let [arg] = args.as_slice()
                    && matches!(expected_avo_ty, Some(Ty::Optional(inner))
                        if matches!(inner.named_type_name(), Some(avocet_ffi::FFI_PTR | "std.arena.Id")))
                {
                    return self.lower_operand(&arg.operand, ops);
                }
                // C calls and the callback built-ins (Week 95).
                if self.native_release
                    && let Some(value) = self.lower_native_ffi_call(callee, args, expected_ty, ops)
                {
                    return value;
                }
                // Python FFI dynamic bridge (`use py`, `py.*`, `py.Object`, `PyError`).
                if self.native_release
                    && let Some(value) =
                        self.lower_native_py_call(callee, args, expected_avo_ty, ops)
                {
                    return value;
                }
                // A tuple variant constructor allocates the enum box Cranelift's native path
                // allocates: the tag, then one word per payload; it dups heap payloads (Week 94).
                if self.native_release
                    && let Some((tag, payload_tys)) =
                        self.native_enum_variant(callee, args.len(), expected_avo_ty)
                {
                    let mut operands = Vec::with_capacity(args.len());
                    for (arg, ty) in args.iter().zip(payload_tys.iter()) {
                        let (value, value_ty) = self.lower_operand(&arg.operand, ops);
                        let value = self.coerce_none(&ty_to_mlir(ty), value, value_ty, ops);
                        if avocet_mir::needs_rc(ty) {
                            ops.push(MlirOp::AvocetDup {
                                value: value.0.clone(),
                                ty: value.1.clone(),
                                avocet_ty: ty.to_string(),
                            });
                        }
                        operands.push(value);
                    }
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.enum_new".into(),
                        result: Some((res.clone(), MlirType::AvocetObj)),
                        operands,
                        attrs: self.enum_box_attrs(callee, tag, &payload_tys),
                    });
                    return (res, MlirType::AvocetObj);
                }
                // `xs.push(v)` on every target. The other list mutations and the remaining method
                // rewrites below are native-specific or WASI-specific.
                if let Some((receiver, method, method_args)) =
                    Self::wasm_method(&self.wasm_named_receivers, callee, args)
                    && let Some(Ty::List(elem)) = self.place_avo_ty(&receiver)
                    && method == "push"
                    && let [arg] = method_args
                {
                    let (value, value_ty) = self.lower_operand(&arg.operand, ops);
                    let value = self.coerce_none(&ty_to_mlir(&elem), value, value_ty, ops);
                    // A shared list is copied before the push, as Cranelift's native path does
                    // for `xs.push(v)` (MIR inserts `make_unique` only for a `mut` argument).
                    let list_ty = Ty::List(elem.clone());
                    let list = self.lower_wasm_make_unique(&receiver, &list_ty, ops);
                    if avocet_mir::needs_rc(&elem) {
                        ops.push(MlirOp::AvocetDup {
                            value: value.0.clone(),
                            ty: value.1.clone(),
                            avocet_ty: elem.to_string(),
                        });
                    }
                    let attrs = self.list_push_attrs(&elem);
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.list_push".into(),
                        result: None,
                        operands: vec![list, value],
                        attrs,
                    });
                    return (self.emit_default_value(&MlirType::I64, ops), MlirType::I64);
                }
                if let Some((receiver, method, method_args)) =
                    Self::wasm_method(&self.wasm_named_receivers, callee, args)
                    && let Some(Ty::List(elem)) = self.place_avo_ty(&receiver)
                    && matches!(method, "insert" | "__pop" | "__remove" | "clear")
                {
                    let list_ty = Ty::List(elem.clone());
                    let list = self.lower_wasm_make_unique(&receiver, &list_ty, ops);
                    let attrs = self.list_mutation_attrs(&elem);
                    let ret_ty = expected_ty.cloned().unwrap_or_else(|| {
                        if matches!(method, "__pop" | "__remove") {
                            ty_to_mlir(&Ty::Optional(elem.clone()))
                        } else {
                            MlirType::I64
                        }
                    });
                    let operation = match method {
                        "insert" => {
                            let [index, value] = method_args else {
                                return (self.emit_default_value(&ret_ty, ops), ret_ty);
                            };
                            let index = self.lower_operand(&index.operand, ops);
                            let (value, value_ty) = self.lower_operand(&value.operand, ops);
                            let value = self.coerce_none(&ty_to_mlir(&elem), value, value_ty, ops);
                            let elem_ty = ty_to_mlir(&elem);
                            let value =
                                (self.coerce_type(value.0, &value.1, &elem_ty, ops), elem_ty);
                            if avocet_mir::needs_rc(&elem) {
                                ops.push(MlirOp::AvocetDup {
                                    value: value.0.clone(),
                                    ty: value.1.clone(),
                                    avocet_ty: elem.to_string(),
                                });
                            }
                            ("avocet.list_insert", vec![list, index, value], None)
                        }
                        "__remove" => {
                            let [index] = method_args else {
                                return (self.emit_default_value(&ret_ty, ops), ret_ty);
                            };
                            let index = self.lower_operand(&index.operand, ops);
                            let result = self.fresh_val();
                            (
                                "avocet.list_remove",
                                vec![list, index],
                                Some((result, ret_ty.clone())),
                            )
                        }
                        "__pop" => {
                            let result = self.fresh_val();
                            (
                                "avocet.list_pop",
                                vec![list],
                                Some((result, ret_ty.clone())),
                            )
                        }
                        "clear" => ("avocet.list_clear", vec![list], None),
                        _ => unreachable!(),
                    };
                    let (op_name, operands, result) = operation;
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: op_name.into(),
                        result: result.clone(),
                        operands,
                        attrs,
                    });
                    if let Some((value, ty)) = result {
                        return (value, ty);
                    }
                    return (self.emit_default_value(&ret_ty, ops), ret_ty);
                }
                // `xs.len()` on a list or map reads its length like the `.len` field (Week 93).
                if !self.fn_ret_tys.contains_key(callee)
                    && let Some((receiver, "len", [])) =
                        Self::wasm_method(&self.wasm_named_receivers, callee, args)
                    && match self.place_avo_ty(&receiver) {
                        Some(Ty::List(_)) => !self.wasm,
                        Some(Ty::Map { .. }) => true,
                        _ => false,
                    }
                {
                    let len = MirPlace::Field {
                        base: Box::new(receiver),
                        field: "len".into(),
                    };
                    return self.lower_place_read(&len, ops);
                }
                // These compiler-internal operations are reached only after a cursor bounds check.
                if let (operation @ (".__utf8_byte" | ".__utf8_char"), [text, index]) =
                    (callee.as_str(), args.as_slice())
                {
                    let byte = operation == ".__utf8_byte";
                    let ty = if byte {
                        MlirType::I64
                    } else {
                        MlirType::AvocetStr
                    };
                    let res = self.fresh_val();
                    let text = self.lower_operand(&text.operand, ops);
                    let index = self.lower_operand(&index.operand, ops);
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: if byte {
                            "avocet.utf8_byte"
                        } else {
                            "avocet.utf8_char"
                        }
                        .into(),
                        result: Some((res.clone(), ty.clone())),
                        operands: vec![text, index],
                        attrs: vec![],
                    });
                    return (res, ty);
                }
                // A built-in `str` method calls the runtime function Cranelift's native path
                // calls; it borrows its arguments and returns a fresh value (Week 93).
                if !self.fn_ret_tys.contains_key(callee)
                    && let Some((receiver, method, method_args)) =
                        Self::wasm_method(&self.wasm_named_receivers, callee, args)
                    && self.place_avo_ty(&receiver) == Some(Ty::Str)
                    && let Some((_, _, ret)) = crate::llvm_lower::str_method_sig(method)
                    && (!self.wasm
                        || matches!(
                            method,
                            "chars"
                                | "lines"
                                | "split"
                                | "trim"
                                | "trim_start"
                                | "trim_end"
                                | "replace"
                                | "contains"
                                | "starts_with"
                                | "ends_with"
                                | "__find"
                                | "repeat"
                                | "slice"
                                | "compare"
                                | "to_upper"
                                | "to_lower"
                                | "pad_left"
                                | "pad_right"
                                | "__is_int"
                                | "__to_int"
                                | "__is_float"
                                | "__to_float"
                        ))
                {
                    let mut operands = vec![self.lower_place_read(&receiver, ops)];
                    operands.extend(
                        method_args
                            .iter()
                            .map(|arg| self.lower_operand(&arg.operand, ops)),
                    );
                    let res_ty = match ret {
                        "ptr" => MlirType::AvocetStr,
                        "list" => MlirType::AvocetList,
                        "bool" => MlirType::I1,
                        "double" => MlirType::F64,
                        _ => MlirType::I64,
                    };
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.str_method".into(),
                        result: Some((res.clone(), res_ty.clone())),
                        operands,
                        attrs: vec![("method".into(), MlirAttr::Str(method.to_string()))],
                    });
                    return (res, res_ty);
                }
                // `parts.join(sep)` over `[str]` calls Cranelift's `avocet_str_join`; it borrows
                // the list and the separator and returns a fresh string.
                if !self.fn_ret_tys.contains_key(callee)
                    && let Some((receiver, "__join", [sep])) =
                        Self::wasm_method(&self.wasm_named_receivers, callee, args)
                    && matches!(self.place_avo_ty(&receiver), Some(Ty::List(elem)) if *elem == Ty::Str)
                {
                    let operands = vec![
                        self.lower_place_read(&receiver, ops),
                        self.lower_operand(&sep.operand, ops),
                    ];
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.str_join".into(),
                        result: Some((res.clone(), MlirType::AvocetStr)),
                        operands,
                        attrs: Vec::new(),
                    });
                    return (res, MlirType::AvocetStr);
                }
                // Remaining native synchronous built-in methods, `std.time`, `std.json`, and
                // `CORE_FNS` system module calls (0.1.7-w8, LLVM-1 Stage 1).
                if self.native_release
                    && !self.fn_ret_tys.contains_key(callee)
                    && let Some(lowered) =
                        self.lower_native_sync_call(callee, args, expected_ty, expected_avo_ty, ops)
                {
                    return lowered;
                }
                // `Pool.new` / `Pool.with_capacity` on the native path: a pool that owns one
                // reference to each value and releases it as the element's layout says (Week 97).
                if self.native_release
                    && matches!(
                        callee.as_str(),
                        "std.arena.Pool.new" | "std.arena.Pool.with_capacity"
                    )
                    && let Some(elem) = expected_avo_ty.and_then(pool_elem)
                {
                    let cap = match args.first() {
                        Some(arg) => self.lower_operand(&arg.operand, ops),
                        None => (self.emit_default_value(&MlirType::I64, ops), MlirType::I64),
                    };
                    let mut attrs = pool_elem_attrs(self.value_layouts, self.enum_defs, elem)
                        .unwrap_or_default();
                    let op_name = if callee.ends_with(".with_capacity") {
                        "Pool.with_capacity"
                    } else {
                        "Pool.new"
                    };
                    attrs.push(("op".to_string(), MlirAttr::Str(op_name.to_string())));
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.pool_new".into(),
                        result: Some((res.clone(), MlirType::AvocetObj)),
                        operands: vec![cap],
                        attrs,
                    });
                    return (res, MlirType::AvocetObj);
                }
                // `std.arena.Pool<T>` methods as Cranelift's `ArenaOp`s lower them (Week 97).
                if self.native_release
                    && !self.fn_ret_tys.contains_key(callee)
                    && let Some((receiver, method, method_args)) =
                        Self::wasm_method(&self.wasm_named_receivers, callee, args)
                    && matches!(
                        method,
                        "insert"
                            | "get"
                            | "set"
                            | "remove"
                            | "contains"
                            | "len"
                            | "is_empty"
                            | "clear"
                    )
                    && let Some(ty) = self.place_avo_ty(&receiver)
                    && let Some(elem) = pool_elem(&ty).cloned()
                {
                    let elem_ty = ty_to_mlir(&elem);
                    let mut operands = Vec::with_capacity(method_args.len() + 1);
                    for (i, arg) in method_args.iter().enumerate() {
                        let (value, value_ty) = self.lower_operand(&arg.operand, ops);
                        // The value argument of `insert(v)` and `set(id, v)`.
                        let is_value = (method, i) == ("insert", 0) || (method, i) == ("set", 1);
                        operands.push(if is_value {
                            (
                                self.coerce_type(value, &value_ty, &elem_ty, ops),
                                elem_ty.clone(),
                            )
                        } else {
                            (value, value_ty)
                        });
                    }
                    let pool = if matches!(method, "insert" | "set" | "remove" | "clear") {
                        self.lower_wasm_make_unique(&receiver, &ty, ops)
                    } else {
                        self.lower_place_read(&receiver, ops)
                    };
                    operands.insert(0, pool);
                    let attrs = pool_elem_attrs(self.value_layouts, self.enum_defs, &elem)
                        .unwrap_or_default();
                    let result_ty = expected_ty.cloned().unwrap_or(MlirType::I64);
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: format!("avocet.pool.{method}"),
                        result: Some((res.clone(), result_ty.clone())),
                        operands,
                        attrs,
                    });
                    return (res, result_ty);
                }
                if self.wasm
                    && let Some((receiver, method, method_args)) =
                        Self::wasm_method(&self.wasm_named_receivers, callee, args)
                    && let Some(ty) = self.place_avo_ty(&receiver)
                {
                    let system = match (&ty, method) {
                        (Ty::Str, "starts_with" | "contains") => {
                            Some(format!("std.core.string.{method}"))
                        }
                        (Ty::Named { name, .. }, _)
                            if name == "std.time.Duration" || name == "std.time.Instant" =>
                        {
                            Some(format!("{name}.{method}"))
                        }
                        _ => None,
                    };
                    if let Some(system) = system {
                        let mut operands = vec![self.lower_place_read(&receiver, ops)];
                        operands.extend(
                            method_args
                                .iter()
                                .map(|arg| self.lower_operand(&arg.operand, ops)),
                        );
                        // The checked `i64` division, as in the native backends.
                        if system == "std.time.Duration.div"
                            && let [value, divisor] = operands.as_slice()
                        {
                            return self.lower_binop(
                                BinaryOp::Div,
                                value.clone(),
                                divisor.clone(),
                                [Some(true), Some(true)],
                                ops,
                            );
                        }
                        let res = self.fresh_val();
                        let ty = expected_ty.cloned().unwrap_or(MlirType::I64);
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.call_builtin".into(),
                            result: Some((res.clone(), ty.clone())),
                            operands,
                            attrs: vec![("callee".into(), MlirAttr::Str(system))],
                        });
                        return (res, ty);
                    }
                    if matches!(ty, Ty::List(_) | Ty::Str)
                        && method == "len"
                        && method_args.is_empty()
                    {
                        let input = self.lower_place_read(&receiver, ops);
                        let res = self.fresh_val();
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.len".into(),
                            result: Some((res.clone(), MlirType::I64)),
                            operands: vec![input],
                            attrs: vec![],
                        });
                        return (res, MlirType::I64);
                    }
                    if let Ty::Named {
                        name,
                        args: type_args,
                        ..
                    } = &ty
                        && name == "std.arena.Pool"
                        && let [element] = type_args.as_slice()
                    {
                        let mut operands = method_args
                            .iter()
                            .map(|arg| self.lower_operand(&arg.operand, ops))
                            .collect::<Vec<_>>();
                        let pool = if matches!(method, "insert" | "set" | "remove" | "clear") {
                            self.lower_wasm_make_unique(&receiver, &ty, ops)
                        } else {
                            self.lower_place_read(&receiver, ops)
                        };
                        operands.insert(0, pool);
                        let result_ty = expected_ty.cloned().unwrap_or(MlirType::I64);
                        let res = self.fresh_val();
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: format!("avocet.pool.{method}"),
                            result: Some((res.clone(), result_ty.clone())),
                            operands,
                            attrs: vec![
                                (
                                    "elem_rc".into(),
                                    MlirAttr::Bool(avocet_mir::needs_rc(element)),
                                ),
                                ("pool_ty".into(), MlirAttr::Str(ty.to_string())),
                            ],
                        });
                        return (res, result_ty);
                    }
                }
                let method_target = callee.strip_prefix('.').and_then(|name| {
                    let MirOperand::Place(receiver) = &args.first()?.operand else {
                        return None;
                    };
                    let ty = self.place_avo_ty(receiver)?;
                    // Monomorphized method bodies include the concrete receiver type;
                    // linked bodies use the receiver's spelling in the entry module.
                    if matches!(&ty, Ty::Named { name, args } if !args.is_empty() || name.contains('<'))
                    {
                        let linked = format!("{ty}.{name}");
                        if self.fn_ret_tys.contains_key(&linked) {
                            return Some(linked);
                        }
                        if self.fn_ret_tys.contains_key(name) {
                            return Some(name.to_string());
                        }
                    }
                    let type_name = ty.named_type_name()?;
                    let qualified = format!("{type_name}.{name}");
                    if self.fn_ret_tys.contains_key(&qualified) {
                        return Some(qualified);
                    }
                    // A trait method is named `<Gauge as Describe>.describe`: the one trait
                    // implementation of the type with this method (Week 97).
                    let prefix = format!("<{type_name} as ");
                    let suffix = format!(">.{name}");
                    let mut impls = self
                        .fn_ret_tys
                        .keys()
                        .filter(|key| key.starts_with(&prefix) && key.ends_with(&suffix));
                    match (impls.next(), impls.next()) {
                        (Some(only), None) => Some(only.clone()),
                        _ => Some(qualified),
                    }
                });
                let callee = method_target.as_ref().unwrap_or(callee);
                let local_call = self.fn_ret_tys.contains_key(callee);
                let lowered_args: Vec<(MlirValue, MlirType)> = args
                    .iter()
                    .enumerate()
                    .map(|(i, a)| {
                        let by_slot = self.wasm
                            || self.native_release
                                && matches!(a.operand, MirOperand::Place(_))
                                && !self.direct_lists.contains(&(callee.clone(), i));
                        if by_slot && local_call && a.pass_by_mut {
                            self.lower_wasm_mut_arg(a, ops)
                        } else {
                            self.lower_operand(&a.operand, ops)
                        }
                    })
                    .collect();

                // Dedicated `avocet` dialect calls (RFC-0003 §2 & §5.2):
                if callee == "std.par.map" || callee == "std.par.zip_map" {
                    let res_ty = expected_ty
                        .cloned()
                        .unwrap_or_else(|| MlirType::TensorDyn(Box::new(MlirType::F32)));
                    let kernel_body =
                        self.par_lambdas
                            .get(&span)
                            .cloned()
                            .map(|(lparams, lbody)| {
                                self.lower_par_kernel_lambda(&lparams, &lbody, span, ops)
                            });
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetParMap {
                        result: res.clone(),
                        inputs: lowered_args,
                        result_ty: res_ty.clone(),
                        kernel_desc: callee.clone(),
                        kernel_body,
                    });
                    return (res, res_ty);
                }
                if callee == "std.par.reduce" {
                    let res_ty = expected_ty.cloned().unwrap_or(MlirType::F32);
                    let input = lowered_args.first().cloned().unwrap_or_else(|| {
                        let z = self.emit_default_value(&MlirType::AvocetList, ops);
                        (z, MlirType::AvocetList)
                    });
                    let init = lowered_args.get(1).cloned().unwrap_or_else(|| {
                        let z = self.emit_default_value(&res_ty, ops);
                        (z, res_ty.clone())
                    });
                    let kernel_body =
                        self.par_lambdas
                            .get(&span)
                            .cloned()
                            .map(|(lparams, lbody)| {
                                self.lower_par_kernel_lambda(&lparams, &lbody, span, ops)
                            });
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetParReduce {
                        result: res.clone(),
                        input,
                        init,
                        result_ty: res_ty.clone(),
                        op_desc: callee.clone(),
                        kernel_body,
                    });
                    return (res, res_ty);
                }
                if callee == "task.scope" {
                    let res_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetObj);
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetTaskScope {
                        result: Some((res.clone(), res_ty.clone())),
                        args: lowered_args,
                    });
                    return (res, res_ty);
                }
                if callee == ".spawn" || callee.ends_with(".spawn") {
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetTaskSpawn {
                        result: res.clone(),
                        args: lowered_args,
                    });
                    return (res, MlirType::AvocetTaskHandle);
                }

                // Known user function in this module -> standard `func.call @callee(...)`
                if let Some(known_ret) = self.fn_ret_tys.get(callee) {
                    match known_ret {
                        Some(rty) => {
                            let res = self.fresh_val();
                            ops.push(MlirOp::FuncCall {
                                result: Some((res.clone(), rty.clone())),
                                callee: callee.clone(),
                                args: lowered_args,
                            });
                            return (res, rty.clone());
                        }
                        None => {
                            ops.push(MlirOp::FuncCall {
                                result: None,
                                callee: callee.clone(),
                                args: lowered_args,
                            });
                            let unit_v = self.emit_default_value(&MlirType::I64, ops);
                            return (unit_v, MlirType::I64);
                        }
                    }
                }

                // WASM formats an integer from its 64-bit word, and an `i32` word does not say
                // whether it holds a `u32`: widen narrow integers with their signedness first.
                let mut lowered_args = lowered_args;
                let mut box_attrs = Vec::new();
                if self.wasm {
                    let tagged = |payload: &Ty| (vec![payload.clone()], expected_avo_ty);
                    // `Some`/`Ok`/`Err` own their argument; an enum constructor borrows its
                    // arguments, so it dups the heap payloads it stores, as on native targets.
                    let mut borrows_payloads = false;
                    let (payload_tys, tagged_ty) = match (callee.as_str(), expected_avo_ty) {
                        ("Some", Some(Ty::Optional(inner))) => tagged(inner),
                        ("Ok", Some(Ty::Result { ok, .. })) => tagged(ok),
                        ("Err", Some(Ty::Result { err, .. })) => tagged(err),
                        _ => self
                            .enum_variant_payloads(callee, args.len(), expected_avo_ty)
                            .map_or_else(Default::default, |(_, tys, _)| {
                                borrows_payloads = true;
                                (tys, None)
                            }),
                    };
                    // One payload is at the same offset in a tagged box and in an enum box; the
                    // tagged box has the size of its widest payload.
                    if let Ok(mut layout) = self.value_layouts.enum_box_layout(&payload_tys) {
                        if let Some(Ok(size)) =
                            tagged_ty.map(|ty| self.value_layouts.tagged_box_size(ty))
                        {
                            layout.size = size;
                        }
                        box_attrs = layout_attrs(&layout);
                    }
                    for (lowered, ty) in lowered_args.iter_mut().zip(&payload_tys) {
                        let (value, value_ty) = lowered.clone();
                        *lowered = self.coerce_none(&ty_to_mlir(ty), value, value_ty, ops);
                        if borrows_payloads && avocet_mir::needs_rc(ty) {
                            ops.push(MlirOp::AvocetDup {
                                value: lowered.0.clone(),
                                ty: lowered.1.clone(),
                                avocet_ty: ty.to_string(),
                            });
                        }
                    }
                }
                if self.wasm && matches!(callee.as_str(), "$print" | "$println") {
                    for (arg, lowered) in args.iter().zip(lowered_args.iter_mut()) {
                        let (value, ty) = lowered.clone();
                        if matches!(ty, MlirType::I8 | MlirType::I16 | MlirType::I32)
                            && let Some(signed) = self.operand_signed(&arg.operand)
                        {
                            let wide =
                                self.coerce_int(value, &ty, &MlirType::I64, Some(signed), ops);
                            *lowered = (wide, MlirType::I64);
                        }
                    }
                }

                // External / builtin call (`Ok`, `Err`, `Some`, `print`, `std.*`).
                let res_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetObj);
                let res = self.fresh_val();
                let mut attrs = vec![("callee".to_string(), MlirAttr::Str(callee.clone()))];
                attrs.extend(box_attrs);
                if self.native_release
                    && matches!(callee.as_str(), "Some" | "Ok" | "Err")
                    && let Some(dest_ty) = expected_avo_ty
                    && let Ok(box_size) = self.value_layouts.tagged_box_size(dest_ty)
                    && box_size != 16
                {
                    attrs.push(("box_size".to_string(), MlirAttr::Int(box_size as i64)));
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.call_builtin".to_string(),
                    result: Some((res.clone(), res_ty.clone())),
                    operands: lowered_args,
                    attrs,
                });
                (res, res_ty)
            }
        }
    }
}

/// The primitive comparison of a Map value type for `avocet.map_eq`, or `None` when its
/// values compare through their generated equality function.
fn map_value_kind(ty: &Ty) -> Option<&'static str> {
    if !avocet_hir::has_primitive_equality(ty) {
        return None;
    }
    Some(match ty {
        Ty::Bool | Ty::I8 | Ty::U8 => "i8",
        Ty::I16 | Ty::U16 => "i16",
        Ty::I32 | Ty::U32 => "i32",
        Ty::F32 => "f32",
        Ty::F64 => "f64",
        Ty::Str => "str",
        Ty::Unit => "unit",
        Ty::Named { name, .. } if name == "std.arena.Id" => "id",
        ty if is_two_word_id_optional(ty) => "id",
        _ => "i64",
    })
}

/// Whether an `Optional` is the two-word `Id<T>?`, whose `none` is the zero handle.
fn is_two_word_id_optional(ty: &Ty) -> bool {
    matches!(ty, Ty::Optional(inner)
        if matches!(inner.as_ref(), Ty::Named { name, .. } if name == "std.arena.Id"))
}
