//! RFC-0025 §4 (stage 5): scope-bound values must not be stored inside another value.
//!
//! `ffi.View<T>`, `ffi.PinGuard<T>`, `TaskHandle<T>`, and `TaskScope` are valid only as plain
//! locals and parameters. Storing one inside an optional, `Result`, tuple, record, enum,
//! collection, or generic value would let it outlive its scope. This is a language rule, not a
//! backend limit, so the front end rejects it whether or not the code is compiled: `E6010` for
//! the FFI types and `E2044` for the task types. `ffi.Ptr<T>?` is not scope-bound and stays
//! allowed. The classification is [`scoped_capability_kind`]; [`crate::ReleasePlanner`] rejects
//! the same types again (`E4017`) as an independent second check.
//!
//! Declarations are checked where the escape rules already live: record and enum fields and
//! return types in [`crate::ffi_safety`] and [`crate::async_lower`]. This pass reports:
//!
//! - a parameter of a function, method, or lambda whose type stores a scope-bound value;
//! - a construction whose operand is the scope-bound value itself (`Some(v)`, `Ok(h)`,
//!   `[h]`, `(v, 1)`, `{"k": v}`, `Holder { value: g }`, or a call such as `wrap(v)` that
//!   returns a storing type);
//! - a `let` binding whose type stores one, when its initializer has not been reported.
//!
//! A returned value, the tail of a `task.scope` closure, and a value assigned to a storing
//! place are left to the escape checks and to the declaration of that place, so each storage
//! site is reported once. Generic code is checked again after monomorphization
//! ([`check_instances`]), so `Holder<T>` instantiated with `TaskHandle<i64>` is `E2044` too.

use std::collections::HashSet;

use avocet_diag::{ByteSpan, Diagnostic, SourceFile, build_scoped_value_storage};
use avocet_hir::{HirParam, LocalInfo, Ty};

use crate::ffi_safety::visit_children;
use crate::mir::{MirBlock, MirCallee, MirExpr, MirExprKind, MirFn, MirProgram, MirStmt};
use crate::release_plan::{StoredScopedValue, find_stored_scoped, scoped_capability_kind};

/// Runs the RFC-0025 §4 storage check over every function, method, and test of `program`.
pub fn run_scoped_storage_pass(
    source: &SourceFile,
    program: &MirProgram,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut checker = Checker::new(source, diagnostics);
    for f in all_fns(program) {
        checker.check_fn(f);
    }
    for t in &program.tests {
        checker.check_block(&t.locals, &t.body, false);
    }
}

/// Names of the functions and methods of `program`, taken before monomorphization so that
/// [`check_instances`] can tell the instances apart.
pub(crate) fn fn_names(program: &MirProgram) -> HashSet<String> {
    all_fns(program).map(|f| f.sig.name.clone()).collect()
}

/// Checks the functions and methods that monomorphization added to `program` (those not in
/// `before`). Their spans point into the generic source; a site already reported by
/// [`run_scoped_storage_pass`] is not reported again.
pub(crate) fn check_instances(
    source: &SourceFile,
    program: &MirProgram,
    before: &HashSet<String>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut checker = Checker::new(source, diagnostics);
    for f in all_fns(program).filter(|f| !before.contains(&f.sig.name)) {
        checker.check_fn(f);
    }
}

fn all_fns(program: &MirProgram) -> impl Iterator<Item = &MirFn> {
    program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| i.methods.iter()))
}

const STORAGE: &str = "an optional, Result, tuple, record, enum, or collection";

struct Checker<'a> {
    source: &'a SourceFile,
    diagnostics: &'a mut Vec<Diagnostic>,
    /// Primary `(line, column)` ranges of the `E6010`/`E2044` reports made before this run, by
    /// the escape checks or an earlier run of this pass: not reported again.
    earlier: HashSet<(usize, usize, usize)>,
    /// `(range, message)` reported by this run: inlined bodies repeat their source spans, while
    /// instances of one generic body share a span with different types.
    reported: HashSet<((usize, usize, usize), String)>,
}

impl<'a> Checker<'a> {
    fn new(source: &'a SourceFile, diagnostics: &'a mut Vec<Diagnostic>) -> Self {
        let earlier = diagnostics
            .iter()
            .filter(|d| d.code == "E6010" || d.code == "E2044")
            .filter_map(|d| d.spans.first())
            .map(|s| (s.line, s.col_start, s.col_end))
            .collect();
        Self {
            source,
            diagnostics,
            earlier,
            reported: HashSet::new(),
        }
    }

    fn report(
        &mut self,
        found: &StoredScopedValue<'_>,
        message: String,
        span: ByteSpan,
        label: String,
    ) {
        let diagnostic =
            build_scoped_value_storage(self.source, found.kind, message, span, label, None);
        if let Some(s) = diagnostic.spans.first() {
            let range = (s.line, s.col_start, s.col_end);
            if self.earlier.contains(&range)
                || !self.reported.insert((range, diagnostic.message.clone()))
            {
                return;
            }
        }
        self.diagnostics.push(diagnostic);
    }

    fn check_fn(&mut self, f: &MirFn) {
        for p in &f.sig.params {
            self.check_param(p);
        }
        self.check_block(&f.locals, &f.body, true);
    }

    fn check_param(&mut self, p: &HirParam) {
        self.check_binding("Parameter", &p.name, &p.ty, p.span);
    }

