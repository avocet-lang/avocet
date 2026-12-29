//! Collection, string, and Pool method call lowering for MIR → `avocet` MLIR lowering.

use avocet_hir::Ty;
use avocet_mir::{MirCfgArg, MirOperand};

use super::descriptors::map_descriptor_attrs;
use super::{FnLowerer, ty_to_mlir};
use crate::dialect::{ArithIntBinOp, CmpIPred, MlirAttr, MlirOp, MlirType, MlirValue};

impl FnLowerer<'_> {
    /// Dispatch step 1: `$map_for_next`, `$map_for_advance`, `$map_for_end`.
    ///
    /// Returns `Some(value)` if handled, or `None` if this branch did not handle the call.
    /// `None` does not guarantee that `ops` or `next_ssa` are unchanged; callers must not
    /// roll them back.
    pub(super) fn try_lower_map_for_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        match (callee, args) {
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
                Some((result, MlirType::I1))
            }
            ("$map_for_advance", [keys, index]) => {
                if self.map_cursor_arg(keys).is_some() {
                    return Some(self.lower_operand(&MirOperand::ConstInt("0".into()), ops));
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
                Some((result, ty))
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
                Some(self.lower_operand(&MirOperand::ConstUnit, ops))
            }
            _ => None,
        }
    }

    /// Dispatch step 6: Map `.get`, `value.__map_get`, `.remove`, `.contains`, `.keys`/`.__map_for_keys`.
    ///
    /// Returns `Some(value)` if handled, or `None` if this branch did not handle the call.
    /// `None` does not guarantee that `ops` or `next_ssa` are unchanged; callers must not
    /// roll them back.
    pub(super) fn try_lower_map_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        expected_ty: Option<&MlirType>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        if (self.native_release || self.wasm)
            && callee == ".get"
            && let [map, key] = args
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
            return Some((result, result_mlir_ty));
        }
        if (self.native_release || self.wasm)
            && callee == "value.__map_get"
            && let [map, key] = args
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
                return Some(self.read_map_value(result, ty, value, ops));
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
            return Some(self.read_map_value(result, ty, value, ops));
        }
        if (self.native_release || self.wasm)
            && callee == ".remove"
            && let [map, key] = args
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
            return Some((result, result_ty));
        }
        if (self.native_release || self.wasm)
            && callee == ".contains"
            && let [map, key] = args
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
            return Some((result, result_ty));
        }
        // `map.keys()`: the runtime copies the keys into a new list at the stride
        // Cranelift uses (one byte for `bool`, a word otherwise).
        if (self.native_release || self.wasm || callee == ".__map_for_keys")
            && matches!(callee, ".keys" | ".__map_for_keys")
            && let [map] = args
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
            return Some((result, list_ty));
        }
        None
    }
}
