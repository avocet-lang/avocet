//! RFC-0004 FFI type checking: `use c` / `use py` imports, the built-in `ffi.*` namespace
//! (`ffi.Ptr<T>`, `ffi.View<T>`, `ffi.PinGuard<T>`, `ffi.CStr`, `ffi.addr_of`, `ffi.c_str_view`,
//! `ffi.pin`, `ffi.is_null`), foreign C call projection, and diverging `return` expressions.
//!
//! Safety rules are deliberately *not* reported here: E6010 (view escape), E6022 (unchecked
//! null pointer) and W6030 (missing `defer` release) are emitted by the MIR FFI safety pass,
//! so this module defers the corresponding plain `E4001` type mismatches to it.

use std::path::Path;

use avocet_diag::{ByteSpan, ErrorCode};
use avocet_ffi::{
    C_MODULE_PREFIX, CHeader, CType, FFI_BUILTIN_MODULE, FFI_CALLBACK, FFI_CSTR, FFI_PIN_GUARD,
    FFI_PTR, FFI_VIEW, PY_ERROR, PY_MODULE_PREFIX, PY_OBJECT,
};
use avocet_parser as ast;

use super::{BodyChecker, Lowerer};
use crate::hir::{
    HirBlock, HirCallee, HirExpr, HirExprKind, HirForeignImport, HirStruct, HirStructField, HirUse,
    StructId,
};
use crate::ty::Ty;

/// Builds a built-in `ffi.*` named type.
pub(crate) fn ffi_ty(name: &str, args: Vec<Ty>) -> Ty {
    Ty::Named {
        name: name.to_string(),
        args,
    }
}

fn is_named(ty: &Ty, name: &str) -> bool {
    matches!(ty, Ty::Named { name: n, .. } if n == name)
}

/// `ffi.Ptr<T>` (non-null raw pointer).
pub(crate) fn is_ffi_ptr(ty: &Ty) -> bool {
    is_named(ty, FFI_PTR)
}

/// `ffi.Ptr<T>?` (nullable raw pointer that must be checked with `?` / `??`).
pub(crate) fn is_nullable_ffi_ptr(ty: &Ty) -> bool {
    matches!(ty, Ty::Optional(inner) if is_ffi_ptr(inner))
}

/// Replaces every `ffi.View<T>` inside `ty` by `T` (used to defer escape mismatches to E6010).
pub(crate) fn strip_ffi_views(ty: &Ty) -> Ty {
    match ty {
        Ty::Named { name, args } if name == FFI_VIEW && args.len() == 1 => {
            strip_ffi_views(&args[0])
        }
        Ty::Named { name, args } => Ty::Named {
            name: name.clone(),
            args: args.iter().map(strip_ffi_views).collect(),
        },
        Ty::Optional(inner) => Ty::Optional(Box::new(strip_ffi_views(inner))),
        Ty::List(inner) => Ty::List(Box::new(strip_ffi_views(inner))),
        Ty::Result { ok, err } => Ty::Result {
            ok: Box::new(strip_ffi_views(ok)),
            err: Box::new(strip_ffi_views(err)),
        },
        Ty::Tuple(elems) => Ty::Tuple(elems.iter().map(strip_ffi_views).collect()),
        other => other.clone(),
    }
}

/// Returns `true` if a value of type `ty` can be handed to a C pointer parameter without
/// copying: raw pointers (nullable allowed — C decides about `NULL`), `ffi.CStr`, views, and
/// contiguous Avocet lists (auto-pinned for the call by the MIR pinning pass).
fn is_c_pointer_compatible(ty: &Ty) -> bool {
    match ty {
        Ty::Error | Ty::List(_) => true,
        // `none` passes C `NULL` (optional out-params such as `sqlite3_prepare_v2`'s `pzTail`).
        Ty::Optional(inner) => is_ffi_ptr(inner) || inner.is_error(),
        Ty::Named { name, .. } => {
            name == FFI_PTR || name == FFI_CSTR || name == FFI_VIEW || name == FFI_PIN_GUARD
        }
        _ => false,
    }
}

/// Projects a scanned C type into its Avocet surface type.
///
/// `T*` returns become `ffi.Ptr<T>?` (C may return `NULL`); `void*` points at opaque bytes
/// (`u8`); C struct/typedef handles live under the import module (`c:sqlite3.h.sqlite3`).
fn project_c_type(module: &str, ct: &CType, is_return: bool) -> Ty {
    match ct {
        CType::Ptr { pointee, .. } => {
            let inner = match pointee.as_ref() {
                CType::Void => Ty::U8,
                other => project_c_type(module, other, false),
            };
            let ptr = ffi_ty(FFI_PTR, vec![inner]);
            if is_return {
                Ty::Optional(Box::new(ptr))
            } else {
                ptr
            }
        }
        CType::Void => Ty::Unit,
        CType::Bool => Ty::Bool,
        CType::Char {
            signed: Some(false),
        } => Ty::U8,
        CType::Char { .. } => Ty::I8,
        CType::Int { bits, signed } => match (bits, signed) {
            (8, true) => Ty::I8,
            (8, false) => Ty::U8,
            (16, true) => Ty::I16,
            (16, false) => Ty::U16,
            (32, true) => Ty::I32,
            (32, false) => Ty::U32,
            (_, true) => Ty::I64,
            (_, false) => Ty::U64,
        },
        CType::Float => Ty::F32,
        CType::Double => Ty::F64,
        CType::Named(n) => Ty::Named {
            name: format!("{module}.{n}"),
            args: Vec::new(),
        },
        CType::Array { .. } | CType::Fn(_) | CType::Unknown(_) => Ty::Error,
    }
}

