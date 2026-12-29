//! `std.fs`, `std.path`, `std.time`, `std.env`, `std.io` and `std.process` built-in modules.
//!
//! The functions are called as `std.fs.read_text(p)` or through a `use std.fs` alias
//! (`fs.read_text(p)`) and lower to `HirCallee::ImportedFunction { module: "std.fs", .. }`,
//! which the code generators map to `avocet_rt::sys` entry points.
//!
//! - Fallible file operations return `Result<T, str>`. The error text starts with a stable
//!   kind (`NotFound: `, `PermissionDenied: `, `AlreadyExists: `, ...) followed by the path and
//!   the operating-system message.
//! - Paths use `/` on every platform. `std.path` is lexical: it never touches the disk.
//! - `std.time.Duration` (signed nanoseconds) and `std.time.Instant` (monotonic nanoseconds)
//!   are 64-bit scalars like `std.arena.Id`: no allocation and no reference counting. Durations
//!   support `+`, `-`, `==` and ordering; instants support `==` and ordering.

use avocet_diag::{ByteSpan, ErrorCode};
use avocet_parser as ast;

use super::BodyChecker;
use super::core_methods::{B, edit_distance};
use crate::hir::{HirCallee, HirExpr, HirExprKind, HirStruct, HirStructField, StructId};
use crate::ty::Ty;

pub(crate) const DURATION: &str = "std.time.Duration";
pub(crate) const INSTANT: &str = "std.time.Instant";
pub(super) const IO_ERROR: &str = "std.io.IoError";
pub(crate) const URL: &str = "std.url.Url";
pub(super) const PROCESS_OUTPUT: &str = "std.process.ProcessOutput";

pub(super) fn url_struct() -> HirStruct {
    HirStruct {
        id: StructId(0),
        is_pub: true,
        name: URL.into(),
        generic_params: Vec::new(),
        fields: [
            ("scheme", Ty::Str),
            ("host", opt(Ty::Str)),
            ("port", opt(Ty::I64)),
            ("path", Ty::Str),
            ("query", opt(Ty::Str)),
            ("fragment", opt(Ty::Str)),
        ]
        .into_iter()
        .map(|(name, ty)| HirStructField {
            name: name.into(),
            ty,
            is_pub: true,
            default: None,
            span: ByteSpan::default(),
        })
        .collect(),
        invariants: Vec::new(),
        span: ByteSpan::default(),
    }
}

pub(super) fn process_output_ty() -> Ty {
    Ty::Named {
        name: PROCESS_OUTPUT.into(),
        args: Vec::new(),
    }
}

pub(super) fn process_output_struct() -> HirStruct {
    let bytes = || Ty::List(Box::new(Ty::U8));
    HirStruct {
        id: StructId(0),
        is_pub: true,
        name: PROCESS_OUTPUT.into(),
        generic_params: Vec::new(),
        fields: [
            ("exit_code", Ty::I64),
            ("signal", Ty::I64),
            ("stdout", bytes()),
            ("stderr", bytes()),
        ]
        .into_iter()
        .map(|(name, ty)| HirStructField {
            name: name.into(),
            ty,
            is_pub: true,
            default: None,
            span: ByteSpan::default(),
        })
        .collect(),
        invariants: Vec::new(),
        span: ByteSpan::default(),
    }
}

pub(super) fn io_error_struct() -> HirStruct {
    HirStruct {
        id: StructId(0),
        is_pub: true,
        name: IO_ERROR.into(),
        generic_params: Vec::new(),
        fields: vec![HirStructField {
            name: "message".into(),
            ty: Ty::Str,
            is_pub: true,
            default: None,
            span: ByteSpan::default(),
        }],
        invariants: Vec::new(),
        span: ByteSpan::default(),
    }
}

pub(super) fn io_error_ty() -> Ty {
    Ty::Named {
        name: IO_ERROR.into(),
        args: Vec::new(),
    }
}

/// Built-in modules handled here.
const MODULES: &[&str] = &[
    "std.fs",
    "std.url",
    "std.mime",
    "std.json",
    "std.net",
    "std.http",
    "std.db",
    "std.tensor",
    "std.path",
    "std.time",
    "std.env",
    "std.io",
    "std.process",
];

