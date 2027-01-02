//! Calls of the functions and methods that [`crate::stdlib`] declares.
//!
//! A function is called as `std.fs.read_text(p)` or through a `use std.fs` alias
//! (`fs.read_text(p)`) and lowers to `HirCallee::ImportedFunction { module: "std.fs", .. }`,
//! which [`crate::stdlib::bindings`] maps to its implementation. The signature always comes from
//! the declaration. Functions with type parameters have their own inference in this module, in
//! `std_json` and in `std_tensor`.

use std::collections::HashMap;

use avocet_diag::{ByteSpan, ErrorCode};
use avocet_parser as ast;

use super::core_methods::{B, edit_distance};
use super::{BodyChecker, Lowerer};
use crate::hir::{FloatUnaryOp, HirCallee, HirExpr, HirExprKind};
use crate::stdlib::{self, Function, bindings};
use crate::ty::Ty;

pub(crate) const DURATION: &str = "std.time.Duration";
pub(crate) const INSTANT: &str = "std.time.Instant";
pub(crate) const ARENA_ID: &str = "std.arena.Id";
pub(crate) const ARENA_POOL: &str = "std.arena.Pool";

/// Types that a program can name without an import, unless it declares a type of that name.
const SHORT_NAMES: &[(&str, &str)] = &[
    ("Duration", DURATION),
    ("Id", ARENA_ID),
    ("Instant", INSTANT),
    ("Pool", ARENA_POOL),
];

/// The qualified name of a type that `name` names in `SHORT_NAMES`, or `name`.
pub(super) fn long_name(name: &str) -> &str {
    let found = SHORT_NAMES.iter().find(|(short, _)| *short == name);
    found.map_or(name, |(_, long)| long)
}

pub(crate) fn duration_ty() -> Ty {
    Ty::Named {
        name: DURATION.into(),
        args: Vec::new(),
    }
}

/// `std.time.Duration` or `std.time.Instant`.
pub(crate) fn is_time_scalar(ty: &Ty) -> bool {
    matches!(ty, Ty::Named { name, .. } if name == DURATION || name == INSTANT)
}

fn opt(t: Ty) -> Ty {
    Ty::Optional(Box::new(t))
}

/// The public functions of `module`, in declaration order.
fn functions(module: &str) -> Vec<&'static str> {
    stdlib::catalog()
        .modules()
        .iter()
        .filter(|m| m.name == module)
        .flat_map(|m| &m.functions)
        .filter(|f| f.is_pub)
        .map(|f| f.name.as_str())
        .collect()
}

/// The public function `module.name`.
fn public_function(module: &str, name: &str) -> Option<&'static Function> {
    stdlib::function(module, name).filter(|f| f.is_pub)
}

/// A label that helps with an unknown name: the closest of `available`, or all of them.
fn name_hint(name: &str, kind: &str, available: &[&str], prefix: &str) -> String {
    let nearest = available
        .iter()
        .map(|m| (edit_distance(name, m), *m))
        .filter(|(d, m)| *d <= 2 && *d < m.len())
        .min_by_key(|(d, _)| *d);
    match nearest {
        Some((_, n)) => format!("did you mean '{prefix}{n}'?"),
        None => format!("available{kind}: {}", available.join(", ")),
    }
}