/// FFI-7: the Avocet function type that the C callback `callback` takes, whose parameter
/// `user_data` receives the user data. C pointers become `ffi.Ptr<T>?`; `Err` names a C type
/// that cannot cross into an Avocet function (`size_t` and other `u64`, structs, arrays).
fn callback_fn_ty(
    module: &str,
    callback: &avocet_ffi::CFnPtr,
    user_data: usize,
) -> Result<Ty, String> {
    let word = |ct: &CType, is_ret: bool| {
        let ty = project_c_type(module, ct, true);
        let ok = match &ty {
            Ty::U64 => false,
            Ty::Unit => is_ret,
            t if t.is_int() => true,
            Ty::Bool | Ty::F32 | Ty::F64 => true,
            Ty::Optional(inner) => is_ffi_ptr(inner),
            _ => false,
        };
        if ok {
            Ok(ty)
        } else {
            Err(format!(
                "its C type '{}' cannot cross into an Avocet function",
                ct.to_c_string()
            ))
        }
    };
    let mut params = Vec::new();
    for (i, ct) in callback.params.iter().enumerate() {
        if i != user_data {
            params.push(word(ct, false)?);
        }
    }
    Ok(Ty::Fn {
        params,
        ret: Box::new(word(&callback.ret, true)?),
    })
}

impl Lowerer<'_> {
    pub(crate) fn set_c_include_dirs(&mut self, dirs: Vec<std::path::PathBuf>) {
        self.c_include_dirs = dirs;
    }

    pub(crate) fn set_c_target(&mut self, target: Option<String>) {
        self.c_target = target;
    }

    /// Registers a `use c "header.h"` / `use py "module"` import: binds the alias to the
    /// foreign module path and, for C, scans the header next to the importing file (or on
    /// `AVOCET_C_INCLUDE_PATH`) so calls can be type-checked against real prototypes.
    pub(super) fn lower_foreign_use(&mut self, u: &ast::UseDecl, foreign: &ast::ForeignSource) {
        let module = match foreign.lang {
            ast::ForeignLang::C => format!("{C_MODULE_PREFIX}{}", foreign.source),
            ast::ForeignLang::Py => format!("{PY_MODULE_PREFIX}{}", foreign.source),
        };
        let alias_ident = u
            .alias
            .clone()
            .or_else(|| u.path.segments.get(1).cloned())
            .unwrap_or_else(|| ast::Ident {
                name: ast::foreign_default_alias(foreign.lang, &foreign.source),
                span: foreign.source_span,
            });
        let alias = alias_ident.name.clone();
        if let Some((_, prev_span)) = self.import_aliases.get(&alias) {
            self.emit_duplicate(&alias, alias_ident.span, *prev_span);
        } else {
            self.import_aliases
                .insert(alias.clone(), (module.clone(), alias_ident.span));
        }

        let mut resolved_path = None;
        let mut projected_fns = 0;
        if foreign.lang == ast::ForeignLang::C {
            let from_dir = Path::new(self.source.name()).parent();
            if let Some(path) =
                avocet_ffi::resolve_header(&foreign.source, from_dir, &self.c_include_dirs)
            {
                resolved_path = Some(path.to_string_lossy().replace('\\', "/"));
                match avocet_ffi::load_c_header_for(
                    &path,
                    &self.c_include_dirs,
                    self.c_target.as_deref(),
                ) {
                    Ok(header) => {
                        projected_fns = header.functions.len();
                        self.foreign_headers.insert(module.clone(), header);
                    }
                    Err(error) => self.emit_error(
                        avocet_diag::ErrorCode::E4002,
                        format!("Could not scan C header '{}': {error}", path.display()),
                        u.span,
                        "make the header's conditional declarations determinate for this target",
                    ),
                }
            }
        } else {
            let mut dirs: Vec<std::path::PathBuf> = Path::new(self.source.name())
                .parent()
                .map(Path::to_path_buf)
                .into_iter()
                .collect();
            dirs.extend(self.c_include_dirs.iter().cloned());
            let stubs = self
                .py_stubs
                .get_or_insert_with(|| avocet_ffi::PyStubSet::new(dirs));
            if let Some(file) = stubs.file(&foreign.source) {
                projected_fns = file.functions.len();
                resolved_path = Some(file.path.to_string_lossy().replace('\\', "/"));
            }
        }

        self.imports.push(HirUse {
            path: vec![foreign.lang.keyword().to_string(), foreign.source.clone()],
            alias,
            span: u.span,
            foreign: Some(HirForeignImport {
                lang: foreign.lang,
                source: foreign.source.clone(),
                module,
                resolved_path,
                projected_fns,
                link: (foreign.lang == ast::ForeignLang::C)
                    .then(|| avocet_ffi::default_link_library(&foreign.source))
                    .flatten(),
                functions: Vec::new(),
                structs: Vec::new(),
            }),
        });
    }

    /// Copies the C prototypes referenced by calls into their `use c` imports so code
    /// generators declare exactly the symbols the program uses, with the layouts of the C
    /// structs that cross the boundary by value.
    pub(super) fn attach_foreign_functions(&mut self) {
        for import in &mut self.imports {
            let Some(foreign) = &mut import.foreign else {
                continue;
            };
            if let Some(used) = self.foreign_used.get(&foreign.module) {
                foreign.functions = used.values().cloned().collect();
            }
            if let Some(layouts) = self.c_struct_layouts.get(&foreign.module) {
                foreign.structs = layouts.values().cloned().collect();
            }
        }
    }

    /// FFI-6: the record type of the C struct `name` (tag or typedef) of `module` whose values
    /// cross the FFI boundary by value, named by its tag (`c:point.h.Point`). The first use
    /// registers its definition; fields keep the C member order, and pointer members read as
    /// `ffi.Ptr<T>?`. `Err` says why the struct cannot be passed by value.
    pub(super) fn c_struct_ty(&mut self, module: &str, name: &str) -> Result<Ty, String> {
        let header = self
            .foreign_headers
            .get(module)
            .ok_or_else(|| format!("the header of '{module}' was not found"))?;
        let layout = header.by_value_struct(name)?.clone();
        let qualified = format!("{module}.{}", layout.name);
        if !self.c_structs.contains_key(&qualified) {
            let mut canonical = layout.clone();
            let mut fields = Vec::with_capacity(layout.fields.len());
            for (field, c_field) in layout.fields.iter().zip(&mut canonical.fields) {
                let ty = match &field.ty {
                    CType::Named(inner) => {
                        let ty = self.c_struct_ty(module, inner)?;
                        if let Ty::Named { name, .. } = &ty {
                            let tag = name.rsplit_once('.').map_or(name.as_str(), |(_, t)| t);
                            c_field.ty = CType::Named(tag.to_string());
                        }
                        ty
                    }
                    other => project_c_type(module, other, true),
                };
                fields.push(HirStructField {
                    is_pub: true,
                    name: field.name.clone(),
                    ty,
                    default: None,
                    span: ByteSpan::default(),
                });
            }
            self.c_structs.insert(
                qualified.clone(),
                HirStruct {
                    id: StructId(0),
                    is_pub: true,
                    name: qualified.clone(),
                    generic_params: Vec::new(),
                    fields,
                    invariants: Vec::new(),
                    span: ByteSpan::default(),
                },
            );
            self.c_struct_layouts
                .entry(module.to_string())
                .or_default()
                .insert(canonical.name.clone(), canonical);
        }
        Ok(Ty::Named {
            name: qualified,
            args: Vec::new(),
        })
    }

    /// The Avocet type of a C parameter or result passed by value: a `c_layout` struct is its
    /// record (FFI-6), any other type as [`project_c_type`]. A C struct or union that cannot
    /// cross by value gives `Err` with the reason.
    fn c_value_ty(&mut self, module: &str, ct: &CType, is_return: bool) -> Result<Ty, String> {
        match ct {
            CType::Named(name) => self.c_struct_ty(module, name),
            CType::Unknown(kind) if kind.starts_with("union ") => {
                Err(format!("C '{kind}' is a union"))
            }
            other => Ok(project_c_type(module, other, is_return)),
        }
    }

    /// `ct` with every by-value struct named by its tag, as [`Self::c_struct_ty`] registered it.
    fn canonical_c_type(&self, module: &str, ct: &CType) -> CType {
        match ct {
            CType::Named(name) => self
                .foreign_headers
                .get(module)
                .and_then(|h| h.struct_layout(name))
                .map_or_else(|| ct.clone(), |s| CType::Named(s.name.clone())),
            other => other.clone(),
        }
    }

    /// Resolves the built-in `ffi.*` type namespace (`ffi.Ptr<T>`, `ffi.View<T>`,
    /// `ffi.PinGuard<T>`, `ffi.CStr`). Returns `None` for non-`ffi` paths.
    pub(super) fn resolve_ffi_type(
        &mut self,
        full_name: &str,
        args: &[Ty],
        span: ByteSpan,
    ) -> Option<Ty> {
        if (full_name == PY_ERROR && !self.struct_map.contains_key(PY_ERROR))
            || full_name == PY_OBJECT
        {
            if !args.is_empty() {
                self.emit_error(
                    ErrorCode::E4003,
                    format!("'{full_name}' takes no type arguments."),
                    span,
                    format!("write '{full_name}'"),
                );
            }
            return Some(ffi_ty(full_name, Vec::new()));
        }
        let name = full_name.strip_prefix("ffi.")?;
        let resolved = match name {
            "Ptr" | "View" | "PinGuard" => {
                if args.len() == 1 {
                    ffi_ty(full_name, args.to_vec())
                } else {
                    self.emit_error(
                        ErrorCode::E4003,
                        format!(
                            "'{full_name}' expects exactly 1 type argument, found {}.",
                            args.len()
                        ),
                        span,
                        format!("write '{full_name}<T>'"),
                    );
                    Ty::Error
                }
            }
            "CStr" if args.is_empty() => ffi_ty(FFI_CSTR, Vec::new()),
            "Callback" if args.len() == 1 && matches!(args[0], Ty::Fn { .. }) => {
                ffi_ty(FFI_CALLBACK, args.to_vec())
            }
            "Callback" => {
                self.emit_error(
                    ErrorCode::E4003,
                    "'ffi.Callback' expects one function type argument.".to_string(),
                    span,
                    "write 'ffi.Callback<fn(i32) -> i32>'",
                );
                Ty::Error
            }
            _ => {
                self.emit_error(
                    ErrorCode::E4002,
                    format!("Undefined type '{full_name}' in the built-in 'ffi' namespace."),
                    span,
                    "available: ffi.Ptr<T>, ffi.View<T>, ffi.PinGuard<T>, ffi.CStr, ffi.Callback<F>",
                );
                Ty::Error
            }
        };
        Some(resolved)
    }
}