    fn check_binding(&mut self, what: &str, name: &str, ty: &Ty, span: ByteSpan) {
        if let Some(found) = find_stored_scoped(ty) {
            let cap = found.capability;
            let path = found.path_text();
            self.report(
                &found,
                format!(
                    "{what} '{name}' cannot have type '{ty}': scope-bound '{cap}' ({path}) cannot be stored in {STORAGE}."
                ),
                span,
                format!("'{ty}' stores '{cap}' as {path}"),
            );
        }
    }

    /// `tail_is_return`: the block is a function body or a `task.scope` closure body.
    fn check_block(&mut self, locals: &[LocalInfo], block: &MirBlock, tail_is_return: bool) {
        for stmt in &block.stmts {
            self.check_stmt(locals, stmt);
        }
        if let Some(tail) = &block.tail_expr {
            self.check_expr(locals, tail, tail_is_return);
        }
    }

    fn check_stmt(&mut self, locals: &[LocalInfo], stmt: &MirStmt) {
        match stmt {
            MirStmt::Let {
                local_id, value, ..
            } => {
                let before = self.diagnostics.len();
                self.check_expr(locals, value, false);
                if self.diagnostics.len() == before
                    && let Some(local) = locals.get(local_id.0)
                {
                    self.check_binding("Variable", &local.name, &local.ty, local.decl_span);
                }
            }
            MirStmt::Assign { target, value, .. } => {
                self.check_expr(locals, target, false);
                let stored_place = find_stored_scoped(&target.ty).is_some();
                self.check_expr(locals, value, stored_place);
            }
            MirStmt::Return { value: Some(v), .. } => self.check_expr(locals, v, true),
            MirStmt::Return { value: None, .. } | MirStmt::Const(_) => {}
            MirStmt::Assert {
                condition, message, ..
            } => {
                self.check_expr(locals, condition, false);
                if let Some(m) = message {
                    self.check_expr(locals, m, false);
                }
            }
            MirStmt::While {
                condition, body, ..
            } => {
                self.check_expr(locals, condition, false);
                self.check_block(locals, body, false);
            }
            MirStmt::For { plan, body, .. } => {
                plan.visit_exprs(|e| self.check_expr(locals, e, false));
                self.check_block(locals, body, false);
            }
            MirStmt::Defer { body: e, .. } | MirStmt::Expr(e) => {
                self.check_expr(locals, e, false);
            }
        }
    }

    /// `covered`: another rule already reports `expr` itself (returned or assigned value).
    fn check_expr(&mut self, locals: &[LocalInfo], expr: &MirExpr, covered: bool) {
        match &expr.kind {
            MirExprKind::Block(b) | MirExprKind::AsyncBlock(b) => {
                return self.check_block(locals, b, covered);
            }
            MirExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.check_expr(locals, condition, false);
                self.check_block(locals, then_branch, covered);
                if let Some(e) = else_branch {
                    self.check_expr(locals, e, covered);
                }
                return;
            }
            MirExprKind::Match { scrutinee, arms } => {
                self.check_expr(locals, scrutinee, false);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.check_expr(locals, g, false);
                    }
                    self.check_expr(locals, &arm.body, covered);
                }
                return;
            }
            MirExprKind::Lambda { params, body } => {
                for p in params {
                    self.check_binding("Parameter", &p.name, &p.ty, p.span);
                }
                return self.check_expr(locals, body, false);
            }
            MirExprKind::Call {
                callee: MirCallee::ImportedFunction { module, name },
                args,
            } if module == "task" && name == "scope" => {
                // The closure's result is reported by the `task.scope` escape check (`E2044`).
                for a in args {
                    match &a.expr.kind {
                        MirExprKind::Lambda { params, body } => {
                            for p in params {
                                self.check_binding("Parameter", &p.name, &p.ty, p.span);
                            }
                            self.check_expr(locals, body, true);
                        }
                        _ => self.check_expr(locals, &a.expr, false),
                    }
                }
                return;
            }
            _ => {}
        }
        if !covered && let Some((found, operand)) = stored_operand(expr) {
            let cap = found.capability;
            let path = found.path_text();
            self.report(
                &found,
                format!(
                    "Cannot store scope-bound '{cap}' in a value of type '{}' ({path}): it cannot be stored in {STORAGE}.",
                    expr.ty
                ),
                operand.span,
                format!("'{cap}' would be stored as {path} of '{}'", expr.ty),
            );
        }
        visit_children(expr, &mut |child| self.check_expr(locals, child, false));
    }
}

/// The stored capability and the operand of a construction that stores a scope-bound operand
/// directly: `Some(v)`, `[h]`, `(v, 1)`, `{"k": v}`, `Holder { value: g }`, or a call
/// returning a storing type.
fn stored_operand(expr: &MirExpr) -> Option<(StoredScopedValue<'_>, &MirExpr)> {
    let found = find_stored_scoped(&expr.ty)?;
    let direct = |e: &&MirExpr| scoped_capability_kind(&e.ty).is_some();
    let operand = match &expr.kind {
        MirExprKind::ListLit(elems) | MirExprKind::TupleLit(elems) => elems.iter().find(direct),
        MirExprKind::MapLit(entries) => {
            entries.iter().flat_map(|e| [&e.key, &e.value]).find(direct)
        }
        // A generic record (`Holder { value: g }`); the escape checks report views and tasks
        // in record literals at the same span, so those are not reported twice.
        MirExprKind::StructLit { fields, .. } => fields.iter().map(|f| &f.value).find(direct),
        MirExprKind::Call { callee, args } => {
            let receiver = match callee {
                MirCallee::Method { receiver, .. } => Some(receiver.as_ref()),
                _ => None,
            };
            receiver
                .into_iter()
                .chain(args.iter().map(|a| &a.expr))
                .find(direct)
        }
        _ => None,
    }?;
    Some((found, operand))
}
