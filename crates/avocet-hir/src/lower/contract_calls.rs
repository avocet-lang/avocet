//! `E4030`: which calls `requires` and `ensures` clauses may contain (RFC-0030).
//!
//! The check runs on lowered HIR, after every body of the module: a function's body, contracts
//! and declaration decide whether a clause may call it, and importers read that decision from
//! [`FnSig::contract_blocker`]. A built-in operation is rejected unless one of the two lists
//! below names it.

use super::*;
use crate::hir::{ContractBlocker, HirStringPart, TRAIT_CLAUSE_FN, source_method_name};

/// Built-in operations whose result depends only on their arguments, by public name.
pub const PURE_BUILTINS: &[&str] = &[
    "Range.enumerate",
    "[T].all",
    "[T].any",
    "[T].concat",
    "[T].contains",
    "[T].count",
    "[T].enumerate",
    "[T].filter",
    "[T].find",
    "[T].first",
    "[T].fold",
    "[T].get",
    "[T].index_of",
    "[T].is_empty",
    "[T].join",
    "[T].last",
    "[T].len",
    "[T].map",
    "[T].max",
    "[T].min",
    "[T].reversed",
    "[T].slice",
    "[T].sort_by",
    "[T].sorted",
    "[T].sum",
    "number.abs",
    "number.clamp",
    "number.max",
    "number.min",
    "number.sqrt",
    "number.to_fixed",
    "number.to_str",
    "std.arena.Pool.contains",
    "std.arena.Pool.get",
    "std.arena.Pool.is_empty",
    "std.arena.Pool.len",
    "std.json.decode",
    "std.json.encode",
    "std.math.sqrt",
    "std.mime.from_extension",
    "std.path.components",
    "std.path.extension",
    "std.path.file_name",
    "std.path.is_absolute",
    "std.path.join",
    "std.path.normalize",
    "std.path.parent",
    "std.path.separator",
    "std.path.stem",
    "std.path.to_native",
    "std.path.with_extension",
    "std.time.Duration.abs",
    "std.time.Duration.as_micros",
    "std.time.Duration.as_millis",
    "std.time.Duration.as_nanos",
    "std.time.Duration.as_secs",
    "std.time.Duration.as_secs_f64",
    "std.time.Duration.div",
    "std.time.Duration.mul",
    "std.time.Duration.to_str",
    "std.time.Instant.plus",
    "std.time.Instant.since",
    "std.time.ms",
    "std.time.ns",
    "std.time.sec",
    "std.time.secs_f64",
    "std.time.us",
    "std.url.parse",
    "str.chars",
    "str.compare",
    "str.contains",
    "str.ends_with",
    "str.find",
    "str.is_empty",
    "str.len",
    "str.lines",
    "str.pad_left",
    "str.pad_right",
    "str.parse_float",
    "str.parse_int",
    "str.repeat",
    "str.replace",
    "str.slice",
    "str.split",
    "str.starts_with",
    "str.to_lower",
    "str.to_upper",
    "str.trim",
    "str.trim_end",
    "str.trim_start",
    "{K: V}.contains",
    "{K: V}.enumerate",
    "{K: V}.get",
    "{K: V}.keys",
];

/// Built-in methods that change only their receiver, which must be a local variable.
pub const LOCAL_MUTATION_BUILTINS: &[&str] = &[
    "[T].clear",
    "[T].insert",
    "[T].pop",
    "[T].push",
    "[T].remove",
    "std.arena.Pool.clear",
    "std.arena.Pool.insert",
    "std.arena.Pool.remove",
    "std.arena.Pool.set",
    "{K: V}.remove",
];

/// Names that method expansions in `core_methods` use for the operations listed above, and
/// `clone`, which the specification does not define.
const PURE_INTERNAL: &[&str] = &[
    "[T].__concat",
    "[T].__join",
    "[T].__reversed",
    "[T].__slice",
    "[T].__sorted_f64",
    "[T].__sorted_i64",
    "[T].__sorted_str",
    "[T].__sorted_u64",
    "[T].clone",
    "number.__fmt",
    "number.__to_fixed",
    "str.__find",
    "str.__fmt",
    "str.__is_float",
    "str.__is_int",
    "str.__to_float",
    "str.__to_int",
    "str.clone",
];
const LOCAL_MUTATION_INTERNAL: &[&str] = &[
    "[T].__insert",
    "[T].__list_move",
    "[T].__pop",
    "[T].__remove",
];