impl BodyChecker<'_, '_> {
    /// Returns `true` when an `E4001` mismatch is really an FFI safety violation that the MIR
    /// pass reports with a more precise code and patch:
    /// - `ffi.Ptr<T>?` used where `ffi.Ptr<T>` is required → `E6022`
    /// - `ffi.View<T>` returned / stored where an owned `T` is expected → `E6010`
    pub(super) fn ffi_mismatch_deferred(&self, expected: &Ty, actual: &Ty, context: &str) -> bool {
        if is_ffi_ptr(expected) && is_nullable_ffi_ptr(actual) {
            return true;
        }
        let escape_ctx = context.starts_with("return")
            || context.starts_with("field '")
            || matches!(
                context,
                "argument to 'Ok'" | "argument to 'Err'" | "argument to 'Some'"
            );
        escape_ctx
            && strip_ffi_views(actual) != *actual
            && expected.is_assignable_from(&strip_ffi_views(actual))
    }

    /// Type-checks a diverging `return [expr]` in expression position. The resulting block
    /// takes the contextually expected type so `opt ?? return Err(e)` unifies with `T`.
    pub(super) fn check_return_expr(
        &mut self,
        value: Option<&ast::Expr>,
        span: ByteSpan,
        expect_ty: Option<&Ty>,
    ) -> HirExpr {
        let stmt = ast::Stmt::Return(ast::ReturnStmt {
            value: value.cloned(),
            span,
        });
        let hir_stmt = self.check_stmt(&stmt);
        let ty = expect_ty.cloned().unwrap_or(Ty::Error);
        HirExpr {
            kind: HirExprKind::Block(HirBlock {
                stmts: vec![hir_stmt],
                tail_expr: None,
                ty: ty.clone(),
                span,
                ends_return: false,
            }),
            ty,
            span,
        }
    }