pub(crate) fn duration_ty() -> Ty {
    Ty::Named {
        name: DURATION.into(),
        args: Vec::new(),
    }
}

pub(crate) fn instant_ty() -> Ty {
    Ty::Named {
        name: INSTANT.into(),
        args: Vec::new(),
    }
}

/// `std.time.Duration` or `std.time.Instant`.
pub(crate) fn is_time_scalar(ty: &Ty) -> bool {
    matches!(ty, Ty::Named { name, .. } if name == DURATION || name == INSTANT)
}

fn io(ok: Ty) -> Ty {
    Ty::Result {
        ok: Box::new(ok),
        err: Box::new(Ty::Str),
    }
}

fn opt(t: Ty) -> Ty {
    Ty::Optional(Box::new(t))
}

fn strs() -> Ty {
    Ty::List(Box::new(Ty::Str))
}

/// Function names per module, in documentation order.
/// The functions that `stdlib/std` declares `async`; a call needs `await` (`E4029`).
fn is_async(module: &str, name: &str) -> bool {
    matches!(
        (module, name),
        ("std.fs", "read_text_async" | "write_text_async")
            | (
                "std.http",
                "get_text"
                    | "get_json"
                    | "request"
                    | "request_with_options"
                    | "accept"
                    | "request_bytes"
                    | "request_bytes_with_options"
            )
            | (
                "std.net",
                "connect" | "connect_tls" | "accept" | "read" | "write"
            )
            | ("std.process", "run")
    )
}

fn functions(module: &str) -> &'static [&'static str] {
    match module {
        "std.net" => &[
            "connect",
            "connect_tls",
            "listen",
            "listen_tls",
            "accept",
            "address",
            "read",
            "write",
        ],
        "std.http" => &[
            "get_text",
            "get_json",
            "request",
            "request_with_options",
            "listen",
            "listen_tls",
            "accept",
            "address",
            "method",
            "target",
            "body",
            "protocol",
            "respond",
            "respond_with_content_type",
            "request_bytes",
            "request_bytes_with_options",
            "body_bytes",
            "headers",
            "respond_bytes",
        ],
        "std.db" => &["sqlite", "postgres"],
        "std.url" => &["parse"],
        "std.mime" => &["from_extension"],
        "std.fs" => &[
            "read_bytes",
            "write_bytes",
            "read_text",
            "read_text_async",
            "read_lines",
            "write_text",
            "write_text_async",
            "write_new",
            "append_text",
            "exists",
            "is_file",
            "is_dir",
            "create_dir",
            "list_dir",
            "file_size",
            "modified_ms",
            "copy",
            "rename",
            "rename_new",
            "remove_file",
            "remove_dir",
            "remove_dir_all",
            "temp_dir",
            "current_dir",
        ],
        "std.path" => &[
            "join",
            "parent",
            "file_name",
            "stem",
            "extension",
            "with_extension",
            "is_absolute",
            "normalize",
            "components",
            "to_native",
            "separator",
        ],
        "std.time" => &[
            "now", "unix_ms", "sleep", "sec", "ms", "us", "ns", "secs_f64",
        ],
        "std.env" => &["args", "var"],
        "std.io" => &["print", "println", "eprint", "eprintln", "read_line"],
        "std.process" => &["exit", "run"],
        _ => &[],
    }
}

