//! Atomic heap promotion helper lowering for MIR → `avocet` MLIR lowering.

use avocet_hir::ValueLayouts;
use avocet_mir::{PromoteFnSpec, PromoteTypeKind};

use super::ty_to_mlir;
use crate::dialect::{
    MlirAttr, MlirBlock, MlirFunc, MlirOp, MlirParam, MlirTerminator, MlirType, MlirValue,
};

/// Lowers a Week 26 [`PromoteFnSpec`] into a private MLIR helper function in the `avocet` dialect.
pub(super) fn lower_promote_fn_spec(layouts: &ValueLayouts<'_>, spec: &PromoteFnSpec) -> MlirFunc {
    let arg_ty = ty_to_mlir(&spec.target_ty);
    let obj = MlirValue("arg0".to_string());
    let mut ops = Vec::new();

    // Check `kind == 00` and transition `00 -> 01` atomically.
    let did_promote = MlirValue("0".to_string());
    ops.push(MlirOp::AvocetGeneric {
        op_name: "avocet.header_promote_00_to_01".to_string(),
        result: Some((did_promote.clone(), MlirType::I1)),
        operands: vec![(obj.clone(), arg_ty.clone())],
        attrs: vec![("ty".to_string(), MlirAttr::Str(spec.target_ty.to_string()))],
    });

    let mut child_ops = Vec::new();
    let mut next_id = 1usize;
    match &spec.kind {
        PromoteTypeKind::Struct { rc_fields, .. } => {
            for f in rc_fields {
                let child_val = MlirValue(format!("{next_id}"));
                next_id += 1;
                let child_ty = ty_to_mlir(&f.field_ty);
                let mut attrs = vec![("field".to_string(), MlirAttr::Str(f.field_name.clone()))];
                if let Ok(offset) = layouts.field_offset(&spec.target_ty, f.field_index) {
                    attrs.push(("offset".to_string(), MlirAttr::Int(offset as i64)));
                }
                child_ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.field_get".to_string(),
                    result: Some((child_val.clone(), child_ty.clone())),
                    operands: vec![(obj.clone(), arg_ty.clone())],
                    attrs,
                });
                child_ops.push(MlirOp::AvocetPromoteAtomic {
                    value: child_val,
                    ty: child_ty,
                    promote_fn: f.child_promote_fn.clone(),
                    table: Vec::new(),
                });
            }
        }
        PromoteTypeKind::List {
            elem_promote_fn: Some(elem_fn),
            ..
        } => {
            child_ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.promote_list_elems".to_string(),
                result: None,
                operands: vec![(obj.clone(), arg_ty.clone())],
                attrs: vec![(
                    "elem_promote_fn".to_string(),
                    MlirAttr::Str(elem_fn.clone()),
                )],
            });
        }
        PromoteTypeKind::Optional {
            inner_promote_fn, ..
        } => {
            child_ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.promote_optional_payload".to_string(),
                result: None,
                operands: vec![(obj.clone(), arg_ty.clone())],
                attrs: vec![(
                    "inner_promote_fn".to_string(),
                    MlirAttr::Str(inner_promote_fn.clone()),
                )],
            });
        }
        _ => {}
    }

    let blocks = if child_ops.is_empty() {
        vec![MlirBlock {
            label: "bb0".to_string(),
            ops,
            terminator: MlirTerminator::Return { value: None },
        }]
    } else {
        vec![
            MlirBlock {
                label: "bb0".to_string(),
                ops,
                terminator: MlirTerminator::CondBr {
                    cond: did_promote,
                    then_target: "promote_children".to_string(),
                    else_target: "done".to_string(),
                },
            },
            MlirBlock {
                label: "promote_children".to_string(),
                ops: child_ops,
                terminator: MlirTerminator::Br {
                    target: "done".to_string(),
                },
            },
            MlirBlock {
                label: "done".to_string(),
                ops: Vec::new(),
                terminator: MlirTerminator::Return { value: None },
            },
        ]
    };

    MlirFunc {
        name: spec.fn_name.clone(),
        is_private: true,
        params: vec![MlirParam {
            value: obj,
            ty: arg_ty,
            attrs: vec![(
                "avocet.ownership".to_string(),
                MlirAttr::Str("borrowed".to_string()),
            )],
        }],
        return_ty: None,
        attrs: vec![("avocet.promote_helper".to_string(), MlirAttr::Bool(true))],
        blocks,
    }
}