    /// Checks calls on the built-in `ffi` namespace and on `use c` / `use py` aliases.
    /// Returns `None` when `base.field(...)` is neither.
    pub(super) fn try_check_ffi_call(
        &mut self,
        base: &ast::Expr,
        field: &ast::Ident,
        args: &[ast::Expr],
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> Option<HirExpr> {
        let (head, mut segments) = super::py::flatten_field_path(base)?;
        if self.lookup_local(&head.name).is_some() {
            return None;
        }
        if segments.is_empty() && head.name == "ffi" {
            return Some(self.check_ffi_builtin_call(field, args, span));
        }
        if segments.is_empty() && self.is_py_builtin_head(head) {
            return Some(self.check_py_builtin_call(field, args, expect_ty, span));
        }
        let (module, _) = self.lowerer.import_aliases.get(&head.name).cloned()?;
        if module.starts_with(PY_MODULE_PREFIX) {
            segments.push(field.name.clone());
            let path = segments.join(".");
            return Some(self.check_py_call(&module, &path, field.span, args, expect_ty, span));
        }
        if !segments.is_empty() || !avocet_ffi::is_foreign_module(&module) {
            return None;
        }
        Some(self.check_foreign_call(&module, field, args, span))
    }

    fn check_ffi_builtin_call(
        &mut self,
        field: &ast::Ident,
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> HirExpr {
        if field.name == "callback" {
            return self.check_ffi_callback(field, args, span);
        }
        let lowered: Vec<HirExpr> = args.iter().map(|a| self.check_expr(a, None)).collect();
        let expect_arity = |this: &mut Self, n: usize| {
            if lowered.len() != n {
                this.lowerer.emit_error(
                    ErrorCode::E4003,
                    format!(
                        "'ffi.{}' expects {n} argument(s), found {}.",
                        field.name,
                        lowered.len()
                    ),
                    span,
                    format!("expected {n} argument(s)"),
                );
            }
        };
        let arg_ty = lowered.first().map_or(Ty::Error, |a| a.ty.clone());
        let (ret, param_muts) = match field.name.as_str() {
            // `ffi.addr_of(db)`: C out-parameter (`T**`) aliasing a `mut` local.
            "addr_of" => {
                expect_arity(self, 1);
                (ffi_ty(FFI_PTR, vec![arg_ty]), vec![true])
            }
            // `ffi.c_str_view(p)`: zero-copy `ffi.View<str>` over a NUL-terminated C string.
            "c_str_view" => {
                expect_arity(self, 1);
                if let Some(a) = lowered.first()
                    && !(is_ffi_ptr(&a.ty) || is_nullable_ffi_ptr(&a.ty) || a.ty.is_error())
                {
                    self.expect_assignable(
                        &ffi_ty(FFI_PTR, vec![Ty::I8]),
                        &a.ty,
                        a.span,
                        "argument to 'ffi.c_str_view'",
                    );
                }
                (ffi_ty(FFI_VIEW, vec![Ty::Str]), vec![false])
            }
            // `ffi.pin(buf)`: RFC-0004 rule 4 long-lived pin guard.
            "pin" => {
                expect_arity(self, 1);
                (ffi_ty(FFI_PIN_GUARD, vec![arg_ty]), vec![false])
            }
            // `ffi.is_null(p)`: explicit null test for `ffi.Ptr<T>?`.
            "is_null" => {
                expect_arity(self, 1);
                (Ty::Bool, vec![false])
            }
            // `ffi.poll_callbacks()`: runs the calls other threads queued for this thread's
            // callbacks (D3) and returns how many ran.
            "poll_callbacks" => {
                expect_arity(self, 0);
                (Ty::I64, Vec::new())
            }
            other => {
                self.lowerer.emit_error(
                    ErrorCode::E4008,
                    format!("Unknown function 'ffi.{other}' in the built-in 'ffi' namespace."),
                    field.span,
                    "available: ffi.addr_of, ffi.c_str_view, ffi.pin, ffi.is_null, ffi.callback, ffi.poll_callbacks",
                );
                (Ty::Error, vec![false; lowered.len()])
            }
        };
        HirExpr {
            kind: HirExprKind::Call {
                callee: HirCallee::ImportedFunction {
                    module: FFI_BUILTIN_MODULE.to_string(),
                    name: field.name.clone(),
                    param_muts,
                },
                args: lowered,
            },
            ty: ret,
            span,
        }
    }

    /// `ffi.callback(f)` / `ffi.callback(f, user_data: N)`: an `ffi.Callback<F>` that C may keep
    /// and call until `release()` (FFI-8). Written directly as a C call argument it is a
    /// synchronous callback instead (see [`Self::check_callback_arg`]).
    fn check_ffi_callback(
        &mut self,
        field: &ast::Ident,
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> HirExpr {
        let Some((f, rest)) = args.split_first() else {
            self.lowerer.emit_error(
                ErrorCode::E4003,
                "'ffi.callback' expects a function.",
                span,
                "write 'ffi.callback(f)'",
            );
            return Self::ffi_error_expr(span);
        };
        let user_data = self.callback_user_data_arg(rest);
        let func = self.check_expr(f, None);
        let ret = match &func.ty {
            Ty::Fn { params, .. } if params.iter().any(|p| matches!(p, Ty::Mut(_))) => {
                self.lowerer.emit_error(
                    ErrorCode::E4001,
                    format!(
                        "'ffi.callback' cannot take '{}': C passes values, not Avocet variables.",
                        func.ty
                    ),
                    func.span,
                    "remove 'mut' from the parameters",
                );
                Ty::Error
            }
            Ty::Fn { .. } => ffi_ty(FFI_CALLBACK, vec![func.ty.clone()]),
            Ty::Error => Ty::Error,
            other => {
                self.lowerer.emit_error(
                    ErrorCode::E4001,
                    format!("'ffi.callback' expects a function, found '{other}'."),
                    func.span,
                    "pass a function or a lambda",
                );
                Ty::Error
            }
        };
        let mut lowered = vec![func];
        if let Some(index) = user_data {
            lowered.push(HirExpr {
                kind: HirExprKind::IntLit(index.to_string()),
                ty: Ty::I64,
                span,
            });
        }
        HirExpr {
            kind: HirExprKind::Call {
                callee: HirCallee::ImportedFunction {
                    module: FFI_BUILTIN_MODULE.to_string(),
                    name: field.name.clone(),
                    param_muts: vec![false; lowered.len()],
                },
                args: lowered,
            },
            ty: ret,
            span,
        }
    }

    fn check_foreign_call(
        &mut self,
        module: &str,
        field: &ast::Ident,
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> HirExpr {
        let header: Option<&CHeader> = self.lowerer.foreign_headers.get(module);
        let sig = header.and_then(|h| h.function(&field.name)).cloned();
        let header_known = header.is_some();

        let mut lowered = Vec::with_capacity(args.len());
        let mut param_muts = Vec::with_capacity(args.len());
        let ret = match sig {
            Some(sig) => {
                let mut used = sig.clone();
                for p in &mut used.params {
                    p.ty = self.lowerer.canonical_c_type(module, &p.ty);
                }
                used.ret = self.lowerer.canonical_c_type(module, &used.ret);
                // FFI-7: the `void *` that passes a callback's user data is not an argument.
                let contexts: Vec<usize> = (0..sig.params.len())
                    .filter(|&i| matches!(sig.params[i].ty, CType::Fn(_)))
                    .filter_map(|i| sig.callback_context(i))
                    .collect();
                let visible: Vec<usize> = (0..sig.params.len())
                    .filter(|i| !contexts.contains(i))
                    .collect();
                // FFI-9: variadic C functions stay outside the FFI.
                if sig.variadic {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "C function '{}' is variadic; Avocet cannot call C functions that take '...'.",
                            field.name
                        ),
                        field.span,
                        format!(
                            "C prototype: {}; wrap it in a C function with fixed parameters",
                            sig.to_c_string()
                        ),
                    );
                }
                let arity_ok = if sig.variadic {
                    args.len() >= visible.len()
                } else {
                    args.len() == visible.len()
                };
                if !arity_ok {
                    self.lowerer.emit_error(
                        ErrorCode::E4003,
                        format!(
                            "C function '{}' expects {}{} argument(s), found {}.",
                            field.name,
                            if sig.variadic { "at least " } else { "" },
                            visible.len(),
                            args.len()
                        ),
                        span,
                        format!("C prototype: {}", sig.to_c_string()),
                    );
                }
                for (i, arg) in args.iter().enumerate() {
                    let index = visible.get(i).copied();
                    let param = index.and_then(|k| sig.params.get(k));
                    if let (Some(k), Some(CType::Fn(callback))) = (index, param.map(|p| &p.ty)) {
                        let (checked, binding) =
                            self.check_callback_arg(module, &sig, k, callback, arg, i);
                        if let Some(binding) = binding
                            && let CType::Fn(used_fn) = &mut used.params[k].ty
                        {
                            used_fn.user_data = Some(binding.user_data as u32);
                            used_fn.context = Some(binding.context as u32);
                        }
                        param_muts.push(false);
                        lowered.push(checked);
                        continue;
                    }
                    let expected = param.map(|p| {
                        self.lowerer
                            .c_value_ty(module, &p.ty, false)
                            .unwrap_or_else(|reason| {
                                self.lowerer.emit_error(
                                    ErrorCode::E4001,
                                    format!(
                                        "Argument {} to C function '{}' cannot be passed by value: {reason}.",
                                        i + 1,
                                        field.name
                                    ),
                                    arg.span,
                                    "by-value C structs need a c_layout of scalars, pointers and nested c_layout structs",
                                );
                                Ty::Error
                            })
                    });
                    // A list literal for a list parameter takes the C element type.
                    let list_hint = param
                        .and_then(|p| p.ty.list_param())
                        .filter(|_| matches!(arg.kind, ast::ExprKind::ListLit(_)))
                        .map(|(elem, _)| Ty::List(Box::new(project_c_type(module, elem, false))));
                    let hint = list_hint
                        .as_ref()
                        .or(expected.as_ref())
                        .filter(|t| !t.is_error());
                    let checked = self.check_expr(arg, hint);
                    let mut is_mut = false;
                    if let (Some(p), Some(exp)) = (param, &expected) {
                        if p.ty.is_pointer()
                            && let Ty::List(elem) = &checked.ty
                        {
                            is_mut = self.check_c_list_arg(
                                module,
                                &p.ty,
                                elem,
                                checked.span,
                                i,
                                &field.name,
                            );
                        } else if p.ty.is_pointer() {
                            if !is_c_pointer_compatible(&checked.ty) {
                                let label = if checked.ty == Ty::Str {
                                    "Avocet 'str' is not NUL-terminated; pass 's.as_c_str()'"
                                        .to_string()
                                } else {
                                    format!("expected a C pointer for '{}'", p.ty.to_c_string())
                                };
                                self.lowerer.emit_error(
                                    ErrorCode::E4001,
                                    format!(
                                        "Argument {} to C function '{}' must be a pointer ('{}'), found '{}'.",
                                        i + 1,
                                        field.name,
                                        p.ty.to_c_string(),
                                        checked.ty
                                    ),
                                    checked.span,
                                    label,
                                );
                            }
                        } else if !exp.is_error() {
                            self.expect_assignable(
                                exp,
                                &checked.ty,
                                checked.span,
                                &format!("argument {} to C function '{}'", i + 1, field.name),
                            );
                        }
                    }
                    param_muts.push(is_mut);
                    lowered.push(checked);
                }
                self.record_foreign_use(module, used, span);
                self.lowerer
                    .c_value_ty(module, &sig.ret, true)
                    .unwrap_or_else(|reason| {
                        self.lowerer.emit_error(
                            ErrorCode::E4001,
                            format!(
                                "C function '{}' returns a value that cannot be passed by value: {reason}.",
                                field.name
                            ),
                            span,
                            "by-value C structs need a c_layout of scalars, pointers and nested c_layout structs",
                        );
                        Ty::Error
                    })
            }
            None => {
                let cpp = header
                    .and_then(|h| h.cpp_functions.get(&field.name))
                    .cloned();
                if let Some(reason) = cpp {
                    // FFI-9: a C++ declaration is not "undefined"; say why it cannot be called.
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "C function '{}' uses the C++ ABI ({reason}); Avocet calls only C functions.",
                            field.name
                        ),
                        field.span,
                        "wrap it in an 'extern \"C\"' function with C parameter types",
                    );
                } else if header_known {
                    let header_name = module.trim_start_matches(C_MODULE_PREFIX);
                    self.lowerer.emit_error(
                        ErrorCode::E4002,
                        format!(
                            "Undefined C function '{}' in header '{header_name}'.",
                            field.name
                        ),
                        field.span,
                        format!("'{header_name}' declares no function '{}'", field.name),
                    );
                }
                // Unresolved header or Python module: arguments are checked for internal
                // consistency only; the foreign result stays unchecked until Week 42/43
                // (libclang / `.pyi` stubs) projects real signatures.
                for arg in args {
                    lowered.push(self.check_expr(arg, None));
                }
                Ty::Error
            }
        };
        HirExpr {
            kind: HirExprKind::Call {
                callee: HirCallee::ImportedFunction {
                    module: module.to_string(),
                    name: field.name.clone(),
                    param_muts: {
                        param_muts.resize(lowered.len(), false);
                        param_muts
                    },
                },
                args: lowered,
            },
            ty: ret,
            span,
        }
    }

