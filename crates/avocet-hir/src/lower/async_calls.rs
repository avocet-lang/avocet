//! `E4029`: every call of an async function is awaited.
//!
//! A task that is already cancelled does not run the body of an async function it calls. Only
//! the check after `await` ends the task before it reads the missing result, so a call without
//! `await` would hand out a value that was never made. The rule covers `async fn` declarations,
//! the async functions of the standard library, `task.scope` and `task.timeout`.
//!
//! In `s.spawn(|| f(x))`, `task.scope(|s| f(s))` and `task.timeout(ms, || f(x))` the call is the
//! whole body of the task. The task awaits it, as if the closure said `|| async { await f(x) }`.

use avocet_diag::{ByteSpan, Diagnostic, ErrorCode, Patch, SpanRole};
use avocet_parser as ast;

use super::BodyChecker;
use crate::hir::{HirExpr, HirExprKind};
use crate::ty::Ty;

impl BodyChecker<'_, '_> {
    /// Checks a call and reports it when it calls an async function without `await`.
    pub(super) fn check_awaited_call(
        &mut self,
        callee: &ast::Expr,
        generic_args: &[ast::TypeExpr],
        args: &[ast::Expr],
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> HirExpr {
        let awaited = self.awaited_call.take_if(|call| *call == span).is_some();
        let task_body = self.task_body_call.take_if(|call| *call == span).is_some();
        // Calls in the arguments resolve their own callees.
        let outer = self.async_callee.take();
        let call = self.check_call(callee, generic_args, args, expect_ty, span);
        let Some(name) = std::mem::replace(&mut self.async_callee, outer) else {
            return call;
        };
        if awaited {
            return call;
        }
        if task_body {
            let ty = call.ty.clone();
            return HirExpr {
                kind: HirExprKind::Unary {
                    op: ast::UnaryOp::Await,
                    operand: Box::new(call),
                },
                ty,
                span,
            };
        }
        self.report_missing_await(&name, span);
        call
    }

    /// Checks the closure given to `spawn`, `task.scope` or `task.timeout`.
    pub(super) fn check_task_body(&mut self, arg: &ast::Expr, expect_ty: Option<&Ty>) -> HirExpr {
        self.task_body_call = match &arg.kind {
            ast::ExprKind::Lambda { body, .. } => Some(body.span),
            // `f<i64>` becomes a closure whose body has the span of the whole expression.
            ast::ExprKind::Instantiate { .. } => Some(arg.span),
            _ => None,
        };
        let checked = self.check_expr(arg, expect_ty);
        self.task_body_call = None;
        checked
    }

    pub(super) fn report_async_value(&mut self, name: &str, span: ByteSpan) {
        self.lowerer.emit_error(
            ErrorCode::E4029,
            format!("Async function '{name}' cannot be used as a value."),
            span,
            format!("call it with 'await {name}(...)', or start a task with '|| {name}(...)'"),
        );
    }

    fn report_missing_await(&mut self, name: &str, span: ByteSpan) {
        let can_await = self.async_depth > 0;
        let label = if can_await {
            format!("write 'await {name}(...)'")
        } else {
            format!("make the enclosing function 'async' and write 'await {name}(...)'")
        };
        let source = self.lowerer.source;
        let mut diagnostic = Diagnostic::builder(
            ErrorCode::E4029,
            format!("Async function '{name}' is called without 'await'."),
        )
        .with_span(source.diagnostic_span(span, SpanRole::Primary, Some(label), true));
        if can_await {
            diagnostic = diagnostic.with_patch(Patch {
                patch_id: String::new(),
                title: format!("Await '{name}'"),
                strategy: "insert_await".to_string(),
                confidence: 0.95,
                safe_auto_apply: true,
                hint: Some("The call already waited for its result.".to_string()),
                edits: await_edits(source, span)
                    .into_iter()
                    .map(|(at, text)| source.text_edit(ByteSpan::point(at), text))
                    .collect(),
            });
        }
        self.lowerer.diagnostics.push(diagnostic.build());
    }
}

/// The insertions that await the call at `span`. `await` binds looser than `.`, `[]` and `?`,
/// so an operand of one of them needs parentheses; `await f()?` awaits before it propagates.
fn await_edits(source: &avocet_diag::SourceFile, span: ByteSpan) -> Vec<(usize, &'static str)> {
    let text = source.slice(ByteSpan::new(span.end, source.content().len()));
    let mut end = span.end;
    let mut rest = text;
    if rest.starts_with('?') && !rest.starts_with("??") {
        end += 1;
        rest = &rest[1..];
    }
    // A method chain can continue on the next line.
    if rest.starts_with(['[', '(']) || rest.trim_start().starts_with('.') || rest.starts_with('?') {
        vec![(span.start, "(await "), (end, ")")]
    } else {
        vec![(span.start, "await ")]
    }
}