/// The name of the type that `ty` has in the lists above, for built-in types.
fn builtin_owner(ty: &Ty) -> &str {
    match ty {
        Ty::Str => "str",
        Ty::List(_) => "[T]",
        Ty::Map { .. } => "{K: V}",
        Ty::Named { name, .. } => name,
        _ => "number",
    }
}

/// Whether the result of the built-in `method` of `receiver` depends only on its arguments.
pub(crate) fn is_pure_builtin(receiver: &Ty, method: &str) -> bool {
    let api = format!("{}.{method}", builtin_owner(receiver));
    PURE_BUILTINS.contains(&api.as_str()) || PURE_INTERNAL.contains(&api.as_str())
}

/// Whether the built-in `method` of `receiver` changes the receiver and nothing else.
pub(crate) fn changes_only_receiver(receiver: &Ty, method: &str) -> bool {
    let api = format!("{}.{method}", builtin_owner(receiver));
    LOCAL_MUTATION_BUILTINS.contains(&api.as_str())
        || LOCAL_MUTATION_INTERNAL.contains(&api.as_str())
}

const DEFAULT_VALUE: &str = "A default value used here cannot be evaluated in a contract clause.";
const PURE_ONLY: &str = "contract clauses can only call functions without side effects";

/// Something a contract clause may not do.
struct Violation {
    span: ByteSpan,
    /// The report when a clause does it, and the label of its location.
    message: String,
    label: &'static str,
    /// The label of its location when a function that a clause calls does it.
    cause: String,
    /// Where the called function does it.
    origin: Option<DiagnosticSpan>,
}

/// The blockers of this module's functions and methods.
#[derive(Default)]
struct Judged {
    functions: Vec<(String, Option<ContractBlocker>)>,
    /// By type, trait and name.
    methods: HashMap<(String, Option<String>, String), Option<ContractBlocker>>,
}

