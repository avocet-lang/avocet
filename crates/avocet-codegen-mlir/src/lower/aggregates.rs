//! Aggregate value construction lowering (records, tuples, lists, maps, string interpolation)
//! for MIR → `avocet` MLIR lowering.

use avocet_hir::Ty;
use avocet_mir::MirOperand;

use super::descriptors::{map_descriptor_attrs, map_key_kind};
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

    pub(super) fn lower_list_init(
        &mut self,
        elems: &[MirOperand],
        expected_ty: Option<&MlirType>,
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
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

    pub(super) fn lower_stack_list_init(
        &mut self,
        elems: &[MirOperand],
        expected_ty: Option<&MlirType>,
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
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

    pub(super) fn lower_tuple_init(
        &mut self,
        elems: &[MirOperand],
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        // The literal `()` has the type `()`, not that of a tuple: it is a word, no record.
        if expected_avo_ty == Some(&Ty::Unit) {
            return self.lower_operand(&MirOperand::ConstUnit, ops);
        }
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

    pub(super) fn lower_map_init(
        &mut self,
        entries: &[(MirOperand, MirOperand)],
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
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

    pub(super) fn lower_string_interp(
        &mut self,
        parts: &[MirOperand],
        has_format_spec: bool,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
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
        if has_format_spec {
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
}