/// Parameter and result types of a built-in module function.
pub(crate) fn signature(module: &str, name: &str) -> Option<(Vec<Ty>, Ty)> {
    let s = || Ty::Str;
    let named = |name: &str| Ty::Named {
        name: name.into(),
        args: vec![],
    };
    let stream = || named("std.net.Stream");
    let listener = || named("std.net.Listener");
    let server = || named("std.http.Server");
    let request = || named("std.http.Request");
    let net_bytes = || Ty::List(Box::new(Ty::I64));
    let bytes = || Ty::List(Box::new(Ty::U8));
    let headers = || Ty::List(Box::new(Ty::Tuple(vec![s(), s()])));
    let binary_response = || io(Ty::Tuple(vec![Ty::I64, headers(), bytes()]));
    Some(match (module, name) {
        ("std.db", "sqlite" | "postgres") => (vec![s(), Ty::I64], io(named("std.db.Pool"))),
        ("std.net", "connect") => (vec![s()], io(stream())),
        ("std.net", "connect_tls") => (vec![s(), s(), s()], io(stream())),
        ("std.net", "listen") => (vec![s()], io(listener())),
        ("std.net", "listen_tls") => (vec![s(), s(), s()], io(listener())),
        ("std.net", "accept") => (vec![listener()], io(stream())),
        ("std.net", "address") => (vec![listener()], io(s())),
        ("std.net", "read") => (vec![stream(), Ty::I64], io(net_bytes())),
        ("std.net", "write") => (vec![stream(), net_bytes()], io(Ty::Unit)),
        ("std.http", "get_text") => (vec![s()], io(s())),
        ("std.http", "request") => (vec![s(), s(), s()], io(Ty::Tuple(vec![Ty::I64, s()]))),
        ("std.http", "request_with_options") => (
            vec![s(), s(), s(), s(), Ty::Bool],
            io(Ty::Tuple(vec![Ty::I64, s()])),
        ),
        ("std.http", "request_bytes") => (vec![s(), s(), headers(), bytes()], binary_response()),
        ("std.http", "request_bytes_with_options") => (
            vec![s(), s(), headers(), bytes(), s(), Ty::Bool],
            binary_response(),
        ),
        ("std.http", "body_bytes") => (vec![request()], bytes()),
        ("std.http", "body") => (vec![request()], io(s())),
        ("std.http", "headers") => (vec![request()], io(headers())),
        ("std.http", "respond_bytes") => {
            (vec![request(), Ty::I64, headers(), bytes()], io(Ty::Unit))
        }
        ("std.http", "listen") => (vec![s()], io(server())),
        ("std.http", "listen_tls") => (vec![s(), s(), s()], io(server())),
        ("std.http", "accept") => (vec![server()], io(request())),
        ("std.http", "address") => (vec![server()], io(s())),
        ("std.http", "method" | "target" | "protocol") => (vec![request()], s()),
        ("std.http", "respond") => (vec![request(), Ty::I64, s()], io(Ty::Unit)),
        ("std.http", "respond_with_content_type") => {
            (vec![request(), Ty::I64, s(), s()], io(Ty::Unit))
        }
        ("std.url", "parse") => (vec![s()], io(named(URL))),
        ("std.mime", "from_extension") => (vec![s()], opt(s())),
        ("std.fs", "read_bytes") => (vec![s()], io(bytes())),
        ("std.fs", "write_bytes") => (vec![s(), bytes()], io(Ty::Unit)),
        ("std.fs", "read_text" | "read_text_async") => (vec![s()], io(s())),
        ("std.fs", "read_lines") | ("std.fs", "list_dir") => (vec![s()], io(strs())),
        ("std.fs", "write_text")
        | ("std.fs", "write_text_async")
        | ("std.fs", "write_new")
        | ("std.fs", "append_text")
        | ("std.fs", "rename")
        | ("std.fs", "rename_new") => (vec![s(), s()], io(Ty::Unit)),
        ("std.fs", "exists") | ("std.fs", "is_file") | ("std.fs", "is_dir") => {
            (vec![s()], Ty::Bool)
        }
        ("std.fs", "create_dir")
        | ("std.fs", "remove_file")
        | ("std.fs", "remove_dir")
        | ("std.fs", "remove_dir_all") => (vec![s()], io(Ty::Unit)),
        ("std.fs", "file_size") | ("std.fs", "modified_ms") => (vec![s()], io(Ty::I64)),
        ("std.fs", "copy") => (vec![s(), s()], io(Ty::I64)),
        ("std.fs", "temp_dir") => (vec![], s()),
        ("std.fs", "current_dir") => (vec![], io(s())),
        ("std.path", "join") | ("std.path", "with_extension") => (vec![s(), s()], s()),
        ("std.path", "parent")
        | ("std.path", "file_name")
        | ("std.path", "stem")
        | ("std.path", "extension") => (vec![s()], opt(s())),
        ("std.path", "is_absolute") => (vec![s()], Ty::Bool),
        ("std.path", "normalize") | ("std.path", "to_native") => (vec![s()], s()),
        ("std.path", "components") => (vec![s()], strs()),
        ("std.path", "separator") => (vec![], s()),
        ("std.time", "now") => (vec![], instant_ty()),
        ("std.time", "unix_ms") => (vec![], Ty::I64),
        ("std.time", "sleep") => (vec![duration_ty()], Ty::Unit),
        ("std.time", "sec") | ("std.time", "ms") | ("std.time", "us") | ("std.time", "ns") => {
            (vec![Ty::I64], duration_ty())
        }
        ("std.time", "secs_f64") => (vec![Ty::F64], duration_ty()),
        ("std.env", "args") => (vec![], strs()),
        ("std.env", "var") => (vec![s()], opt(s())),
        ("std.io", "eprint") | ("std.io", "eprintln") => (vec![s()], Ty::Unit),
        ("std.io", "read_line") => (
            vec![],
            Ty::Result {
                ok: Box::new(opt(s())),
                err: Box::new(io_error_ty()),
            },
        ),
        ("std.process", "exit") => (vec![Ty::I64], Ty::Unit),
        ("std.process", "run") => (
            vec![
                s(),
                strs(),
                opt(Ty::List(Box::new(Ty::U8))),
                Ty::I64,
                Ty::I64,
            ],
            io(process_output_ty()),
        ),
        _ => return None,
    })
}

