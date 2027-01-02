//! `E4017` (`not_yet_compiled`): constructs that type-check but that no code generator
//! implements yet.
//!
//! The rule this pass enforces is that a program `avocet check` accepts can also be run by
//! `avocet test`, `avocet run` and `avocet build`. Instead of failing later inside code
//! generation with an internal message, `check` reports the construct at its source span.
//!
//! Lambdas that remain after outlining are allowed only in inline kernels. A general native
//! closure captures immutable values, and never captures a scoped task capability.

use std::collections::{HashMap, HashSet};

use avocet_diag::{ByteSpan, Diagnostic, ErrorCode, Patch, SourceFile, SpanRole};
use avocet_hir::Ty;
use avocet_parser::UnaryOp;

use crate::kernel_safety::kernel_arg_index;
use crate::mir::{
    MirBlock, MirCallee, MirExpr, MirExprKind, MirFn, MirProgram, MirStmt, MirStringPart,
};
use crate::par_kernel::{KernelFnRejection, validate_kernel_call};

/// Reports every construct in `program` that code generation does not support yet.
pub fn run_codegen_support_pass(
    source: &SourceFile,
    program: &MirProgram,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let e5010_kernels = HashSet::new();
    let kernel_rejections = HashMap::new();
    run_codegen_support_pass_with_kernels(
        source,
        program,
        &e5010_kernels,
        &kernel_rejections,
        diagnostics,
    );
}

pub(crate) fn run_codegen_support_pass_with_kernels(
    source: &SourceFile,
    program: &MirProgram,
    e5010_kernels: &HashSet<ByteSpan>,
    kernel_rejections: &HashMap<ByteSpan, KernelFnRejection>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut v = Visitor {
        source,
        out: diagnostics,
        reported: HashSet::new(),
        e5010_kernels,
        kernel_rejections,
        async_frame: false,
        in_defer: false,
        generic: false,
    };
    for f in &program.functions {
        v.generic = !f.sig.generic_params.is_empty();
        v.visit_fn(f);
    }
    for imp in &program.impls {
        for m in &imp.methods {
            v.generic = !imp.generic_params.is_empty() || !m.sig.generic_params.is_empty();
            v.visit_fn(m);
        }
    }
    v.generic = false;
    for t in &program.tests {
        // Outside a task, `await` waits for the call and has nothing to suspend.
        v.async_frame = true;
        v.block(&t.body);
    }
}

struct Visitor<'a, 'd> {
    source: &'a SourceFile,
    out: &'d mut Vec<Diagnostic>,
    /// Hot inlining can copy a body into its callers; report each source span once.
    reported: HashSet<ByteSpan>,
    /// Kernels already diagnosed with `E5010`; avoid duplicate `E4017` reports on them.
    e5010_kernels: &'a HashSet<ByteSpan>,
    /// Reasons why user functions called in `std.par` kernels could not be expanded.
    kernel_rejections: &'a HashMap<ByteSpan, KernelFnRejection>,
    async_frame: bool,
    in_defer: bool,
    /// The function has type parameters. Its kernels are checked in its instances.
    generic: bool,
}

impl Visitor<'_, '_> {
    fn visit_fn(&mut self, f: &MirFn) {
        self.async_frame = f.sig.is_async;
        self.block(&f.body);
    }

    fn report(&mut self, expr: &MirExpr, what: &str, label: &str) {
        self.report_span(expr.span, what, label);
    }