impl Lowerer<'_> {
    /// Decides for every function whether a contract clause may call it, then reports the calls
    /// in this module's clauses that are not allowed.
    ///
    /// `trait_methods` are the methods of traits, without bodies, and the type parameters of
    /// each trait. The clauses that an implementation inherits are reported there only.
    pub(super) fn check_contract_calls(
        &mut self,
        functions: &mut [HirFn],
        impls: &mut [HirImpl],
        trait_methods: &[(HirFn, Vec<String>)],
    ) {
        // The functions of inherited clauses, on which the methods that inherit them depend.
        for f in functions.iter() {
            if f.sig.name.contains(TRAIT_CLAUSE_FN) {
                self.fn_sigs[f.sig.id.0].contract_blocker = self.contract_blocker(f, &[]);
            }
        }
        let mut judged = Judged::default();
        for f in functions.iter_mut() {
            f.sig.contract_blocker = self.contract_blocker(f, &[]);
            judged
                .functions
                .push((f.sig.name.clone(), f.sig.contract_blocker.clone()));
        }
        for imp in impls.iter_mut() {
            for m in &mut imp.methods {
                m.sig.contract_blocker = self.contract_blocker(m, &imp.generic_params);
                if let Some(ty) = imp.target_type.named_type_name() {
                    judged
                        .methods
                        .entry((ty.to_string(), imp.trait_name.clone(), m.sig.name.clone()))
                        .or_insert_with(|| m.sig.contract_blocker.clone());
                }
            }
        }

        let mut diagnostics = Vec::new();
        let methods = impls.iter().flat_map(|imp| {
            imp.methods
                .iter()
                .map(|m| (m, imp.generic_params.as_slice()))
        });
        let functions = functions.iter().map(|f| (f, [].as_slice()));
        let trait_methods = trait_methods
            .iter()
            .map(|(m, generics)| (m, generics.as_slice()));
        for (f, generics) in functions.chain(methods).chain(trait_methods) {
            for clause in f.contracts.iter().filter(|c| c.inherited.is_none()) {
                let mut walk = Walk::new(self, f, generics);
                walk.clause = Some(&judged);
                walk.site = clause.condition.span;
                walk.expr(&clause.condition);
                let mut seen = HashSet::new();
                for v in walk.found {
                    if seen.insert(v.span) {
                        diagnostics.push(self.contract_call_diagnostic(v));
                    }
                }
            }
        }
        self.diagnostics.extend(diagnostics);
    }

    fn contract_call_diagnostic(&self, v: Violation) -> Diagnostic {
        let mut diagnostic = Diagnostic::builder(ErrorCode::E4030, v.message).with_span(
            self.source
                .diagnostic_span(v.span, SpanRole::Primary, Some(v.label.into()), true),
        );
        if let Some(origin) = v.origin {
            diagnostic = diagnostic.with_span(origin);
        }
        diagnostic.build()
    }

    /// Why a contract clause cannot call `f`, or `None` when it can.
    fn contract_blocker(&self, f: &HirFn, impl_generics: &[String]) -> Option<ContractBlocker> {
        let block = |span: ByteSpan, label: String| {
            Some(ContractBlocker {
                origin: Some(self.source.diagnostic_span(
                    span,
                    SpanRole::Secondary,
                    Some(label.clone()),
                    true,
                )),
                label,
            })
        };
        if f.sig.is_async {
            return block(f.sig.span, format!("'{}' is async", f.sig.name));
        }
        if let Some(p) = f.sig.params.iter().find(|p| p.is_mut) {
            return block(p.span, format!("'{}' is a mutable parameter", p.name));
        }
        let mut walk = Walk::new(self, f, impl_generics);
        for clause in &f.contracts {
            if clause.inherited.is_some() {
                if let Some(blocker) = self.inherited_blocker(&clause.condition) {
                    return Some(blocker);
                }
                continue;
            }
            walk.expr(&clause.condition);
        }
        walk.block(&f.body);
        let first = walk.found.into_iter().next()?;
        block(first.span, first.cause)
    }

    /// The blocker of the functions that an inherited clause calls.
    fn inherited_blocker(&self, expr: &HirExpr) -> Option<ContractBlocker> {
        match &expr.kind {
            HirExprKind::Call { callee, args } => {
                let sig = match callee {
                    HirCallee::Function(id) => &self.fn_sigs[id.0],
                    HirCallee::ImportedFunction { module, name, .. } => {
                        let export = self.registry?.get(module)?;
                        &export.functions.get(name)?.1
                    }
                    _ => return None,
                };
                sig.contract_blocker
                    .clone()
                    .or_else(|| args.iter().find_map(|arg| self.inherited_blocker(arg)))
            }
            HirExprKind::Old { inner, .. } => self.inherited_blocker(inner),
            _ => None,
        }
    }
}

/// Visits a clause, or the contracts and body of a function a clause may call.
struct Walk<'a, 'b> {
    lowerer: &'a Lowerer<'b>,
    f: &'a HirFn,
    impl_generics: &'a [String],
    /// Set when visiting a clause.
    clause: Option<&'a Judged>,
    /// The innermost expression of the clause around the current one. An omitted argument's
    /// default is lowered into the clause but written elsewhere, so it is reported here.
    site: ByteSpan,
    /// The outermost `old(...)` around the current expression of a clause.
    old: Option<ByteSpan>,
    /// Whether the current expression is in the body of a closure, which its `return` ends (see
    /// [`HirBlock::ends_return`]).
    in_call: bool,
    found: Vec<Violation>,
}

impl<'a, 'b> Walk<'a, 'b> {
    fn new(lowerer: &'a Lowerer<'b>, f: &'a HirFn, impl_generics: &'a [String]) -> Self {
        Self {
            lowerer,
            f,
            impl_generics,
            clause: None,
            site: ByteSpan::default(),
            old: None,
            in_call: false,
            found: Vec::new(),
        }
    }

    fn report(&mut self, span: ByteSpan, message: String, label: &'static str, cause: String) {
        self.found.push(Violation {
            span,
            message,
            label,
            cause,
            origin: None,
        });
    }

    /// Whether `span` lies in the part of the clause being visited.
    fn in_site(&self, span: ByteSpan) -> bool {
        self.site.start <= span.start && span.end <= self.site.end
    }

    fn block(&mut self, block: &HirBlock) {
        let around = self.in_call;
        self.in_call |= block.ends_return;
        for stmt in &block.stmts {
            self.stmt(stmt);
        }
        if let Some(tail) = &block.tail_expr {
            self.expr(tail);
        }
        self.in_call = around;
    }

