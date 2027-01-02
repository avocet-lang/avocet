use std::collections::HashMap;

use avocet_diag::{ByteSpan, ErrorCode};
use avocet_parser as ast;

use super::std_sys::runtime_call;
use super::{BodyChecker, Lowerer};
use crate::hir::{HirExpr, HirExprKind};
use crate::ty::{TENSOR, Ty};

fn element_kind(ty: &Ty) -> Option<i64> {
    Some(match ty {
        Ty::F32 => 0,
        Ty::F64 => 1,
        Ty::I32 => 2,
        Ty::I64 => 3,
        _ => return None,
    })
}

fn tensor(elem: Ty) -> Ty {
    Ty::Named {
        name: TENSOR.into(),
        args: vec![elem],
    }
}

fn error(span: ByteSpan) -> HirExpr {
    HirExpr {
        kind: HirExprKind::Error,
        ty: Ty::Error,
        span,
    }
}

impl Lowerer<'_> {
    pub(super) fn resolve_tensor_type(&mut self, args: Vec<Ty>, span: ByteSpan) -> Ty {
        if let [elem] = args.as_slice()
            && element_kind(elem).is_some()
        {
            return tensor(elem.clone());
        }
        self.emit_error(
            ErrorCode::E4003,
            "Tensor<T> needs one supported numeric element type.",
            span,
            "choose f32, f64, i32, or i64",
        );
        Ty::Error
    }
}

impl BodyChecker<'_, '_> {
    pub(super) fn check_tensor_constructor(
        &mut self,
        name: &ast::Ident,
        type_args: &[Ty],
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> HirExpr {
        let function = crate::stdlib::function("std.tensor", &name.name)
            .expect("the caller looked the function up");
        let [elem] = type_args else {
            self.lowerer.emit_error(
                ErrorCode::E4003,
                "Tensor constructors need one element type.",
                name.span,
                "write an explicit element type, e.g. from_list<f32>",
            );
            return error(span);
        };
        let Some(kind) = element_kind(elem) else {
            self.lowerer.emit_error(
                ErrorCode::E4001,
                format!("Unsupported tensor element type '{elem}'."),
                name.span,
                "choose f32, f64, i32, or i64",
            );
            return error(span);
        };
        let subst = HashMap::from([(function.generic_params[0].clone(), elem.clone())]);
        let params: Vec<Ty> = function
            .params
            .iter()
            .map(|p| p.ty.substitute(&subst))
            .collect();
        let mut lowered = self.check_args(name, args, &params);
        // `HiddenArgument::TensorElement`.
        lowered.push(HirExpr {
            kind: HirExprKind::IntLit(kind.to_string()),
            ty: Ty::I64,
            span: name.span,
        });
        let ret = function.ret.substitute(&subst);
        runtime_call(&function.qualified_name(), lowered, ret, span)
    }
}