    fn report_span(&mut self, span: ByteSpan, what: &str, label: &str) {
        if !self.reported.insert(span) {
            return;
        }
        self.out.push(
            Diagnostic::builder(
                ErrorCode::E4017,
                format!("Native code generation does not support {what} yet."),
            )
            .with_span(self.source.diagnostic_span(
                span,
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
                if let MirCallee::ImportedFunction { module, name } = callee
                    && let Some(kernel_idx) = kernel_arg_index(module, name)
                {
                    for (i, a) in args.iter().enumerate() {
                        if i != kernel_idx {
                            self.expr(&a.expr);
                        }
                    }
                    let already_e5010 = args
                        .get(kernel_idx)
                        .is_some_and(|a| self.e5010_kernels.contains(&a.expr.span));
                    if !already_e5010 && !self.generic {
                        let mut errors = Vec::new();
                        validate_kernel_call(
                            name,
                            args,
                            e.span,
                            self.kernel_rejections,
                            &mut errors,
                        );
                        // A launch with only these runs as a loop.
                        errors.retain(|err| !err.as_loop);
                        for err in errors {
                            self.report_span(err.span, &err.what, &err.label);
                        }
                    }
                    return;
                }
                if let MirCallee::ImportedFunction { module, name } = callee
                    && module == "task"
                {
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
                }
                match callee {
                    MirCallee::Method { receiver, .. }
                    | MirCallee::BuiltinFloatUnary(_, receiver)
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
                for a in args {
                    // C and Python write through the address of a variable (`ffi.addr_of`, D4).
                    if a.pass_by_mut
                        && matches!(callee, MirCallee::ImportedFunction { module, .. }
                            if module == "ffi" || avocet_ffi::is_foreign_module(module))
                        && !matches!(a.expr.kind, MirExprKind::Local(_))
                    {
                        self.report(
                            &a.expr,
                            "non-local mutable arguments",
                            "pass a mutable local variable",
                        );
                    }
                    self.expr(&a.expr);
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

/// `E4017` at the source of unsupported function values and Map storage.
///
/// WASM-target MIR has already expanded accepted `std.par` kernels to ordinary loops. Rejected
/// kernels retain the shared native diagnostic, rather than being accepted by this target pass.
pub fn wasm_target_diagnostics(source: &SourceFile, program: &MirProgram) -> Vec<Diagnostic> {
    use crate::cfg::{MirInst, MirPlace, MirRvalue};
    let structs: Vec<_> = program
        .structs
        .iter()
        .chain(&program.imported_structs)
        .cloned()
        .collect();
    let layouts = avocet_hir::ValueLayouts::new(&structs);
    let planner = crate::ReleasePlanner::new(
        &layouts,
        program.enums.iter().chain(&program.imported_enums),
    );
    let bodies = program
        .concrete_functions()
        .map(|f| &f.cfg)
        .chain(program.tests.iter().map(|t| &t.cfg));
    let mut reported = HashSet::new();
    let mut out = Vec::new();
    for cfg in bodies {
        let fn_ty = |place: &MirPlace| {
            match place {
                MirPlace::Local { id, .. } => cfg.locals.by_id(*id).map(|l| l.ty.clone()),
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
                MirRvalue::Call { callee, args } if callee == "value.__invoke" => {
                    let Some(crate::MirOperand::Place(closure)) =
                        args.first().map(|arg| &arg.operand)
                    else {
                        continue;
                    };
                    let Some(ty) = fn_ty(closure).filter(|ty| planner.plan(ty).is_err()) else {
                        continue;
                    };
                    format!("a call through a function value of type '{ty}'")
                }
                MirRvalue::Call { callee, .. } if callee.starts_with("value.__closure$") => {
                    let Some(ty) = place.and_then(fn_ty).filter(|ty| planner.plan(ty).is_err())
                    else {
                        continue;
                    };
                    format!("a function value of type '{ty}'")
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
                    Some("function signature is not supported by the callable ABI".to_string()),
                    true,
                ))
                .with_patch(Patch::review_unsupported_operation(
                    "Call the function directly",
                    "Use a function signature whose values can be passed and released by this target.",
                ))
                .build(),
            );
        }
    }
    let functions = program.concrete_functions().map(|f| {
        (
            &f.cfg,
            f.locals.as_slice(),
            Some((&f.cfg.return_type, f.sig.span)),
        )
    });
    let tests = program
        .tests
        .iter()
        .map(|test| (&test.cfg, test.locals.as_slice(), None));
    for (cfg, locals, ret) in functions.chain(tests) {
        let declared = ret
            .into_iter()
            .chain(locals.iter().map(|local| (&local.ty, local.decl_span)));
        let expressions = cfg
            .blocks
            .iter()
            .flat_map(|bb| &bb.insts)
            .filter_map(|inst| {
                let MirInst::Assign {
                    place: MirPlace::Temp(id),
                    span,
                    ..
                } = inst
                else {
                    return None;
                };
                cfg.temps.get(id.0).map(|temp| (&temp.ty, *span))
            });
        // Prefer the source declaration over the temporaries used to initialize it.
        let Some((ty, span, reason)) = declared.chain(expressions).find_map(|(ty, span)| {
            planner
                .wasm_map_storage_rejection(ty)
                .map(|reason| (ty, span, reason))
        }) else {
            continue;
        };
        if reported.insert(span) {
            out.push(
                Diagnostic::builder(
                    ErrorCode::E4017,
                    format!("Target 'wasm32-wasip2' cannot store a Map in '{ty}' ({reason})."),
                )
                .with_span(source.diagnostic_span(
                    span,
                    SpanRole::Primary,
                    Some("unsupported Map storage".to_string()),
                    true,
                ))
                .build(),
            );
        }
    }
    out
}