/// Methods on `Duration` / `Instant` and their signatures.
fn time_method(recv: &str, name: &str) -> Option<(Vec<Ty>, Ty)> {
    Some(match (recv, name) {
        (DURATION, "as_nanos" | "as_micros" | "as_millis" | "as_secs") => (vec![], Ty::I64),
        (DURATION, "as_secs_f64") => (vec![], Ty::F64),
        (DURATION, "mul" | "div") => (vec![Ty::I64], duration_ty()),
        (DURATION, "abs") => (vec![], duration_ty()),
        (DURATION, "to_str") => (vec![], Ty::Str),
        (INSTANT, "elapsed") => (vec![], duration_ty()),
        (INSTANT, "since") => (vec![instant_ty()], duration_ty()),
        (INSTANT, "plus") => (vec![duration_ty()], instant_ty()),
        _ => return None,
    })
}

const DURATION_METHODS: &[&str] = &[
    "as_nanos",
    "as_micros",
    "as_millis",
    "as_secs",
    "as_secs_f64",
    "mul",
    "div",
    "abs",
    "to_str",
];
const INSTANT_METHODS: &[&str] = &["elapsed", "since", "plus"];

fn nearest(name: &str, available: &[&str]) -> Option<String> {
    available
        .iter()
        .map(|m| (edit_distance(name, m), *m))
        .filter(|(d, m)| *d <= 2 && *d < m.len())
        .min_by_key(|(d, _)| *d)
        .map(|(_, m)| m.to_string())
}