impl Lowerer<'_> {
    /// Records the structs of the standard library that `ty` holds. The program gets their
    /// definitions.
    pub(super) fn note_std_records(&mut self, ty: &Ty) {
        match ty {
            Ty::Named { name, args } => {
                if let Some(record) = stdlib::data_struct(name)
                    && self.std_records.insert(&record.name)
                {
                    for field in &record.fields {
                        self.note_std_records(&field.ty);
                    }
                }
                args.iter().for_each(|arg| self.note_std_records(arg));
            }
            Ty::List(item) | Ty::Optional(item) | Ty::Mut(item) => self.note_std_records(item),
            Ty::Map { key, value } => {
                self.note_std_records(key);
                self.note_std_records(value);
            }
            Ty::Result { ok, err } => {
                self.note_std_records(ok);
                self.note_std_records(err);
            }
            Ty::Tuple(items) => items.iter().for_each(|item| self.note_std_records(item)),
            Ty::Fn { params, ret } => {
                params.iter().for_each(|param| self.note_std_records(param));
                self.note_std_records(ret);
            }
            _ => {}
        }
    }

    /// The type `name` of a standard library module, or a report that it has none.
    pub(super) fn resolve_std_type(
        &mut self,
        name: &str,
        args: Vec<Ty>,
        span: ByteSpan,
    ) -> Option<Ty> {
        let (module, local) = name.rsplit_once('.')?;
        if !stdlib::is_module(module) {
            return None;
        }
        if name == crate::ty::TENSOR {
            return Some(self.resolve_tensor_type(args, span));
        }
        if stdlib::std_type(name).is_none_or(|ty| !ty.def.is_pub) {
            self.emit_error(
                ErrorCode::E4002,
                format!("Undefined type '{local}' in module '{module}'."),
                span,
                format!("module '{module}' has no type '{local}'"),
            );
            return Some(Ty::Error);
        }
        let ty = Ty::Named {
            name: name.to_string(),
            args,
        };
        self.note_std_records(&ty);
        Some(ty)
    }

    /// `E4037` for a program that builds, changes or takes apart a value that only the runtime
    /// can make.
    pub(super) fn report_opaque(&mut self, ty: &str, action: &str, span: ByteSpan) {
        let makers = stdlib::makers(ty);
        let hint = if makers.is_empty() {
            "the standard library makes the values of this type".to_string()
        } else {
            format!("use {}", makers.join(", "))
        };
        self.emit_error(
            ErrorCode::E4037,
            format!("Cannot {action} built-in type '{ty}'."),
            span,
            hint,
        );
    }
}

