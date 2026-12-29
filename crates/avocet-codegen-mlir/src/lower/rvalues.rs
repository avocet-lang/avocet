//! MIR rvalue lowering for MIR → `avocet` MLIR lowering.

use avocet_diag::ByteSpan;
use avocet_hir::Ty;
use avocet_mir::{MirOperand, MirRvalue};
use avocet_parser::{BinaryOp, UnaryOp};

use super::descriptors::release_layout;
use super::layout::{ensure_int_ty, int_width};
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
                self.lower_convert(target, operand, ops)
            }
            MirRvalue::Unary { op, operand } => {
                self.lower_unary(*op, operand, expected_ty, expected_avo_ty, ops)
            }
            MirRvalue::Binary { op, left, right } => {
                self.lower_binary(*op, left, right, None, expected_ty, expected_avo_ty, ops)
            }
            MirRvalue::Shift {
                op,
                left,
                right,
                left_ty,
                right_ty,
            } => self.lower_binary(
                *op,
                left,
                right,
                Some((left_ty, right_ty)),
                expected_ty,
                expected_avo_ty,
                ops,
            ),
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
            } => self.lower_alloc_at(
                token.as_ref(),
                type_name,
                fields,
                preserved_fields,
                expected_avo_ty,
                ops,
            ),
            MirRvalue::StructInit {
                type_name, fields, ..
            } => self.lower_struct_init(type_name, fields, expected_avo_ty, ops),
            MirRvalue::StackStructInit {
                type_name, fields, ..
            } => self.lower_stack_struct_init(type_name, fields, expected_avo_ty, ops),
            MirRvalue::ListInit(elems) => {
                self.lower_list_init(elems, expected_ty, expected_avo_ty, ops)
            }
            MirRvalue::StackListInit(elems) => {
                self.lower_stack_list_init(elems, expected_ty, expected_avo_ty, ops)
            }
            MirRvalue::TupleInit(elems) => self.lower_tuple_init(elems, expected_avo_ty, ops),
            MirRvalue::MapInit(entries) => self.lower_map_init(entries, expected_avo_ty, ops),
            MirRvalue::StringInterp {
                parts,
                has_format_spec,
            } => self.lower_string_interp(parts, *has_format_spec, ops),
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
            } => self.lower_variant_field(operand, *variant, *index, expected_ty, ops),
            MirRvalue::UnwrapTry(op) => self.lower_unwrap_try(op, expected_ty, ops),
            MirRvalue::PropagateTry(op) => self.lower_propagate_try(op, ops),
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
                self.lower_call(callee, args, expected_ty, expected_avo_ty, span, ops)
            }
        }
    }

    fn lower_convert(
        &mut self,
        target: &Ty,
        operand: &MirOperand,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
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
            let from_u64 = ty == MlirType::I64 && self.operand_signed(operand) == Some(false);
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

    fn lower_unary(
        &mut self,
        op: UnaryOp,
        operand: &MirOperand,
        expected_ty: Option<&MlirType>,
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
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

    #[allow(clippy::too_many_arguments)]
    fn lower_binary(
        &mut self,
        op: BinaryOp,
        left: &MirOperand,
        right: &MirOperand,
        shift_tys: Option<(&Ty, &Ty)>,
        expected_ty: Option<&MlirType>,
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        if shift_tys.is_none()
            && matches!(op, BinaryOp::Eq | BinaryOp::Ne)
            && matches!(
                (left, right),
                (MirOperand::ConstNone, MirOperand::ConstNone)
            )
        {
            let res = self.fresh_val();
            ops.push(MlirOp::ConstInt {
                result: res.clone(),
                value: i64::from(op == BinaryOp::Eq),
                ty: MlirType::I1,
            });
            return (res, MlirType::I1);
        }
        if shift_tys.is_none()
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
            let negate = ("negate".to_string(), MlirAttr::Bool(op == BinaryOp::Ne));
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
        if let Some((left_ty, right_ty)) = shift_tys {
            let result_ty = expected_ty.cloned().unwrap_or(MlirType::I64);
            return self.lower_checked_shift(
                op == BinaryOp::Shl,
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
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
            )
            && let Some(target) = expected_avo_ty.filter(|ty| ty.narrow_int_range().is_some())
        {
            return self.lower_wasm_narrow_binop(op, (lv, lty), (rv, rty), target, ops);
        }
        let negate = ("negate".to_string(), MlirAttr::Bool(op == BinaryOp::Ne));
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
        self.lower_binop(op, (lv, lty), (rv, rty), signs, ops)
    }

    fn lower_variant_field(
        &mut self,
        operand: &MirOperand,
        variant: usize,
        index: usize,
        expected_ty: Option<&MlirType>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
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
        let mut attrs = vec![("index".to_string(), MlirAttr::Int(index as i64))];
        if let Some(offset) = self.payload_offset(operand, variant, index) {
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

    fn lower_unwrap_try(
        &mut self,
        op: &MirOperand,
        expected_ty: Option<&MlirType>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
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
            && let Some(layout) = release_layout(self.value_layouts, self.enum_defs, &box_ty)
            && matches!(layout.chars().next(), Some('O' | 'X'))
        {
            let payload_rc = match &box_ty {
                Ty::Optional(inner) | Ty::Result { ok: inner, .. } => avocet_mir::needs_rc(inner),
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

    fn lower_propagate_try(
        &mut self,
        op: &MirOperand,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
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