    fn stmt(&mut self, stmt: &HirStmt) {
        match stmt {
            HirStmt::Let { value, .. } | HirStmt::Expr(value) => self.expr(value),
            HirStmt::Const(_) => {}
            HirStmt::Return { value, span } => {
                self.leaves_clause("return", *span);
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            HirStmt::Assert {
                condition, message, ..
            } => {
                self.expr(condition);
                if let Some(message) = message {
                    self.expr(message);
                }
            }
            HirStmt::While {
                condition, body, ..
            } => {
                self.expr(condition);
                self.block(body);
            }
            HirStmt::For { plan, body, .. } => {
                plan.visit_exprs(|expr| self.expr(expr));
                self.block(body);
            }
            HirStmt::Defer { body, .. } => self.expr(body),
            HirStmt::Assign { target, value, .. } => {
                self.changes(target);
                self.expr(target);
                self.expr(value);
            }
        }
    }

    fn expr(&mut self, expr: &HirExpr) {
        let outer = self.site;
        let first = self.found.len();
        if self.clause.is_some() && self.in_site(expr.span) {
            self.site = expr.span;
        }
        self.expr_kind(expr);
        if self.clause.is_some() {
            for v in &mut self.found[first..] {
                if v.origin.is_none() && !(outer.start <= v.span.start && v.span.end <= outer.end) {
                    v.origin = Some(self.lowerer.source.diagnostic_span(
                        v.span,
                        SpanRole::Secondary,
                        Some(v.cause.clone()),
                        true,
                    ));
                    v.span = outer;
                }
            }
        }
        self.site = outer;
    }

    fn expr_kind(&mut self, expr: &HirExpr) {
        match &expr.kind {
            HirExprKind::IntLit(_)
            | HirExprKind::FloatLit(_)
            | HirExprKind::StringLit(_)
            | HirExprKind::BoolLit(_)
            | HirExprKind::NoneLit
            | HirExprKind::ConstRef { .. }
            | HirExprKind::FnRef(_)
            | HirExprKind::EnumVariant { .. }
            // Reported where the program is wrong.
            | HirExprKind::Error => {}
            HirExprKind::Local(id) => {
                let local = &self.f.locals[id.0];
                let at = local.decl_span;
                let declared_after = |old: ByteSpan| {
                    at.start < at.end && !(old.start <= at.start && at.end <= old.end)
                };
                if self.old.is_some_and(declared_after)
                    && self.f.sig.params.iter().all(|p| p.local_id != *id)
                {
                    self.old_reads(&local.name, expr.span);
                }
            }
            HirExprKind::ResultRef => {
                if self.old.is_some() {
                    self.old_reads("result", expr.span);
                }
            }
            HirExprKind::StringInterp(parts) => {
                for part in parts {
                    if let HirStringPart::Expr { expr, .. } = part {
                        self.expr(expr);
                    }
                }
            }
            HirExprKind::ListLit(items) | HirExprKind::TupleLit(items) => {
                items.iter().for_each(|item| self.expr(item));
            }
            HirExprKind::MapLit(entries) => {
                for entry in entries {
                    self.expr(&entry.key);
                    self.expr(&entry.value);
                }
            }
            HirExprKind::StructLit { fields, .. } => {
                fields.iter().for_each(|field| self.expr(&field.value));
            }
            HirExprKind::Lambda { body, .. } => {
                let around = std::mem::replace(&mut self.in_call, true);
                self.expr(body);
                self.in_call = around;
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        self.expr(guard);
                    }
                    self.expr(&arm.body);
                }
            }
            HirExprKind::Unary {
                op: ast::UnaryOp::Await,
                operand,
            } => {
                // `await` outside an async function is `E4018`.
                if self.clause.is_none() || self.f.sig.is_async {
                    self.report(
                        expr.span,
                        "'await' cannot be used in a contract clause.".into(),
                        "a contract check cannot be suspended",
                        "waits for a task here".into(),
                    );
                }
                self.await_operand(operand);
            }
            HirExprKind::Unary { operand, .. } => self.expr(operand),
            HirExprKind::Binary { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            HirExprKind::Call { callee, args } => {
                self.call(callee, expr.span);
                args.iter().for_each(|arg| self.expr(arg));
            }
            HirExprKind::Field { base, .. } => self.expr(base),
            HirExprKind::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            HirExprKind::Try(operand) => {
                self.leaves_clause("?", expr.span);
                self.expr(operand);
            }
            HirExprKind::Old { inner, .. } => {
                let outer = self.old;
                if self.clause.is_some() {
                    self.old = outer.or(Some(expr.span));
                }
                self.expr(inner);
                self.old = outer;
            }
            HirExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.expr(condition);
                self.block(then_branch);
                if let Some(other) = else_branch {
                    self.expr(other);
                }
            }
            HirExprKind::Block(block) => self.block(block),
            HirExprKind::AsyncBlock(_) => self.report(
                expr.span,
                "An async block cannot be used in a contract clause.".into(),
                "contract clauses cannot create tasks",
                "creates a task here".into(),
            ),
        }
    }

    /// Reports an `old(...)` operand that reads something the entry of the function lacks.
    fn old_reads(&mut self, name: &str, span: ByteSpan) {
        self.report(
            span,
            format!("'old(...)' cannot read '{name}'."),
            "this value does not exist when the function starts",
            String::new(),
        );
    }

    /// The operand of an `await` that was reported already: its call is not a second problem.
    fn await_operand(&mut self, operand: &HirExpr) {
        match &operand.kind {
            HirExprKind::Call { callee, args } => {
                if let HirCallee::Method { receiver, .. } = callee {
                    self.expr(receiver);
                }
                args.iter().for_each(|arg| self.expr(arg));
            }
            _ => self.expr(operand),
        }
    }

    /// `return` and `?` leave the function they are written in, and a clause has none to leave.
    fn leaves_clause(&mut self, what: &str, span: ByteSpan) {
        if self.clause.is_some() && !self.in_call {
            self.report(
                span,
                format!("'{what}' cannot be used in a contract clause."),
                "a contract clause cannot leave its function",
                String::new(),
            );
        }
    }

    /// Reports a clause that changes a parameter, `result` or `old(...)`. A function that a
    /// clause may call has no mutable parameters, so all it can change is its own.
    fn changes(&mut self, target: &HirExpr) {
        if self.clause.is_none() {
            return;
        }
        let mut root = target;
        while let HirExprKind::Field { base, .. } | HirExprKind::Index { base, .. } = &root.kind {
            root = base;
        }
        let name = match &root.kind {
            HirExprKind::Local(id) => match self.f.sig.params.iter().find(|p| p.local_id == *id) {
                Some(param) => param.name.clone(),
                None => return,
            },
            HirExprKind::ResultRef => "result".into(),
            _ => return,
        };
        self.report(
            target.span,
            format!("A contract clause cannot change '{name}'."),
            "contract clauses can only read parameters and 'result'",
            String::new(),
        );
    }

    fn call(&mut self, callee: &HirCallee, span: ByteSpan) {
        match callee {
            HirCallee::BuiltinCast(_)
            | HirCallee::BuiltinOk
            | HirCallee::BuiltinErr
            | HirCallee::BuiltinSome => {}
            HirCallee::BuiltinClamp(receiver)
            | HirCallee::BuiltinFloatUnary(_, receiver)
            | HirCallee::BuiltinFloatMinMax { receiver, .. } => self.expr(receiver),
            HirCallee::BuiltinPrint { newline } => {
                self.builtin(if *newline { "println" } else { "print" }, None, span);
            }
            // `E4029` reports a call of an async function without `await`.
            HirCallee::Function(id) if self.lowerer.fn_sigs[id.0].is_async => {}
            HirCallee::Function(id) => {
                let name = source_method_name(&self.lowerer.fn_sigs[id.0].name);
                let blocker = self
                    .clause
                    .and_then(|judged| judged.functions[id.0].1.clone());
                self.user_call(name, blocker, span);
            }
            HirCallee::ImportedFunction { module, name, .. } => {
                let export = self.lowerer.registry.and_then(|r| r.get(module));
                let Some(export) = export else {
                    // C and Python functions carry their header or package in the module name.
                    let api = if module.starts_with("c:") {
                        name.clone()
                    } else {
                        format!("{}.{name}", module.trim_start_matches("py:"))
                    };
                    return self.builtin(&api, None, span);
                };
                let sig = export.functions.get(name);
                if sig.is_some_and(|(_, sig)| sig.is_async) {
                    return;
                }
                let blocker = sig.and_then(|(_, sig)| sig.contract_blocker.clone());
                // The function another module exports for a default is part of this one.
                if name.contains('$') && !name.contains(IMPL_FN) {
                    if let Some(blocker) = blocker {
                        self.found.push(Violation {
                            span,
                            message: DEFAULT_VALUE.into(),
                            label: PURE_ONLY,
                            cause: blocker.label,
                            origin: blocker.origin,
                        });
                    }
                    return;
                }
                self.user_call(source_method_name(name), blocker, span);
            }
            HirCallee::Method {
                receiver,
                method,
                trait_name,
                ..
            } => {
                self.expr(receiver);
                self.method(receiver, method, trait_name.as_ref(), span);
            }
            HirCallee::Dynamic(callee) => match &callee.kind {
                // How expansions of built-in methods call the runtime.
                HirExprKind::Field { base, field, .. } if callee.ty.is_error() => {
                    self.expr(base);
                    self.method(base, field, None, span);
                }
                // A variant constructor only builds a value; the arguments are judged separately.
                HirExprKind::Error | HirExprKind::EnumVariant { .. } => {}
                HirExprKind::FnRef(id) => self.call(&HirCallee::Function(*id), span),
                _ => {
                    self.expr(callee);
                    self.report(
                        span,
                        "A function value cannot be called in a contract clause.".into(),
                        "the called function is not known here",
                        "calls a function value here".into(),
                    );
                }
            },
        }
    }

    fn method(
        &mut self,
        receiver: &HirExpr,
        method: &str,
        trait_name: Option<&String>,
        span: ByteSpan,
    ) {
        match &receiver.ty {
            Ty::Named { name, .. } => {
                let generic = |params: &[String]| params.contains(name);
                if generic(&self.f.sig.generic_params) || generic(self.impl_generics) {
                    return self.report(
                        span,
                        format!("Method '{name}.{method}' cannot be called in a contract clause."),
                        "the called implementation depends on the type argument",
                        format!("calls a trait method of type parameter '{name}' here"),
                    );
                }
                let declared = self.lowerer.type_methods.get(name).and_then(|methods| {
                    methods
                        .iter()
                        .find(|m| m.sig.name == method && m.trait_name.as_ref() == trait_name)
                });
                if let Some(declared) = declared {
                    if declared.sig.is_async {
                        return;
                    }
                    let key = (name.clone(), trait_name.cloned(), method.to_string());
                    let local = self.clause.and_then(|judged| judged.methods.get(&key));
                    let blocker = match local {
                        Some(blocker) => blocker.clone(),
                        None => declared.sig.contract_blocker.clone(),
                    };
                    return self.user_call(&format!("{name}.{method}"), blocker, span);
                }
            }
            Ty::Error => return,
            _ => {}
        }
        let owner = builtin_owner(&receiver.ty);
        self.builtin(&format!("{owner}.{method}"), Some(receiver), span);
    }

    fn user_call(&mut self, name: &str, blocker: Option<ContractBlocker>, span: ByteSpan) {
        // The default of an omitted argument is part of the function that declares it.
        if self.clause.is_none() || !self.in_site(span) {
            let message = DEFAULT_VALUE.into();
            return self.report(span, message, PURE_ONLY, format!("calls '{name}' here"));
        }
        if let Some(blocker) = blocker {
            self.found.push(Violation {
                span,
                message: format!("Function '{name}' cannot be called in a contract clause."),
                label: PURE_ONLY,
                cause: blocker.label,
                origin: blocker.origin,
            });
        }
    }

    fn builtin(&mut self, api: &str, receiver: Option<&HirExpr>, span: ByteSpan) {
        if PURE_BUILTINS.contains(&api) || PURE_INTERNAL.contains(&api) {
            return;
        }
        if let Some(receiver) = receiver
            && (LOCAL_MUTATION_BUILTINS.contains(&api) || LOCAL_MUTATION_INTERNAL.contains(&api))
        {
            return self.changes(receiver);
        }
        self.report(
            span,
            format!("Function '{api}' cannot be called in a contract clause."),
            PURE_ONLY,
            "side effect here".into(),
        );
    }
}