impl BodyChecker<'_, '_> {
    /// A method of a built-in type that the catalog declares. The receiver comes back when a trait
    /// that it implements declares the method.
    #[allow(clippy::result_large_err)]
    pub(super) fn check_catalog_method(
        &mut self,
        recv: HirExpr,
        method: &ast::Ident,
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> Result<HirExpr, HirExpr> {
        let Ty::Named {
            name: owner,
            args: types,
        } = &recv.ty
        else {
            unreachable!("the caller checks for a built-in type");
        };
        let owner = owner.clone();
        let b = B { span };
        let Some((declared, params, ret)) = stdlib::method_signature(&owner, &method.name, types)
        else {
            if !self.declared_methods(&recv.ty, &method.name).is_empty() {
                return Err(recv);
            }
            self.lowerer.emit_error(
                ErrorCode::E4008,
                format!("Unknown method '{}' on '{}'.", method.name, recv.ty),
                method.span,
                name_hint(&method.name, " methods", &stdlib::method_names(&owner), ""),
            );
            let lowered = args.iter().map(|a| self.check_expr(a, None)).collect();
            return Ok(b.method(recv, &method.name, lowered, Ty::Error));
        };
        if owner == "std.db.Transaction" && method.name == "insert" {
            return Ok(self.check_db_insert(recv, method, args, span));
        }
        let lowered = self.check_args(method, args, &params);
        let Some(binding) = bindings::method_binding(&owner, &method.name) else {
            let mut call = b.method(recv, &method.name, lowered, ret);
            if let HirExprKind::Call {
                callee: HirCallee::Method { is_mut_self, .. },
                ..
            } = &mut call.kind
            {
                *is_mut_self = declared.is_mut_self;
            }
            return Ok(call);
        };
        let args = std::iter::once(recv).chain(lowered).collect();
        Ok(runtime_call(binding.name, args, ret, span))
    }

    fn check_db_insert(
        &mut self,
        recv: HirExpr,
        method: &ast::Ident,
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> HirExpr {
        let [table, row] = args else {
            self.check_args(method, args, &[Ty::Str, Ty::Error]);
            return HirExpr {
                kind: HirExprKind::Error,
                ty: Ty::Error,
                span,
            };
        };
        let table = self.check_expr(table, Some(&Ty::Str));
        self.expect_assignable(&Ty::Str, &table.ty, table.span, "table name");
        let ast::ExprKind::MapLit(entries) = &row.kind else {
            self.lowerer.emit_error(
                ErrorCode::E4003,
                "Database insert expects a row literal with string column names.",
                row.span,
                "write a row like {\"email\": email, \"age\": age}",
            );
            return HirExpr {
                kind: HirExprKind::Error,
                ty: Ty::Error,
                span,
            };
        };
        let nullable = opt(Ty::Str);
        let mut columns = Vec::with_capacity(entries.len());
        let mut values = Vec::with_capacity(entries.len());
        for entry in entries {
            if !matches!(entry.key.kind, ast::ExprKind::StringLit(_)) {
                self.lowerer.emit_error(
                    ErrorCode::E4003,
                    "Database insert column names must be string literals.",
                    entry.key.span,
                    "write a quoted column name",
                );
            }
            columns.push(self.check_expr(&entry.key, Some(&Ty::Str)));
            let mut value = self.check_expr(&entry.value, Some(&nullable));
            let value_span = value.span;
            if value.ty.is_numeric() || value.ty == Ty::Bool {
                value = HirExpr {
                    kind: HirExprKind::StringInterp(vec![crate::hir::HirStringPart::Expr {
                        expr: Box::new(value),
                        format_spec: None,
                        span: value_span,
                    }]),
                    ty: Ty::Str,
                    span: value_span,
                };
            }
            self.expect_assignable(&nullable, &value.ty, value_span, "database column value");
            if value.ty == Ty::Str {
                value = HirExpr {
                    kind: HirExprKind::Call {
                        callee: HirCallee::BuiltinSome,
                        args: vec![value],
                    },
                    ty: nullable.clone(),
                    span: value_span,
                };
            }
            values.push(value);
        }
        let list = |items, element| HirExpr {
            kind: HirExprKind::ListLit(items),
            ty: Ty::List(Box::new(element)),
            span: row.span,
        };
        let (_, _, ret) = stdlib::method_signature("std.db.Transaction", "insert", &[])
            .expect("the catalog declares the method");
        runtime_call(
            "std.db.insert",
            vec![recv, table, list(columns, Ty::Str), list(values, nullable)],
            ret,
            span,
        )
    }

    /// A field of the built-in type `ty`: a property that its implementation reads.
    pub(super) fn builtin_property(
        &mut self,
        recv: HirExpr,
        ty: &'static stdlib::Type,
        field: &ast::Ident,
        span: ByteSpan,
    ) -> HirExpr {
        let error = HirExpr {
            kind: HirExprKind::Error,
            ty: Ty::Error,
            span,
        };
        let name = &ty.def.name;
        let Some(declared) = ty
            .def
            .fields
            .iter()
            .find(|f| f.is_pub && f.name == field.name)
        else {
            let fields: Vec<&str> = ty
                .def
                .fields
                .iter()
                .filter(|f| f.is_pub)
                .map(|f| f.name.as_str())
                .collect();
            let hint = if fields.is_empty() {
                format!("'{name}' has no fields")
            } else {
                name_hint(&field.name, " fields", &fields, "")
            };
            self.lowerer.emit_error(
                ErrorCode::E4008,
                format!("Unknown field '{}' on struct '{name}'.", field.name),
                field.span,
                hint,
            );
            return error;
        };
        if self.assigned == Some(span) {
            self.lowerer.emit_error(
                ErrorCode::E4037,
                format!(
                    "Cannot assign to field '{}' of built-in type '{name}'.",
                    field.name
                ),
                span,
                "the fields of a built-in type are read-only",
            );
            return error;
        }
        let ty = declared.ty.clone();
        let binding = bindings::type_binding(name).expect("every built-in type has a binding");
        let property = binding.fields.iter().find(|(f, _)| *f == field.name);
        match property.expect("every built-in field has a binding").1 {
            bindings::Property::Method => B { span }.method(recv, &field.name, Vec::new(), ty),
            bindings::Property::Inline => HirExpr {
                kind: HirExprKind::Field {
                    base: Box::new(recv),
                    field: field.name.clone(),
                    field_span: field.span,
                },
                ty,
                span,
            },
        }
    }

    /// The standard library module that `base` names, if any: `std.fs` itself, or a
    /// `use std.fs [as alias]` alias that no local shadows.
    fn std_module(&self, base: &ast::Expr) -> Option<&'static str> {
        let path = match &base.kind {
            ast::ExprKind::Field { base: root, field } => {
                let is_std = matches!(&root.kind, ast::ExprKind::Ident(s)
                    if s.name == "std" && self.lookup_local("std").is_none());
                if !is_std {
                    return None;
                }
                format!("std.{}", field.name)
            }
            ast::ExprKind::Ident(alias) if self.lookup_local(&alias.name).is_none() => {
                self.lowerer.import_aliases.get(&alias.name)?.0.clone()
            }
            _ => return None,
        };
        let modules = stdlib::catalog().modules();
        Some(modules.iter().find(|m| m.name == path)?.name.as_str())
    }

    fn report_unknown_function(&mut self, module: &str, field: &ast::Ident) {
        let available = functions(module);
        let hint = if available.is_empty() {
            format!("module '{module}' has no functions")
        } else {
            name_hint(&field.name, "", &available, &format!("{module}."))
        };
        self.lowerer.emit_error(
            ErrorCode::E4002,
            format!("Unknown function '{}' in module '{module}'.", field.name),
            field.span,
            hint,
        );
    }

    /// A function of a standard library module that is not called, such as `std.path.normalize`:
    /// a closure that calls it. `None` when `base` is not one of these modules.
    pub(super) fn std_function_value(
        &mut self,
        base: &ast::Expr,
        field: &ast::Ident,
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> Option<HirExpr> {
        let expected = |index: usize| match expect_ty {
            Some(Ty::Fn { params, .. }) => params.get(index).filter(|ty| !ty.contains_error()),
            _ => None,
        };
        let error = HirExpr {
            kind: HirExprKind::Error,
            ty: Ty::Error,
            span,
        };
        let module = self.std_module(base)?;
        let Some(function) = public_function(module, &field.name) else {
            self.report_unknown_function(module, field);
            return Some(error);
        };
        if function.is_async {
            self.report_async_value(&function.qualified_name(), span);
            return Some(error);
        }
        let (params, ret) = match (module, field.name.as_str()) {
            ("std.math", "sqrt") => {
                let float = expected(0).filter(|ty| ty.is_float()).unwrap_or(&Ty::F64);
                (vec![float.clone()], float.clone())
            }
            ("std.io", "print" | "println") => {
                (vec![expected(0).cloned().unwrap_or(Ty::Str)], Ty::Unit)
            }
            _ => match function.concrete_signature() {
                Some(signature) => signature,
                None => {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "'{module}.{}' has no single type, so it is not a function value.",
                            field.name
                        ),
                        span,
                        "write a closure that calls it",
                    );
                    return Some(error);
                }
            },
        };
        let callee = ast::Expr {
            kind: ast::ExprKind::Field {
                base: Box::new(base.clone()),
                field: field.clone(),
            },
            span,
        };
        let fn_ty = Ty::Fn {
            params,
            ret: Box::new(ret),
        };
        let Ty::Fn { params, .. } = &fn_ty else {
            return Some(error);
        };
        Some(self.instantiated_call(&callee, &[], params.len(), &fn_ty, span))
    }