impl BodyChecker<'_, '_> {
    #[allow(clippy::result_large_err)]
    pub(super) fn check_db_method(
        &mut self,
        recv: HirExpr,
        method: &ast::Ident,
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> Result<HirExpr, HirExpr> {
        let receiver = recv.ty.named_type_name().unwrap();
        if receiver == "std.db.Transaction" && method.name == "insert" {
            return Ok(self.check_db_insert(recv, method, args, span));
        }
        let handle = |name: &str| Ty::Named {
            name: name.into(),
            args: vec![],
        };
        let fields = || Ty::List(Box::new(opt(Ty::Str)));
        let query = || (vec![Ty::Str, fields()], io(Ty::List(Box::new(fields()))));
        let (symbol, params, ret) = match (receiver, method.name.as_str()) {
            ("std.db.Pool", "acquire") => ("acquire", vec![], io(handle("std.db.Connection"))),
            ("std.db.Connection", "release") => ("release", vec![], Ty::Unit),
            ("std.db.Connection", "begin") => ("begin", vec![], io(handle("std.db.Transaction"))),
            ("std.db.Connection", "query") => {
                let (params, ret) = query();
                ("conn_query", params, ret)
            }
            ("std.db.Transaction", "query") => {
                let (params, ret) = query();
                ("tx_query", params, ret)
            }
            ("std.db.Transaction", "commit") => ("commit", vec![], io(Ty::Unit)),
            ("std.db.Transaction", "rollback") => ("rollback", vec![], io(Ty::Unit)),
            _ if !self.declared_methods(&recv.ty, &method.name).is_empty() => return Err(recv),
            _ => {
                self.lowerer.emit_error(
                    ErrorCode::E4008,
                    format!("Unknown method '{}' on '{receiver}'.", method.name),
                    method.span,
                    "check the methods supported by this database handle",
                );
                for arg in args {
                    self.check_expr(arg, None);
                }
                return Ok(HirExpr {
                    kind: HirExprKind::Error,
                    ty: Ty::Error,
                    span,
                });
            }
        };
        let mut lowered = vec![recv];
        lowered.extend(self.check_args(method, args, &params));
        Ok(self.db_runtime_call(symbol, lowered, ret, span))
    }

    fn db_runtime_call(
        &self,
        symbol: &str,
        lowered: Vec<HirExpr>,
        ret: Ty,
        span: ByteSpan,
    ) -> HirExpr {
        HirExpr {
            kind: HirExprKind::Call {
                callee: HirCallee::ImportedFunction {
                    module: "std.db".into(),
                    name: symbol.into(),
                    param_muts: vec![false; lowered.len()],
                },
                args: lowered,
            },
            ty: ret,
            span,
        }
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
        self.db_runtime_call(
            "insert",
            vec![recv, table, list(columns, Ty::Str), list(values, nullable)],
            io(Ty::I64),
            span,
        )
    }

    /// The built-in module (`std.fs`, `std.path`, `std.time`) that `base` names, if any:
    /// `std.fs` itself, or a `use std.fs [as alias]` alias that no local shadows.
    fn std_sys_module(&self, base: &ast::Expr) -> Option<&'static str> {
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
        MODULES.iter().copied().find(|m| *m == path)
    }

    fn report_unknown_function(&mut self, module: &str, field: &ast::Ident) {
        let available = functions(module);
        let hint = match nearest(&field.name, available) {
            Some(n) => format!("did you mean '{module}.{n}'?"),
            None => format!("available: {}", available.join(", ")),
        };
        self.lowerer.emit_error(
            ErrorCode::E4002,
            format!("Unknown function '{}' in module '{module}'.", field.name),
            field.span,
            hint,
        );
    }

