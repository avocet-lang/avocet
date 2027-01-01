//! Type checking and structural trait bounds for `std.json`.

use super::*;

const SERIALIZE: &str = "std.json.Serialize";
const DESERIALIZE: &str = "std.json.Deserialize";

pub(super) fn is_trait(name: &str) -> bool {
    matches!(name, SERIALIZE | DESERIALIZE)
}

fn scalar(ty: &Ty) -> bool {
    ty.is_numeric() && *ty != Ty::U64 || matches!(ty, Ty::Bool | Ty::Str)
}

fn native_map_value(ty: &Ty) -> bool {
    match ty {
        Ty::Str | Ty::Bool | Ty::I64 | Ty::F32 | Ty::F64 | Ty::Unit => true,
        Ty::List(elem) => matches!(**elem, Ty::Str | Ty::Bool | Ty::I64 | Ty::F32 | Ty::F64),
        Ty::Map { key, value } => **key == Ty::Str && native_map_value(value),
        _ => false,
    }
}

impl BodyChecker<'_, '_> {
    pub(super) fn supports_json(&self, ty: &Ty, bound: &str, active: &mut Vec<String>) -> bool {
        match ty {
            Ty::Bool | Ty::Str | Ty::Unit | Ty::Error => true,
            Ty::List(elem) if active.is_empty() => scalar(elem),
            Ty::List(elem) => matches!(**elem, Ty::I64 | Ty::F32 | Ty::F64 | Ty::Bool | Ty::Str),
            Ty::Optional(elem) if bound == SERIALIZE && active.is_empty() => {
                scalar(elem) || matches!(elem.as_ref(), Ty::List(item) if scalar(item))
            }
            Ty::Tuple(elems) if active.is_empty() => elems
                .iter()
                .all(|elem| scalar(elem) || matches!(elem, Ty::List(item) if scalar(item))),
            Ty::Map { key, value } if active.is_empty() => {
                **key == Ty::Str && native_map_value(value)
            }
            Ty::Named { name, args } if args.is_empty() => {
                if self
                    .active_generic_bounds
                    .iter()
                    .any(|(param, tr)| param == name && tr == bound)
                {
                    return true;
                }
                if active.len() == 8 || active.contains(name) {
                    return false;
                }
                let Some((params, fields)) = self.lowerer.lookup_struct_info(name) else {
                    return false;
                };
                active.push(name.clone());
                let supported = params.is_empty()
                    && fields
                        .iter()
                        .all(|field| self.supports_json(&field.ty, bound, active));
                active.pop();
                supported
            }
            _ if active.is_empty() => scalar(ty),
            _ => matches!(ty, Ty::I64 | Ty::F32 | Ty::F64),
        }
    }

    /// The path of the first field that a conversion of `ty` reads or writes and this module
    /// cannot access (`inner.count`). `ty` is a type that [`Self::supports_json`] accepts.
    pub(super) fn private_json_field(&self, ty: &Ty, active: &mut Vec<String>) -> Option<String> {
        match ty {
            Ty::List(elem) | Ty::Optional(elem) => self.private_json_field(elem, active),
            Ty::Map { value, .. } => self.private_json_field(value, active),
            Ty::Tuple(elems) => elems
                .iter()
                .find_map(|elem| self.private_json_field(elem, active)),
            Ty::Named { name, .. } if !active.contains(name) => {
                let (_, fields) = self.lowerer.lookup_struct_info(name)?;
                active.push(name.clone());
                let found = fields.iter().find_map(|field| {
                    if !field.is_accessible(name) {
                        return Some(field.name.clone());
                    }
                    let inner = self.private_json_field(&field.ty, active)?;
                    Some(format!("{}.{inner}", field.name))
                });
                active.pop();
                found
            }
            _ => None,
        }
    }

    pub(super) fn report_private_json_field(&mut self, ty: &Ty, path: &str, span: ByteSpan) {
        self.lowerer.emit_error(
            ErrorCode::E4011,
            format!(
                "Type '{ty}' cannot be converted to or from JSON here because its field '{path}' is private; convert it in the module that defines the field."
            ),
            span,
            format!("the conversion would access private field '{path}'"),
        );
    }

    pub(super) fn check_json_call(
        &mut self,
        function: &'static crate::stdlib::Function,
        type_args: &[Ty],
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> HirExpr {
        // `decode<T>` and `get_json<T>` return the type parameter; `encode` takes it.
        let decode = matches!(function.ret, Ty::Result { .. });
        if args.len() != 1 || (decode && type_args.len() != 1) || type_args.len() > 1 {
            self.lowerer.emit_error(
                ErrorCode::E4003,
                if decode {
                    "JSON decoding expects one type and one string argument"
                } else {
                    "'std.json.encode' expects one value and at most one type argument"
                },
                span,
                "invalid JSON call arguments",
            );
            return HirExpr {
                kind: HirExprKind::Error,
                ty: Ty::Error,
                span,
            };
        }
        let expected = if decode {
            Some(&Ty::Str)
        } else {
            type_args.first()
        };
        let arg = self.check_expr(&args[0], expected);
        if let Some(expected) = expected {
            self.expect_assignable(expected, &arg.ty, arg.span, "JSON argument");
        }
        let value_ty = if decode { &type_args[0] } else { &arg.ty };
        let bound = if decode { DESERIALIZE } else { SERIALIZE };
        if !self.supports_json(value_ty, bound, &mut Vec::new()) {
            self.lowerer.emit_error(
                ErrorCode::E4014,
                format!("Type '{value_ty}' does not implement '{bound}'."),
                span,
                "expected a type supported by std.json",
            );
            return HirExpr {
                kind: HirExprKind::Error,
                ty: Ty::Error,
                span,
            };
        }
        if let Some(path) = self.private_json_field(value_ty, &mut Vec::new()) {
            self.report_private_json_field(value_ty, &path, span);
        }
        let subst = HashMap::from([(function.generic_params[0].clone(), value_ty.clone())]);
        let ty = function.ret.substitute(&subst);
        std_sys::runtime_call(&function.qualified_name(), vec![arg], ty, span)
    }
}
