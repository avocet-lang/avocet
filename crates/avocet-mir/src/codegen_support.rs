//! `E4017` (`not_yet_compiled`): constructs that type-check but that no code generator
//! implements yet.
//!
//! The rule this pass enforces is that a program `avocet check` accepts can also be run by
//! `avocet test`, `avocet run` and `avocet build`. Instead of failing later inside code
//! generation with an internal message, `check` reports the construct at its source span.
//!
//! Lambdas that remain after outlining are allowed only in inline kernels. A general native
//! closure captures immutable values, and never captures a scoped task capability.

use std::collections::HashSet;

use avocet_diag::{ByteSpan, Diagnostic, ErrorCode, Patch, SourceFile, SpanRole};
use avocet_hir::Ty;
use avocet_parser::UnaryOp;

use crate::kernel_safety::kernel_arg_index;
use crate::mir::{
    MirBlock, MirCallee, MirExpr, MirExprKind, MirFn, MirIterationSource, MirProgram, MirStmt,
    MirStringPart,
};

/// Reports every construct in `program` that code generation does not support yet.
pub fn run_codegen_support_pass(
    source: &SourceFile,
    program: &MirProgram,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut v = Visitor {
        source,
        out: diagnostics,
        reported: HashSet::new(),
        async_frame: false,
        in_defer: false,
    };
    let fns = program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| i.methods.iter()));
    for f in fns {
        v.visit_fn(f);
    }
    for t in &program.tests {
        v.async_frame = false;
        v.block(&t.body);
    }
}

struct Visitor<'a, 'd> {
    source: &'a SourceFile,
    out: &'d mut Vec<Diagnostic>,
    /// Hot inlining can copy a body into its callers; report each source span once.
    reported: HashSet<ByteSpan>,
    async_frame: bool,
    in_defer: bool,
}

/// Frame slots use machine words. The backend checks the layouts of heap values.
pub fn native_async_frame_supported(f: &MirFn) -> bool {
    let word = |ty: &Ty| {
        !matches!(
            ty,
            Ty::F32 | Ty::F64 | Ty::U64 | Ty::Map { .. } | Ty::Fn { .. } | Ty::Error
        )
    };
    f.sig.is_async
        && word(&f.cfg.return_type)
        && f.cfg.params.iter().all(|p| !p.is_mut && word(&p.ty))
        && f.cfg.locals.iter().all(|l| word(&l.ty))
        && f.cfg.temps.iter().all(|t| word(&t.ty))
}

impl Visitor<'_, '_> {
    fn visit_fn(&mut self, f: &MirFn) {
        self.async_frame = native_async_frame_supported(f);
        if f.sig.is_async && !self.async_frame && self.reported.insert(f.sig.span) {
            let mut diagnostic = Diagnostic::builder(
                ErrorCode::E4017,
                "Native async frames require supported word-sized values and immutable parameters.",
            )
            .with_span(self.source.diagnostic_span(
                f.sig.span,
                SpanRole::Primary,
                None,
                true,
            ));
            if f.cfg.params.iter().any(|param| param.is_mut) {
                diagnostic = diagnostic.with_patch(Patch::review_unsupported_operation(
                    "Review how the async function returns updates",
                    "Consider passing an owned value and returning its updated state to the caller. Review mutation visibility and cancellation semantics before changing the signature.",
                ));
            }
            self.out.push(diagnostic.build());
        }
        self.block(&f.body);
    }

    fn report(&mut self, expr: &MirExpr, what: &str, label: &str) {
        if !self.reported.insert(expr.span) {
            return;
        }
        self.out.push(
            Diagnostic::builder(
                ErrorCode::E4017,
                format!("Native code generation does not support {what} yet."),
            )
            .with_span(self.source.diagnostic_span(
                expr.span,
                SpanRole::Primary,
                Some(label.to_string()),
                true,
            ))
            .build(),
        );
    }

    fn block(&mut self, b: &MirBlock) {
        for s in &b.stmts {
            self.stmt(s);
        }
        if let Some(t) = &b.tail_expr {
            self.expr(t);
        }
    }