    /// Records the prototype a call uses. Every call of one C function must give each callback
    /// its user data in the same parameter, since one prototype is declared per function.
    fn record_foreign_use(&mut self, module: &str, used: avocet_ffi::CFnSig, span: ByteSpan) {
        let entry = self
            .lowerer
            .foreign_used
            .entry(module.to_string())
            .or_default();
        if let Some(previous) = entry.get(&used.name) {
            let differs = previous.params.iter().zip(&used.params).any(|(a, b)| {
                matches!((&a.ty, &b.ty), (CType::Fn(a), CType::Fn(b))
                    if a.user_data.is_some() && b.user_data.is_some() && a.user_data != b.user_data)
            });
            if differs {
                let name = used.name.clone();
                self.lowerer.emit_error(
                    ErrorCode::E4001,
                    format!(
                        "C function '{name}' passes a callback's user data in another parameter than at its other calls."
                    ),
                    span,
                    "use the same 'user_data' index at every call",
                );
                return;
            }
            // Keep the bindings of earlier calls that passed `none` here.
            let mut merged = used;
            for (b, a) in merged.params.iter_mut().zip(&previous.params) {
                if let (CType::Fn(b), CType::Fn(a)) = (&mut b.ty, &a.ty)
                    && b.user_data.is_none()
                {
                    b.user_data = a.user_data;
                    b.context = a.context;
                }
            }
            entry.insert(merged.name.clone(), merged);
        } else {
            entry.insert(used.name.clone(), used);
        }
    }

