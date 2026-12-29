//! Aggregate value construction lowering (records, tuples, lists, maps, string interpolation)
//! for MIR → `avocet` MLIR lowering.

use avocet_hir::Ty;
use avocet_mir::MirOperand;

use super::layout::layout_attrs;
use super::{FnLowerer, ty_to_mlir};
use crate::dialect::{MlirAttr, MlirOp, MlirType, MlirValue};

impl FnLowerer<'_> {
    pub(super) fn lower_alloc_at(
        &mut self,
        token: Option<&MirOperand>,
        type_name: &str,
        fields: &[(String, MirOperand)],
        preserved_fields: &[String],
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let tok_val = token.map(|t| {
            let (tv, tty) = self.lower_operand(t, ops);
            self.coerce_type(tv, &tty, &MlirType::AvocetReuseToken, ops)
        });
        let record_ty = expected_avo_ty.cloned().unwrap_or_else(|| Ty::Named {
            name: type_name.to_string(),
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
            type_name: type_name.to_string(),
            fields: lowered_fields,
            preserved_fields: preserved_fields.to_vec(),
            layout_attrs,
            result_ty: res_ty.clone(),
        });
        (res, res_ty)
    }

    pub(super) fn lower_struct_init(
        &mut self,
        type_name: &str,
        fields: &[(String, MirOperand)],
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        // A struct variant owns its field values, stored after the tag in declaration order
        // like a tuple variant's payload, as Cranelift's native path builds it (Week 97).
        if self.native_release
            && let Some((tag, payload_tys)) =
                self.native_enum_variant(type_name, fields.len(), expected_avo_ty)
            && let Some(order) = self.struct_variant_fields(type_name)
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
            return (res, MlirType::AvocetObj);
        }
        let record_ty = expected_avo_ty.cloned().unwrap_or_else(|| Ty::Named {
            name: type_name.to_string(),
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
            ("ty".to_string(), MlirAttr::Str(type_name.to_string())),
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

    pub(super) fn lower_stack_struct_init(
        &mut self,
        type_name: &str,
        fields: &[(String, MirOperand)],
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let record_ty = expected_avo_ty.cloned().unwrap_or_else(|| Ty::Named {
            name: type_name.to_string(),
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
            ("ty".to_string(), MlirAttr::Str(type_name.to_string())),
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
}