    fn stmt(&mut self, s: &MirStmt) {
        match s {
            MirStmt::Let { value, .. } => self.expr(value),
            MirStmt::Const(_) => {}
            MirStmt::Assign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            MirStmt::Return { value, .. } => {
                if let Some(v) = value {
                    self.expr(v);
                }
            }
            MirStmt::Assert {
                condition, message, ..
            } => {
                self.expr(condition);
                if let Some(m) = message {
                    self.expr(m);
                }
            }
            MirStmt::While {
                condition, body, ..
            } => {
                self.expr(condition);
                self.block(body);
            }
            MirStmt::For { plan, body, .. } => {
                plan.visit_exprs(|expr| self.expr(expr));
                self.block(body);
            }
            MirStmt::Defer { body, .. } => {
                let previous = std::mem::replace(&mut self.in_defer, true);
                self.expr(body);
                self.in_defer = previous;
            }
            MirStmt::Expr(e) => self.expr(e),
        }
    }

    fn expr(&mut self, e: &MirExpr) {
        match &e.kind {
            MirExprKind::MapLit(entries) => {
                for entry in entries {
                    self.expr(&entry.key);
                    self.expr(&entry.value);
                }
            }
            MirExprKind::Lambda { body, .. } => {
                self.report(
                    e,
                    "closures with mutable or scoped captures",
                    "capture immutable values",
                );
                self.expr(body);
            }
            MirExprKind::FnRef(_) => {
                self.report(
                    e,
                    "Function values (a function used as a value)",
                    "function used as a value",
                );
            }
            MirExprKind::Call { callee, args } => {
                let kernel_arg = match callee {
                    MirCallee::ImportedFunction { module, name } if module == "task" => {
                        let supported = name.starts_with("__scope$")
                            || name.starts_with("__spawn$")
                            || name.starts_with("__timeout$")
                            || self.async_frame
                                && match name.as_str() {
                                    "sleep_ms" => !self.in_defer && args.len() == 1,
                                    "is_cancelled" => args.is_empty(),
                                    _ => false,
                                };
                        if !supported {
                            self.report(e, "task calls", "task execution");
                        }
                        None
                    }
                    MirCallee::ImportedFunction { module, name } => kernel_arg_index(module, name),
                    _ => None,
                };
                match callee {
                    MirCallee::Method { receiver, .. }
                    | MirCallee::BuiltinFloatAbs(receiver)
                    | MirCallee::BuiltinFloatMinMax { receiver, .. } => self.expr(receiver),
                    MirCallee::Dynamic(inner) => match &inner.kind {
                        // `s.contains(x)`, `xs.push(v)`: built-in and user methods.
                        MirExprKind::Field { base, .. } => self.expr(base),
                        // `E.Variant(payload)`: tuple-variant constructors.
                        MirExprKind::EnumVariant { .. } => {}
                        // An expression that failed to type-check was reported already.
                        MirExprKind::Error => {}
                        _ if matches!(inner.ty, avocet_hir::Ty::Fn { .. }) => self.expr(inner),
                        _ => self.report(
                            inner,
                            "Calls through a function value",
                            "called through a function value",
                        ),
                    },
                    _ => {}
                }
                for (i, a) in args.iter().enumerate() {
                    if a.pass_by_mut
                        && matches!(
                            callee,
                            MirCallee::Function(_) | MirCallee::ImportedFunction { .. }
                        )
                        && !matches!(a.expr.kind, MirExprKind::Local(_))
                    {
                        self.report(
                            &a.expr,
                            "non-local mutable arguments",
                            "pass a mutable local variable",
                        );
                    }
                    if Some(i) == kernel_arg
                        && let MirExprKind::Lambda { body, .. } = &a.expr.kind
                    {
                        // `std.par` kernels are outlined from the inline lambda.
                        self.expr(body);
                    } else {
                        self.expr(&a.expr);
                    }
                }
            }
            MirExprKind::StringInterp(parts) => {
                for p in parts {
                    if let MirStringPart::Expr { expr, .. } = p {
                        self.expr(expr);
                    }
                }
            }
            MirExprKind::ListLit(es) | MirExprKind::TupleLit(es) => {
                for x in es {
                    self.expr(x);
                }
            }
            MirExprKind::StructLit { fields, .. } => {
                for f in fields {
                    self.expr(&f.value);
                }
            }
            MirExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.expr(g);
                    }
                    self.expr(&arm.body);
                }
            }
            MirExprKind::Unary { op, operand } => {
                if *op == UnaryOp::Await && (!self.async_frame || self.in_defer) {
                    self.report(e, "'await' expressions", "suspension point");
                }
                self.expr(operand);
            }
            MirExprKind::Binary { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            MirExprKind::Field { base, .. } => self.expr(base),
            MirExprKind::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            MirExprKind::Try(inner) | MirExprKind::Old { inner, .. } => self.expr(inner),
            MirExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.expr(condition);
                self.block(then_branch);
                if let Some(e) = else_branch {
                    self.expr(e);
                }
            }
            MirExprKind::Block(b) => self.block(b),
            MirExprKind::AsyncBlock(b) => {
                self.report(e, "'async' blocks", "async execution");
                self.block(b);
            }
            MirExprKind::IntLit(_)
            | MirExprKind::FloatLit(_)
            | MirExprKind::StringLit(_)
            | MirExprKind::BoolLit(_)
            | MirExprKind::NoneLit
            | MirExprKind::Local(_)
            | MirExprKind::ConstRef { .. }
            | MirExprKind::ResultRef
            | MirExprKind::EnumVariant { .. }
            | MirExprKind::Error => {}
        }
    }
}