    /// FFI-7/FFI-8: checks the argument of the callback parameter `param` of `sig`. A function
    /// value (or `ffi.callback(f, ..)` written in the call) is a synchronous callback; an
    /// `ffi.Callback<F>` keeps its function until `release()`. `none` passes `NULL`. Returns
    /// the lowered argument and how the callback receives its user data.
    fn check_callback_arg(
        &mut self,
        module: &str,
        sig: &avocet_ffi::CFnSig,
        param: usize,
        callback: &avocet_ffi::CFnPtr,
        arg: &ast::Expr,
        index: usize,
    ) -> (HirExpr, Option<avocet_ffi::CallbackBinding>) {
        let fn_name = sig.name.clone();
        let mut explicit = None;
        let mut target = arg;
        if let Some((inner, user_data)) = self.inline_ffi_callback(arg) {
            target = inner;
            explicit = user_data;
        } else if let ast::ExprKind::Ident(only) = &arg.kind
            && let Some(local) = self.lookup_local(&only.name)
        {
            explicit = self.callback_user_data.get(&local.id).copied();
        }
        let binding = sig.callback_binding(param, explicit);
        let expected = binding
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|b| callback_fn_ty(module, callback, b.user_data));
        let expected = match expected {
            Ok(ty) => ty,
            Err(reason) => {
                self.lowerer.emit_error(
                    ErrorCode::E4001,
                    format!(
                        "Argument {} to C function '{fn_name}' cannot take an Avocet function: {reason}.",
                        index + 1
                    ),
                    arg.span,
                    format!("C callback type '{}'", callback.to_c_string()),
                );
                return (self.check_expr(target, None), None);
            }
        };
        if matches!(target.kind, ast::ExprKind::NoneLit) {
            let mut none = self.check_expr(target, None);
            none.ty = Ty::Optional(Box::new(expected));
            return (none, binding.ok());
        }
        let checked = self.check_expr(target, Some(&expected));
        let given = match &checked.ty {
            Ty::Named { name, args } if name == FFI_CALLBACK && args.len() == 1 => {
                Some(args[0].clone())
            }
            ty @ Ty::Fn { .. } => Some(ty.clone()),
            Ty::Error => None,
            other => {
                self.lowerer.emit_error(
                    ErrorCode::E4001,
                    format!(
                        "Argument {} to C function '{fn_name}' takes a function '{expected}', found '{other}'.",
                        index + 1
                    ),
                    checked.span,
                    format!("C callback type '{}'", callback.to_c_string()),
                );
                None
            }
        };
        if let Some(given) = given {
            self.expect_assignable(
                &expected,
                &given,
                checked.span,
                &format!("callback argument {} to C function '{fn_name}'", index + 1),
            );
        }
        (checked, binding.ok())
    }

    /// `ffi.callback(f)` or `ffi.callback(f, user_data: N)` written as a C call argument:
    /// `f` and the explicit user data index.
    fn inline_ffi_callback<'e>(
        &mut self,
        arg: &'e ast::Expr,
    ) -> Option<(&'e ast::Expr, Option<u32>)> {
        let ast::ExprKind::Call { callee, args, .. } = &arg.kind else {
            return None;
        };
        let ast::ExprKind::Field { base, field } = &callee.kind else {
            return None;
        };
        let (head, segments) = super::py::flatten_field_path(base)?;
        if field.name != "callback"
            || head.name != "ffi"
            || !segments.is_empty()
            || self.lookup_local("ffi").is_some()
        {
            return None;
        }
        let (f, rest) = args.split_first()?;
        Some((f, self.callback_user_data_arg(rest)))
    }

    /// The `user_data: N` argument of `ffi.callback`; anything else is `E4003`.
    fn callback_user_data_arg(&mut self, rest: &[ast::Expr]) -> Option<u32> {
        let mut found = None;
        for extra in rest {
            match &extra.kind {
                ast::ExprKind::NamedArg { name, value } if name.name == "user_data" => {
                    match &value.kind {
                        ast::ExprKind::IntLit(raw) if raw.parse::<u32>().is_ok() => {
                            found = raw.parse::<u32>().ok();
                        }
                        _ => self.lowerer.emit_error(
                            ErrorCode::E4001,
                            "'user_data' takes the index of a callback parameter as an integer literal.",
                            value.span,
                            "write 'user_data: 0'",
                        ),
                    }
                }
                _ => self.lowerer.emit_error(
                    ErrorCode::E4003,
                    "'ffi.callback' takes a function and an optional 'user_data: N'.",
                    extra.span,
                    "write 'ffi.callback(f)' or 'ffi.callback(f, user_data: 0)'",
                ),
            }
        }
        found
    }

    /// FFI-5: checks a list passed to the C pointer parameter `cty` and returns whether C may
    /// write through it, making the argument a `mut` argument. A pointer to a C scalar takes a
    /// list of exactly that element type; `void *` takes a list of any C scalar and plain
    /// `char *` a list of bytes. Any other pointer takes no list (`E4001`).
    fn check_c_list_arg(
        &mut self,
        module: &str,
        cty: &CType,
        elem: &Ty,
        span: ByteSpan,
        index: usize,
        fn_name: &str,
    ) -> bool {
        if elem.is_error() {
            return false;
        }
        let c_scalar = |t: &Ty| t.is_int() || matches!(t, Ty::Bool | Ty::F32 | Ty::F64);
        let CType::Ptr { pointee, is_const } = cty else {
            return false;
        };
        let (accepted, wanted) = match (cty.list_param(), pointee.as_ref()) {
            (Some((c_elem, _)), _) => {
                let want = project_c_type(module, c_elem, false);
                (*elem == want, format!("[{want}]"))
            }
            (None, CType::Void) => (c_scalar(elem), "a list of C scalars".to_string()),
            (None, CType::Char { signed: None }) => {
                (matches!(elem, Ty::I8 | Ty::U8), "[i8] or [u8]".to_string())
            }
            (None, _) => {
                self.lowerer.emit_error(
                    ErrorCode::E4001,
                    format!(
                        "Argument {} to C function '{fn_name}' cannot be a list: '{}' does not point to C scalars.",
                        index + 1,
                        cty.to_c_string()
                    ),
                    span,
                    "only pointers to C scalar elements take an Avocet list",
                );
                return false;
            }
        };
        if !accepted {
            self.lowerer.emit_error(
                ErrorCode::E4001,
                format!(
                    "Argument {} to C function '{fn_name}' ('{}') takes {wanted}, found '[{elem}]'.",
                    index + 1,
                    cty.to_c_string()
                ),
                span,
                format!("list elements must match the C element type exactly: {wanted}"),
            );
        }
        !is_const
    }

    /// Built-in FFI methods: `str.as_c_str()`, `ffi.View<T>.to_owned()` / `.len()`,
    /// and `ffi.PinGuard<T>.release()`. Returns `(params, ret, is_mut_self)`.
    pub(super) fn ffi_method_sig(recv: &Ty, method: &str) -> Option<(Vec<Ty>, Ty, bool)> {
        if let Some(sig) = super::py::py_method_sig(recv, method) {
            return Some(sig);
        }
        match (recv, method) {
            (Ty::Str, "as_c_str") => Some((Vec::new(), ffi_ty(FFI_CSTR, Vec::new()), false)),
            (Ty::Named { name, args }, "to_owned") if name == FFI_VIEW && args.len() == 1 => {
                Some((Vec::new(), args[0].clone(), false))
            }
            (Ty::Named { name, args }, "len") if name == FFI_VIEW && args.len() == 1 => {
                Some((Vec::new(), Ty::I64, false))
            }
            (Ty::Named { name, .. }, "release") if name == FFI_CALLBACK => {
                Some((Vec::new(), Ty::Unit, false))
            }
            (Ty::Named { name, .. }, "release") if name == FFI_PIN_GUARD => {
                Some((Vec::new(), Ty::Unit, false))
            }
            _ => None,
        }
    }

    /// Finishes a built-in FFI method call whose signature came from [`Self::ffi_method_sig`].
    pub(super) fn finish_ffi_method_call(
        &mut self,
        receiver: HirExpr,
        method: &ast::Ident,
        sig: (Vec<Ty>, Ty, bool),
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> HirExpr {
        let (params, ret, is_mut_self) = sig;
        if args.len() != params.len() {
            self.lowerer.emit_error(
                ErrorCode::E4003,
                format!(
                    "Method '{}' on '{}' expects {} argument(s), found {}.",
                    method.name,
                    receiver.ty,
                    params.len(),
                    args.len()
                ),
                span,
                format!("expected {} argument(s)", params.len()),
            );
        }
        let lowered: Vec<HirExpr> = args
            .iter()
            .enumerate()
            .map(|(i, a)| self.check_expr(a, params.get(i)))
            .collect();
        HirExpr {
            kind: HirExprKind::Call {
                callee: HirCallee::Method {
                    receiver: Box::new(receiver),
                    method: method.name.clone(),
                    trait_name: None,
                    is_mut_self,
                    param_muts: vec![false; lowered.len()],
                },
                args: lowered,
            },
            ty: ret,
            span,
        }
    }
}