    /// A function of a built-in module that is not called, such as `std.path.normalize`: a
    /// closure that calls it. `None` when `base` is not one of these modules.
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
        let (params, ret) = if self.is_std_math_expr(base) && field.name == "sqrt" {
            let float = expected(0).filter(|ty| ty.is_float()).unwrap_or(&Ty::F64);
            (vec![float.clone()], float.clone())
        } else {
            let module = self.std_sys_module(base)?;
            if is_async(module, &field.name) {
                self.report_async_value(&format!("{module}.{}", field.name), span);
                return Some(error);
            }
            if module == "std.io" && matches!(field.name.as_str(), "print" | "println") {
                (vec![expected(0).cloned().unwrap_or(Ty::Str)], Ty::Unit)
            } else if let Some(signature) = signature(module, &field.name) {
                signature
            } else {
                if functions(module).is_empty() || functions(module).contains(&&*field.name) {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "'{module}.{}' has no single type, so it is not a function value.",
                            field.name
                        ),
                        span,
                        "write a closure that calls it",
                    );
                } else {
                    self.report_unknown_function(module, field);
                }
                return Some(error);
            }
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

    /// Type-checks `std.fs.f(..)` / `fs.f(..)` (and `std.path`, `std.time`). `None` when `base`
    /// is not one of these modules.
    pub(super) fn try_check_std_sys_call(
        &mut self,
        base: &ast::Expr,
        field: &ast::Ident,
        type_args: &[Ty],
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> Option<HirExpr> {
        let module = self.std_sys_module(base)?;
        if is_async(module, &field.name) {
            self.async_callee = Some(format!("{module}.{}", field.name));
        }
        if module == "std.tensor" {
            return Some(self.check_tensor_constructor(field, type_args, args, span));
        }
        if module == "std.json" || module == "std.http" && field.name == "get_json" {
            return Some(self.check_json_call(module, field, type_args, args, span));
        }
        if module == "std.io" && matches!(field.name.as_str(), "print" | "println") {
            return Some(self.check_print_call(&field.name, args, span));
        }
        let Some((params, ret)) = signature(module, &field.name) else {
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
        if args.len() != params.len() {
            self.lowerer.emit_error(
                ErrorCode::E4003,
                format!(
                    "Function '{module}.{}' expects {} argument(s), found {}.",
                    field.name,
                    params.len(),
                    args.len()
                ),
                field.span,
                format!("expected {} argument(s)", params.len()),
            );
        }
        if module == "std.url" && field.name == "parse" {
            self.lowerer.uses_url = true;
        }
        if module == "std.io" && field.name == "read_line" {
            self.lowerer.uses_io_error = true;
        }
        if module == "std.process" && field.name == "run" {
            self.lowerer.uses_process_output = true;
        }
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
        Some(HirExpr {
            kind: HirExprKind::Call {
                callee: HirCallee::ImportedFunction {
                    module: module.into(),
                    name: field.name.clone(),
                    param_muts: vec![false; lowered.len()],
                },
                args: lowered,
            },
            ty: ret,
            span,
        })
    }

    /// `d.as_millis()`, `t.elapsed()`, ... on `Duration` / `Instant` receivers.
    #[allow(clippy::result_large_err)]
    pub(super) fn check_time_method(
        &mut self,
        recv: HirExpr,
        method: &ast::Ident,
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> Result<HirExpr, HirExpr> {
        let recv_name = match &recv.ty {
            Ty::Named { name, .. } if name == DURATION => DURATION,
            _ => INSTANT,
        };
        let b = B { span };
        let Some((params, ret)) = time_method(recv_name, &method.name) else {
            if !self.declared_methods(&recv.ty, &method.name).is_empty() {
                return Err(recv);
            }
            let available = if recv_name == DURATION {
                DURATION_METHODS
            } else {
                INSTANT_METHODS
            };
            let hint = match nearest(&method.name, available) {
                Some(n) => format!("did you mean '{n}'?"),
                None => format!("available methods: {}", available.join(", ")),
            };
            self.lowerer.emit_error(
                ErrorCode::E4008,
                format!("Unknown method '{}' on '{recv_name}'.", method.name),
                method.span,
                hint,
            );
            for a in args {
                self.check_expr(a, None);
            }
            return Ok(b.method(recv, &method.name, Vec::new(), Ty::Error));
        };
        let lowered = self.check_args(method, args, &params);
        Ok(b.method(recv, &method.name, lowered, ret))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_respond_with_content_type_signature() {
        let request = Ty::Named {
            name: "std.http.Request".into(),
            args: vec![],
        };

        let (params, ret) = signature("std.http", "respond_with_content_type")
            .expect("missing HTTP function signature");

        assert_eq!(params, vec![request, Ty::I64, Ty::Str, Ty::Str,]);

        assert_eq!(
            ret,
            Ty::Result {
                ok: Box::new(Ty::Unit),
                err: Box::new(Ty::Str),
            }
        );

        assert!(functions("std.http").contains(&"respond_with_content_type"));
    }

    /// The table and the declarations in `stdlib/std` name the same async functions.
    #[test]
    fn async_functions_match_the_declarations() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../stdlib/std");
        let mut declared = 0;
        for module in MODULES {
            let path = format!("{dir}/{}.avo", module.trim_start_matches("std."));
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for line in text.lines() {
                let Some((head, tail)) = line.split_once("fn ") else {
                    continue;
                };
                if !head.starts_with("pub extern") {
                    continue;
                }
                let name = tail.split(['(', '<']).next().unwrap();
                let declared_async = head.contains("async");
                assert_eq!(is_async(module, name), declared_async, "{module}.{name}");
                declared += usize::from(declared_async);
            }
        }
        assert_eq!(declared, 15);
    }

    #[test]
    fn http_respond_backward_compatibility() {
        let (params, ret) =
            signature("std.http", "respond").expect("missing existing HTTP respond signature");

        assert_eq!(
            params,
            vec![
                Ty::Named {
                    name: "std.http.Request".into(),
                    args: vec![],
                },
                Ty::I64,
                Ty::Str,
            ]
        );

        assert_eq!(ret, io(Ty::Unit));
    }
}
