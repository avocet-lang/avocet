//! MLIR value type coercions for MIR → `avocet` MLIR lowering.

use avocet_hir::Ty;

use super::{FnLowerer, ty_to_mlir};
use crate::dialect::{MlirAttr, MlirOp, MlirType, MlirValue};

impl FnLowerer<'_> {
    pub(super) fn coerce_type(
        &mut self,
        val: MlirValue,
        from: &MlirType,
        to: &MlirType,
        ops: &mut Vec<MlirOp>,
    ) -> MlirValue {
        if from == to {
            return val;
        }
        let res = self.fresh_val();
        // The only object value an `Id<T>?` slot or field takes is `none`, its zero handle
        // (Week 97): a pointer-wide `none` would leave the high word unset.
        if (self.native_release || self.wasm)
            && *to == MlirType::I128
            && *from == MlirType::AvocetObj
        {
            ops.push(MlirOp::ConstInt {
                result: res.clone(),
                value: 0,
                ty: MlirType::I128,
            });
            return res;
        }
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.cast".to_string(),
            result: Some((res.clone(), to.clone())),
            operands: vec![(val, from.clone())],
            attrs: Vec::new(),
        });
        res
    }

    /// `value` stored where a `target` goes: a literal `none`, which lowers to a null object,
    /// becomes the two-word zero handle of an `Id<T>?` in native Release and WASM.
    pub(super) fn coerce_none(
        &mut self,
        target: &MlirType,
        value: MlirValue,
        ty: MlirType,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        if (self.native_release || self.wasm)
            && *target == MlirType::I128
            && ty == MlirType::AvocetObj
        {
            let value = self.coerce_type(value, &ty, target, ops);
            return (value, MlirType::I128);
        }
        (value, ty)
    }

    /// A native Release field value converted to the scalar type of field `name` of
    /// `record_ty`, which LLVM stores at its own width: an `i64` or `f64` constant for an
    /// `i32` or `f32` field would overwrite the next field (Week 96).
    pub(super) fn coerce_to_field(
        &mut self,
        record_ty: &Ty,
        name: &str,
        value: MlirValue,
        ty: MlirType,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let field = match record_ty {
            Ty::Named { name: record, .. } => self
                .struct_fields
                .get(record)
                .and_then(|fields| fields.iter().find(|(n, _)| n == name))
                .map(|(_, t)| ty_to_mlir(t)),
            Ty::Tuple(elems) => name
                .parse::<usize>()
                .ok()
                .and_then(|idx| elems.get(idx))
                .map(ty_to_mlir),
            _ => None,
        };
        match field {
            Some(
                to @ (MlirType::I1
                | MlirType::I8
                | MlirType::I16
                | MlirType::I32
                | MlirType::I64
                | MlirType::F32
                | MlirType::F64),
            ) if self.native_release
                && to != ty
                && matches!(
                    ty,
                    MlirType::I1
                        | MlirType::I8
                        | MlirType::I16
                        | MlirType::I32
                        | MlirType::I64
                        | MlirType::F32
                        | MlirType::F64
                ) =>
            {
                let v = self.coerce_type(value, &ty, &to, ops);
                (v, to)
            }
            // `none` for an `Id<T>?` field (Week 97).
            Some(MlirType::I128)
                if (self.native_release || self.wasm) && ty == MlirType::AvocetObj =>
            {
                let v = self.coerce_type(value, &ty, &MlirType::I128, ops);
                (v, MlirType::I128)
            }
            _ => (value, ty),
        }
    }

    /// [`Self::coerce_type`] for an integer whose signedness may be known: the cast records it
    /// as `signed`, which a widening cast needs.
    pub(super) fn coerce_int(
        &mut self,
        val: MlirValue,
        from: &MlirType,
        to: &MlirType,
        signed: Option<bool>,
        ops: &mut Vec<MlirOp>,
    ) -> MlirValue {
        if from == to {
            return val;
        }
        let res = self.coerce_type(val, from, to, ops);
        if let (Some(signed), Some(MlirOp::AvocetGeneric { op_name, attrs, .. })) =
            (signed, ops.last_mut())
            && op_name == "avocet.cast"
        {
            attrs.push(("signed".to_string(), MlirAttr::Bool(signed)));
        }
        res
    }

    // Memory loads are unsigned byte/halfword loads in the WASM encoder. Recover the
    // signed language value without changing the slot type or function ABI.
    pub(super) fn normalize_wasm_signed_load(
        &mut self,
        value: MlirValue,
        ty: &MlirType,
        ops: &mut Vec<MlirOp>,
    ) -> MlirValue {
        let wide = self.coerce_int(value, ty, &MlirType::I64, Some(true), ops);
        self.coerce_type(wide, &MlirType::I64, ty, ops)
    }
}