impl BodyChecker<'_, '_> {
    fn ffi_error_expr(span: ByteSpan) -> HirExpr {
        HirExpr {
            kind: HirExprKind::Error,
            ty: Ty::Error,
            span,
        }
    }

    /// `alias.CONSTANT` on a `use c` import: an object-like `#define` or enumerator from the
    /// header becomes an integer literal (`sqlite.SQLITE_ROW` → `100`). Returns `None` for
    /// non-C modules.
    pub(super) fn try_check_foreign_member(
        &mut self,
        module: &str,
        field: &ast::Ident,
        span: ByteSpan,
    ) -> Option<HirExpr> {
        if !module.starts_with(C_MODULE_PREFIX) {
            return None;
        }
        let header = self.lowerer.foreign_headers.get(module);
        let Some(value) = header.and_then(|h| h.constant(&field.name)) else {
            if header.is_some() {
                let header_name = module.trim_start_matches(C_MODULE_PREFIX);
                self.lowerer.emit_error(
                    ErrorCode::E4002,
                    format!(
                        "Undefined C constant '{}' in header '{header_name}'.",
                        field.name
                    ),
                    field.span,
                    format!(
                        "'{header_name}' has no integer '#define' or enumerator '{}'",
                        field.name
                    ),
                );
            }
            return Some(Self::ffi_error_expr(span));
        };
        let ty = if i32::try_from(value).is_ok() {
            Ty::I32
        } else {
            Ty::I64
        };
        Some(HirExpr {
            kind: HirExprKind::IntLit(value.to_string()),
            ty,
            span,
        })
    }