    /// Type-checks an unqualified call to an `extern fn` declared in the current `std` module
    /// (including private `extern fn`, RFC-0026 §함수의 연결).
    pub(super) fn try_check_own_std_call(
        &mut self,
        module: &str,
        ident: &ast::Ident,
        type_args: &[Ty],
        args: &[ast::Expr],
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> Option<HirExpr> {
        let function = stdlib::function(module, &ident.name)?;
        Some(self.dispatch_std_call(module, function, ident, type_args, args, expect_ty, span))
    }

    /// Type-checks `std.fs.f(..)` / `fs.f(..)`. `None` when `base` is not a standard library
    /// module.
    pub(super) fn try_check_std_call(
        &mut self,
        base: &ast::Expr,
        field: &ast::Ident,
        type_args: &[Ty],
        args: &[ast::Expr],
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> Option<HirExpr> {
        let module = self.std_module(base)?;
        let same_std = self.lowerer.std_module.as_deref() == Some(module);
        let function = if same_std {
            stdlib::function(module, &field.name)
        } else {
            public_function(module, &field.name)
        };
        let Some(function) = function else {
            self.report_unknown_function(module, field);
            for a in args {
                self.check_expr(a, None);
            }
            return Some(HirExpr {
                kind: HirExprKind::Error,
                ty: Ty::Error,
                span,
            });
        };
        // Inside the same `std` module, calling a local Avocet-body `fn` through its qualified
        // name resolves to the local `HirCallee::Function` instead of an external import.
        if same_std
            && !function.is_extern
            && let Some(&fn_id) = self.lowerer.fn_map.get(&field.name)
        {
            let sig = self.lowerer.fn_sigs[fn_id.0].clone();
            let (lowered_args, ret_ty, _) = self.check_sig_call_args(
                &sig,
                type_args,
                args,
                span,
                HashMap::new(),
                super::DefaultSource::Local,
                expect_ty,
                field.span,
            );
            return Some(HirExpr {
                kind: HirExprKind::Call {
                    callee: HirCallee::Function(fn_id),
                    args: lowered_args,
                },
                ty: ret_ty,
                span,
            });
        }
        Some(self.dispatch_std_call(module, function, field, type_args, args, expect_ty, span))
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_std_call(
        &mut self,
        module: &str,
        function: &'static Function,
        field: &ast::Ident,
        type_args: &[Ty],
        args: &[ast::Expr],
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> HirExpr {
        if function.is_async {
            self.async_callee = Some(function.qualified_name());
        }
        let call = if !function.is_extern {
            self.check_plain_std_call(function, field, type_args, args, span)
        } else {
            match (module, field.name.as_str()) {
                ("std.tensor", _) => self.check_tensor_constructor(field, type_args, args, span),
                ("std.json", _) | ("std.http", "get_json") => {
                    self.check_json_call(function, type_args, args, span)
                }
                ("std.io", "print" | "println") => self.check_print_call(&field.name, args, span),
                ("std.math", "sqrt") => {
                    self.check_sqrt_call(field, type_args, args, expect_ty, span)
                }
                ("std.par", _) => self.check_par_call(field, type_args, args, span),
                _ => self.check_plain_std_call(function, field, type_args, args, span),
            }
        };
        self.lowerer.note_std_records(&call.ty);
        call
    }

    /// Reports a wrong number of arguments of a standard library function.
    fn check_arity(
        &mut self,
        name: &str,
        expected: usize,
        type_args: (usize, usize),
        found: usize,
        span: ByteSpan,
    ) {
        if found != expected {
            self.lowerer.emit_error(
                ErrorCode::E4003,
                format!("Function '{name}' expects {expected} argument(s), found {found}."),
                span,
                format!("expected {expected} argument(s)"),
            );
        }
        let (allowed, written) = type_args;
        if written > allowed {
            self.lowerer.emit_error(
                ErrorCode::E4003,
                format!("Function '{name}' takes {allowed} type argument(s), found {written}."),
                span,
                format!("expected {allowed} type argument(s)"),
            );
        }
    }

    /// A call of a function without type parameters.
    fn check_plain_std_call(
        &mut self,
        function: &'static Function,
        field: &ast::Ident,
        type_args: &[Ty],
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> HirExpr {
        let name = function.qualified_name();
        let params = function.param_types();
        self.check_arity(
            &name,
            params.len(),
            (function.generic_params.len(), type_args.len()),
            args.len(),
            field.span,
        );
        let lowered: Vec<HirExpr> = args
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let hint = params.get(i);
                let checked = self.check_expr(a, hint);
                if let Some(exp) = hint {
                    self.expect_assignable(exp, &checked.ty, checked.span, "function argument");
                }
                checked
            })
            .collect();
        self.linked_call(function, lowered, span)
    }

    /// `std.math.sqrt(x)`, whose type is the type of `x`.
    fn check_sqrt_call(
        &mut self,
        field: &ast::Ident,
        type_args: &[Ty],
        args: &[ast::Expr],
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> HirExpr {
        self.check_arity(
            "std.math.sqrt",
            1,
            (1, type_args.len()),
            args.len(),
            field.span,
        );
        let explicit_ty = type_args.first();
        if let Some(ty) = explicit_ty
            && !ty.is_float()
            && !ty.is_error()
        {
            self.lowerer.emit_error(
                ErrorCode::E4001,
                format!("'std.math.sqrt' requires f32 or f64, found '{ty}'."),
                field.span,
                "expected f32 or f64",
            );
        }
        let hint = explicit_ty.or(expect_ty.filter(|ty| ty.is_float()));
        let mut checked: Vec<HirExpr> = args.iter().map(|arg| self.check_expr(arg, hint)).collect();
        let error = HirExpr {
            kind: HirExprKind::Error,
            ty: Ty::Error,
            span,
        };
        if checked.is_empty() {
            return error;
        }
        let value = checked.remove(0);
        if let Some(ty) = explicit_ty {
            self.expect_assignable(ty, &value.ty, value.span, "sqrt argument");
        }
        if !value.ty.is_float() && !value.ty.is_error() {
            self.lowerer.emit_error(
                ErrorCode::E4001,
                format!("'std.math.sqrt' requires f32 or f64, found '{}'.", value.ty),
                value.span,
                "expected f32 or f64",
            );
            return error;
        }
        let ty = value.ty.clone();
        HirExpr {
            kind: HirExprKind::Call {
                callee: HirCallee::BuiltinFloatUnary(FloatUnaryOp::Sqrt, Box::new(value)),
                args: Vec::new(),
            },
            ty,
            span,
        }
    }

    /// `std.par.map`, `zip_map` and `reduce`. The lists decide the parameter types of the closure
    /// and the closure decides the result.
    fn check_par_call(
        &mut self,
        field: &ast::Ident,
        type_args: &[Ty],
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> HirExpr {
        let name = format!("std.par.{}", field.name);
        let function = public_function("std.par", &field.name).expect("the caller looked it up");
        self.check_arity(
            &name,
            function.params.len(),
            (function.generic_params.len(), type_args.len()),
            args.len(),
            field.span,
        );
        let mut subst: HashMap<String, Ty> = function
            .generic_params
            .iter()
            .cloned()
            .zip(type_args.iter().cloned())
            .collect();
        let mut lowered = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            let Some(param) = function.params.get(i) else {
                lowered.push(self.check_expr(arg, None));
                continue;
            };
            // A type parameter that no earlier argument decides is open.
            let open: HashMap<String, Ty> = function
                .generic_params
                .iter()
                .map(|p| (p.clone(), subst.get(p).cloned().unwrap_or(Ty::Error)))
                .collect();
            let declared = param.ty.substitute(&open);
            let hint = match (&declared, lowered.first().map(|items: &HirExpr| &items.ty)) {
                // The accumulator of `reduce` may have any type; a literal takes the item type.
                (Ty::Error, Some(Ty::List(item))) => Some(item.as_ref().clone()),
                (Ty::Fn { .. }, _) => Some(declared.clone()),
                _ => (!declared.contains_error()).then(|| declared.clone()),
            };
            let checked = self.check_expr(arg, hint.as_ref());
            // Without a list there is no item type to name, so the message shows the declaration.
            let expected = match (&param.ty, &checked.ty) {
                (Ty::List(_), Ty::List(_)) => &declared,
                (Ty::List(_), _) => &param.ty,
                _ => &declared,
            };
            self.expect_assignable(expected, &checked.ty, checked.span, "function argument");
            learn_type_params(&param.ty, &checked.ty, &function.generic_params, &mut subst);
            lowered.push(checked);
        }
        for param in &function.generic_params {
            subst.entry(param.clone()).or_insert(Ty::Error);
        }
        runtime_call(&name, lowered, function.ret.substitute(&subst), span)
    }
}

/// Binds the type parameters in `declared` to the types at the same places of `found`.
fn learn_type_params(
    declared: &Ty,
    found: &Ty,
    params: &[String],
    subst: &mut HashMap<String, Ty>,
) {
    match (declared, found) {
        (Ty::Named { name, args }, _) if args.is_empty() && params.contains(name) => {
            if !found.is_error() && subst.get(name).is_none_or(Ty::contains_error) {
                subst.insert(name.clone(), found.clone());
            }
        }
        (Ty::List(a), Ty::List(b)) => learn_type_params(a, b, params, subst),
        (
            Ty::Fn {
                params: declared,
                ret: a,
            },
            Ty::Fn {
                params: found,
                ret: b,
            },
        ) => {
            for (a, b) in declared.iter().zip(found) {
                learn_type_params(a, b, params, subst);
            }
            learn_type_params(a, b, params, subst);
        }
        _ => {}
    }
}

/// A call of the implementation `name`, such as `std.fs.read_text`.
pub(super) fn runtime_call(name: &str, args: Vec<HirExpr>, ty: Ty, span: ByteSpan) -> HirExpr {
    let (module, name) = name.rsplit_once('.').expect("the name has a module");
    HirExpr {
        kind: HirExprKind::Call {
            callee: HirCallee::ImportedFunction {
                module: module.into(),
                name: name.into(),
                param_muts: vec![false; args.len()],
            },
            args,
        },
        ty,
        span,
    }
}