/// `E4017` for each function value a `wasm32-wasip2` build would create or call: the WASM
/// emitter has no function table or indirect call yet. The build reports them at their source
/// spans before emission instead of failing inside the emitter (FN-4).
pub fn wasm_target_diagnostics(source: &SourceFile, program: &MirProgram) -> Vec<Diagnostic> {
    use crate::cfg::{MirInst, MirPlace, MirRvalue};
    let bodies = program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| i.methods.iter()))
        .map(|f| &f.cfg)
        .chain(program.tests.iter().map(|t| &t.cfg));
    let mut reported = HashSet::new();
    let mut out = Vec::new();
    fn map_expr(
        expr: &MirExpr,
        source: &SourceFile,
        reported: &mut HashSet<ByteSpan>,
        out: &mut Vec<Diagnostic>,
    ) {
        match &expr.kind {
            MirExprKind::ListLit(items) | MirExprKind::TupleLit(items) => {
                for item in items {
                    map_expr(item, source, reported, out);
                }
            }
            MirExprKind::MapLit(items) => {
                for item in items {
                    map_expr(&item.key, source, reported, out);
                    map_expr(&item.value, source, reported, out);
                }
            }
            MirExprKind::StructLit { fields, .. } => {
                for field in fields {
                    map_expr(&field.value, source, reported, out);
                }
            }
            MirExprKind::StringInterp(parts) => {
                for part in parts {
                    if let MirStringPart::Expr { expr, .. } = part {
                        map_expr(expr, source, reported, out);
                    }
                }
            }
            MirExprKind::Lambda { body, .. }
            | MirExprKind::Unary { operand: body, .. }
            | MirExprKind::Try(body)
            | MirExprKind::Old { inner: body, .. } => map_expr(body, source, reported, out),
            MirExprKind::Binary {
                op,
                left,
                right,
                value_eq_plan,
                ..
            } => {
                if matches!(
                    op,
                    avocet_parser::BinaryOp::Eq | avocet_parser::BinaryOp::Ne
                ) && let Some(record) = value_eq_plan
                    .as_ref()
                    .and_then(crate::value_eq_glue::work_stack_record)
                {
                    recursive_equality(record, expr.span, source, reported, out);
                }
                map_expr(left, source, reported, out);
                map_expr(right, source, reported, out);
            }
            MirExprKind::Call { callee, args } => {
                // A List method is `Dynamic(receiver.method)` after HIR lowering; `Method`
                // covers a call written against a user method of the same name.
                let list_method = match callee {
                    MirCallee::Method {
                        receiver, method, ..
                    } => Some((receiver.as_ref(), method.as_str())),
                    MirCallee::Dynamic(inner) => match &inner.kind {
                        MirExprKind::Field { base, field } => Some((base.as_ref(), field.as_str())),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some((receiver, method)) = list_method
                    && matches!(receiver.ty, Ty::List(_))
                    && matches!(
                        method,
                        "pop" | "__pop" | "insert" | "remove" | "__remove" | "clear"
                    )
                    && reported.insert(expr.span)
                {
                    let public_method = match method {
                        "__pop" => "pop",
                        "__remove" => "remove",
                        other => other,
                    };
                    out.push(
                        Diagnostic::builder(
                            ErrorCode::E4017,
                            format!("Target 'wasm32-wasip2' does not support List.{public_method} yet."),
                        )
                        .with_span(source.diagnostic_span(
                            expr.span,
                            SpanRole::Primary,
                            Some("List mutation requires a native target".into()),
                            true,
                        ))
                        .with_patch(Patch::review_unsupported_operation(
                            "Use a native target for List mutation",
                            "List mutation methods are not available on wasm32-wasip2 in 0.1.4. Use a native target or rewrite the operation with supported list construction and iteration.",
                        ))
                        .build(),
                    );
                }
                match callee {
                    MirCallee::Method { receiver, .. } | MirCallee::Dynamic(receiver) => {
                        map_expr(receiver, source, reported, out);
                    }
                    _ => {}
                }
                for arg in args {
                    map_expr(&arg.expr, source, reported, out);
                }
            }
            MirExprKind::Field { base, .. } => map_expr(base, source, reported, out),
            MirExprKind::Index { base, index } => {
                map_expr(base, source, reported, out);
                map_expr(index, source, reported, out);
            }
            MirExprKind::Match { scrutinee, arms } => {
                map_expr(scrutinee, source, reported, out);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        map_expr(guard, source, reported, out);
                    }
                    map_expr(&arm.body, source, reported, out);
                }
            }
            MirExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                map_expr(condition, source, reported, out);
                map_loops(then_branch, source, reported, out);
                if let Some(other) = else_branch {
                    map_expr(other, source, reported, out);
                }
            }
            MirExprKind::Block(block) | MirExprKind::AsyncBlock(block) => {
                map_loops(block, source, reported, out);
            }
            _ => {}
        }
    }
    fn map_loops(
        block: &MirBlock,
        source: &SourceFile,
        reported: &mut HashSet<ByteSpan>,
        out: &mut Vec<Diagnostic>,
    ) {
        for stmt in &block.stmts {
            match stmt {
                MirStmt::For { plan, body, .. } => {
                    if let MirIterationSource::Expression(iterable) = &plan.source
                        && matches!(iterable.ty, Ty::Map { .. })
                        && reported.insert(iterable.span)
                    {
                        out.push(
                            Diagnostic::builder(
                                ErrorCode::E4017,
                                "Target 'wasm32-wasip2' does not support Map iteration yet.",
                            )
                            .with_span(source.diagnostic_span(
                                iterable.span,
                                SpanRole::Primary,
                                Some("Map iteration requires a native target".to_string()),
                                true,
                            ))
                            .with_patch(Patch::review_unsupported_operation(
                                "Use a native target for Map iteration",
                                "Map iteration is not available on wasm32-wasip2 yet. Preserve the desired key and order semantics if you replace it with explicit list iteration.",
                            ))
                            .build(),
                        );
                    }
                    map_loops(body, source, reported, out);
                    if let MirIterationSource::Expression(iterable) = &plan.source {
                        map_expr(iterable, source, reported, out);
                    }
                }
                MirStmt::While {
                    condition, body, ..
                } => {
                    map_expr(condition, source, reported, out);
                    map_loops(body, source, reported, out);
                }
                MirStmt::Let { value, .. } | MirStmt::Expr(value) => {
                    map_expr(value, source, reported, out)
                }
                MirStmt::Assign { target, value, .. } => {
                    map_expr(target, source, reported, out);
                    map_expr(value, source, reported, out);
                }
                MirStmt::Return { value, .. } => {
                    if let Some(value) = value {
                        map_expr(value, source, reported, out);
                    }
                }
                MirStmt::Assert {
                    condition, message, ..
                } => {
                    map_expr(condition, source, reported, out);
                    if let Some(message) = message {
                        map_expr(message, source, reported, out);
                    }
                }
                MirStmt::Defer { body, .. } => map_expr(body, source, reported, out),
                MirStmt::Const(_) => {}
            }
        }
        if let Some(tail) = &block.tail_expr {
            map_expr(tail, source, reported, out);
        }
    }
    /// Equality of a Record with several recursive fields uses a List work stack, which needs
    /// List mutation (DESIGN-FE-003).
    fn recursive_equality(
        record: &Ty,
        span: ByteSpan,
        source: &SourceFile,
        reported: &mut HashSet<ByteSpan>,
        out: &mut Vec<Diagnostic>,
    ) {
        if !reported.insert(span) {
            return;
        }
        out.push(
            Diagnostic::builder(
                ErrorCode::E4017,
                format!(
                    "Target 'wasm32-wasip2' does not support equality of '{record}', a Record with several recursive fields, yet."
                ),
            )
            .with_span(source.diagnostic_span(
                span,
                SpanRole::Primary,
                Some("its comparison keeps a List work stack, which needs List mutation".into()),
                true,
            ))
            .with_patch(Patch::review_unsupported_operation(
                "Use a native target for this comparison",
                "Comparing values of a Record with more than one field of its own type keeps an explicit List work stack, and List mutation is not available on wasm32-wasip2 in 0.1.4. Use a native target or compare the fields explicitly.",
            ))
            .build(),
        );
    }
    // Generated equality functions are diagnosed at the comparisons that call them.
    for f in program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| i.methods.iter()))
        .filter(|f| !crate::value_eq_glue::is_eq_function(&f.sig.name))
    {
        map_loops(&f.body, source, &mut reported, &mut out);
        for contract in &f.contracts {
            crate::value_eq_glue::visit_contract_equalities(
                &contract.condition,
                &mut |ty, span| {
                    let structs: Vec<_> = program
                        .structs
                        .iter()
                        .chain(&program.imported_structs)
                        .cloned()
                        .collect();
                    let enums: Vec<_> = program
                        .enums
                        .iter()
                        .chain(&program.imported_enums)
                        .cloned()
                        .collect();
                    if let Ok(plan) = avocet_hir::ValueEqPlan::build(ty, &structs, &enums)
                        && let Some(record) = crate::value_eq_glue::work_stack_record(&plan)
                    {
                        recursive_equality(record, span, source, &mut reported, &mut out);
                    }
                },
            );
        }
    }
    for test in &program.tests {
        map_loops(&test.body, source, &mut reported, &mut out);
    }
    for cfg in bodies {
        let fn_ty = |place: &MirPlace| {
            match place {
                MirPlace::Local { id, .. } => cfg
                    .locals
                    .iter()
                    .find(|l| l.id == *id)
                    .map(|l| l.ty.clone()),
                MirPlace::Temp(id) => cfg.temps.get(id.0).map(|t| t.ty.clone()),
                _ => None,
            }
            .filter(|ty| matches!(ty, Ty::Fn { .. }))
        };
        for inst in cfg.blocks.iter().flat_map(|bb| &bb.insts) {
            let (place, rvalue, span) = match inst {
                MirInst::Assign {
                    place,
                    rvalue,
                    span,
                } => (Some(place), rvalue, *span),
                MirInst::Eval { rvalue, span } => (None, rvalue, *span),
                _ => continue,
            };
            let what = match rvalue {
                MirRvalue::Call { callee, .. } if callee == "value.__invoke" => {
                    "a call through a function value".to_string()
                }
                MirRvalue::Call { callee, .. } if callee.starts_with("value.__closure$") => {
                    match place.and_then(fn_ty) {
                        Some(ty) => format!("a function value of type '{ty}'"),
                        None => "a function value".to_string(),
                    }
                }
                _ => continue,
            };
            if !reported.insert(span) {
                continue;
            }
            out.push(
                Diagnostic::builder(
                    ErrorCode::E4017,
                    format!("Target 'wasm32-wasip2' does not support {what} yet."),
                )
                .with_span(source.diagnostic_span(
                    span,
                    SpanRole::Primary,
                    Some("function values need a native target".to_string()),
                    true,
                ))
                .with_patch(Patch::review_unsupported_operation(
                    "Call the function directly",
                    "WebAssembly builds cannot create or call function values yet. Call the target function directly, or build for a native target.",
                ))
                .build(),
            );
        }
    }
    out
}