    /// `p.field` where `p: ffi.Ptr<c:header.h.S>` and `S` has a known `c_layout`: lowers to the
    /// internal `ffi.read_field(p, offset)` load. Returns the base back (`Err`) when the
    /// receiver is not a C struct pointer.
    pub(super) fn ffi_struct_field(
        &mut self,
        base: HirExpr,
        field: &ast::Ident,
        span: ByteSpan,
    ) -> Result<HirExpr, Box<HirExpr>> {
        if is_nullable_ffi_ptr(&base.ty) {
            self.lowerer.emit_error(
                ErrorCode::E4001,
                format!(
                    "Cannot read field '{}' through nullable C pointer '{}'.",
                    field.name, base.ty
                ),
                base.span,
                "unwrap it first: 'let p = ptr ?? return ...'",
            );
            return Ok(Self::ffi_error_expr(span));
        }
        let target = match &base.ty {
            Ty::Named { name, args } if name == FFI_PTR && args.len() == 1 => match &args[0] {
                Ty::Named { name, .. } => name.clone(),
                _ => return Err(Box::new(base)),
            },
            _ => return Err(Box::new(base)),
        };
        let Some((module, sname)) = target.rsplit_once('.') else {
            return Err(Box::new(base));
        };
        if !module.starts_with(C_MODULE_PREFIX) {
            return Err(Box::new(base));
        }
        let Some(header) = self.lowerer.foreign_headers.get(module) else {
            return Err(Box::new(base));
        };
        let header_name = module.trim_start_matches(C_MODULE_PREFIX).to_string();
        let Some(layout) = header.struct_layout(sname).cloned() else {
            self.lowerer.emit_error(
                ErrorCode::E4008,
                format!(
                    "C type '{sname}' from '{header_name}' is opaque; its fields cannot be read."
                ),
                field.span,
                "only structs with a complete c_layout (no bitfields/unions) expose fields",
            );
            return Ok(Self::ffi_error_expr(span));
        };
        let Some(cfield) = layout.field(&field.name).cloned() else {
            let names: Vec<&str> = layout.fields.iter().map(|f| f.name.as_str()).collect();
            self.lowerer.emit_error(
                ErrorCode::E4008,
                format!("Unknown field '{}' on C struct '{sname}'.", field.name),
                field.span,
                format!("fields: {}", names.join(", ")),
            );
            return Ok(Self::ffi_error_expr(span));
        };
        let ty = match &cfield.ty {
            CType::Array { .. } | CType::Named(_) | CType::Unknown(_) | CType::Void => {
                self.lowerer.emit_error(
                    ErrorCode::E4001,
                    format!(
                        "Field '{}' of C struct '{sname}' has aggregate type '{}', which cannot be read by value yet.",
                        field.name,
                        cfield.ty.to_c_string()
                    ),
                    field.span,
                    "read scalar or pointer fields; embedded arrays/structs are not projected",
                );
                return Ok(Self::ffi_error_expr(span));
            }
            // Pointer fields may hold NULL: project like C returns (`ffi.Ptr<T>?`).
            other => project_c_type(module, other, true),
        };
        let offset = HirExpr {
            kind: HirExprKind::IntLit(cfield.offset.to_string()),
            ty: Ty::I64,
            span: field.span,
        };
        Ok(HirExpr {
            kind: HirExprKind::Call {
                callee: HirCallee::ImportedFunction {
                    module: FFI_BUILTIN_MODULE.to_string(),
                    name: "read_field".to_string(),
                    param_muts: vec![false, false],
                },
                args: vec![base, offset],
            },
            ty,
            span,
        })
    }
}
