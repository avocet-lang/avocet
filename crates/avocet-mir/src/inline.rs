//! Hot-Loop & Small-Helper Inlining MIR pass (Week 31).
//!
//! Inlines small, non-recursive, straight-line helper functions called inside hot loops
//! (`while` / `for` bodies) before Perceus RC insertion, FBIP reuse analysis, Escape Analysis,
//! and Cranelift/MLIR codegen.
//!
//! Benefits:
//! 1. Eliminates C-ABI call frame setup/teardown overhead inside tight numerical, sorting,
//!    and parsing loops (both Cranelift and MLIR/LLVM backends).
//! 2. Exposes helper-constructed structs/lists directly to `escape.rs` for zero-RC stack
//!    promotion in the caller frame.
//! 3. Exposes cross-helper `drop` + `StructInit` pairs to `fbip.rs` for in-place reuse.

use std::collections::HashMap;

use avocet_diag::SourceFile;
use avocet_hir::{BindingOrigin, FnId, FnSig, LocalId, LocalInfo, Ty};
use serde::{Deserialize, Serialize};

use crate::cfg_builder::CfgLoweringContext;
use crate::ffi_safety::visit_block_stmts;
use crate::mir::{
    MirBlock, MirCallArg, MirCallee, MirExpr, MirExprKind, MirFn, MirIterationPlan,
    MirIterationSource, MirMapEntry, MirMatchArm, MirProgram, MirRange, MirStmt, MirStringPart,
    MirStructLitField,
};

/// Maximum number of statements in a callee eligible for automatic hot-loop inlining.
pub const MAX_INLINE_STMTS: usize = 8;
/// Maximum expression AST node count in an inlinable callee to avoid code-size bloat.
pub const MAX_INLINE_EXPR_NODES: usize = 48;

/// Summary metrics collected by the MIR hot-loop inlining pass.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InliningStats {
    pub eligible_callees: usize,
    pub inlined_call_sites: usize,
    pub loop_inlined_sites: usize,
    /// Eligible callees declared with `@inline` (RFC-0020).
    #[serde(default)]
    pub hinted_callees: usize,
    /// Inlined call sites whose callee is declared with `@inline`.
    #[serde(default)]
    pub hinted_inlined_sites: usize,
}

/// Call sites inlined into one caller body.
#[derive(Default)]
struct SiteCounts {
    sites: usize,
    loop_sites: usize,
    hinted_sites: usize,
}

impl InliningStats {
    fn add(&mut self, counts: &SiteCounts) {
        self.inlined_call_sites += counts.sites;
        self.loop_inlined_sites += counts.loop_sites;
        self.hinted_inlined_sites += counts.hinted_sites;
    }
}

#[derive(Clone)]
struct InlineTemplate {
    params: Vec<LocalInfo>,
    extra_locals: Vec<LocalInfo>,
    prefix_stmts: Vec<MirStmt>,
    result_expr: MirExpr,
    /// The callee is declared with `@inline`: its call sites outside loops are inlined too.
    hinted: bool,
}

/// Runs hot-loop inlining across all functions, impl methods, and inline tests in `program`.
///
/// Only call sites nested inside `while` / `for` loops are inlined when `loop_only == true`
/// (preserving non-loop function boundaries and stack traces), while `loop_only == false`
/// aggressively inlines eligible small helpers at every call site (used for Release tuning).
pub fn run_hot_inlining_pass(
    source: &SourceFile,
    program: &mut MirProgram,
    loop_only: bool,
) -> InliningStats {
    let mut templates: HashMap<usize, InlineTemplate> = HashMap::new();
    for (idx, f) in program.functions.iter().enumerate() {
        if let Some(tpl) = build_inline_template(FnId(idx), f) {
            templates.insert(idx, tpl);
        }
    }

    let mut stats = InliningStats {
        eligible_callees: templates.len(),
        hinted_callees: templates.values().filter(|tpl| tpl.hinted).count(),
        ..InliningStats::default()
    };
    if templates.is_empty() {
        program.inlining_stats = stats.clone();
        return stats;
    }

    let fn_sigs: Vec<FnSig> = program.functions.iter().map(|f| f.sig.clone()).collect();
    let cfg_ctx = CfgLoweringContext::new(
        source,
        &fn_sigs,
        &program.structs,
        &program.enums,
        (&program.imported_structs, &program.imported_enums),
        &program.invariant_fns,
    );

    // Inline into top-level functions (never inline a function into itself).
    for fn_idx in 0..program.functions.len() {
        let mut caller_locals = program.functions[fn_idx].locals.clone();
        let mut body = program.functions[fn_idx].body.clone();
        let mut counts = SiteCounts::default();

        inline_in_block(
            &mut body,
            &mut caller_locals,
            &templates,
            Some(fn_idx),
            0,
            loop_only,
            &mut counts,
        );

        if counts.sites > 0 {
            let f = &mut program.functions[fn_idx];
            f.locals = caller_locals;
            f.body = body;
            f.cfg =
                cfg_ctx.build_fn_cfg(f.sig.name.clone(), &f.sig, &f.locals, &f.contracts, &f.body);
            stats.add(&counts);
        }
    }

    // Inline into impl methods.
    for imp in &mut program.impls {
        for m in &mut imp.methods {
            let mut caller_locals = m.locals.clone();
            let mut body = m.body.clone();
            let mut counts = SiteCounts::default();

            inline_in_block(
                &mut body,
                &mut caller_locals,
                &templates,
                None,
                0,
                loop_only,
                &mut counts,
            );

            if counts.sites > 0 {
                m.locals = caller_locals;
                m.body = body;
                m.cfg = cfg_ctx.build_fn_cfg(
                    m.cfg.name.clone(),
                    &m.sig,
                    &m.locals,
                    &m.contracts,
                    &m.body,
                );
                stats.add(&counts);
            }
        }
    }

    // Inline into inline tests (only loop calls so non-loop test call sites keep exact traces).
    for t in &mut program.tests {
        let mut caller_locals = t.locals.clone();
        let mut body = t.body.clone();
        let mut counts = SiteCounts::default();

        inline_in_block(
            &mut body,
            &mut caller_locals,
            &templates,
            None,
            0,
            true,
            &mut counts,
        );

        if counts.sites > 0 {
            t.locals = caller_locals;
            t.body = body;
            t.cfg = cfg_ctx.build_test_cfg(&t.name, &t.locals, &t.body);
            stats.add(&counts);
        }
    }

    program.inlining_stats = stats.clone();
    stats
}

fn build_inline_template(fn_id: FnId, f: &MirFn) -> Option<InlineTemplate> {
    if f.sig.name == "main"
        || f.sig.is_async
        || !f.sig.generic_params.is_empty()
        || !f.contracts.is_empty()
        || f.sig.params.iter().any(|p| p.is_mut)
    {
        return None;
    }

    // Preserve dedicated FBIP functional updaters (`fn f(x: Node, ...) -> Node`) so
    // Perceus `drop_reuse` + `alloc_at` in-place codegen runs on their dedicated CFG.
    if let Ty::Named { name: ret_name, .. } = &f.sig.return_type
        && f.sig
            .params
            .iter()
            .any(|p| matches!(&p.ty, Ty::Named { name, .. } if name == ret_name))
    {
        return None;
    }

    if f.body.stmts.len() > MAX_INLINE_STMTS {
        return None;
    }

    let mut expr_nodes = 0usize;
    if !block_is_inlinable(&f.body, fn_id, &mut expr_nodes) || expr_nodes > MAX_INLINE_EXPR_NODES {
        return None;
    }

    // Extract `(prefix_stmts, result_expr)` from either:
    //  (1) `stmts` ending in `Return { value: Some(e) }` with `tail_expr == None`
    //  (2) `stmts` with no `Return` and `tail_expr == Some(e)`
    let (prefix_stmts, result_expr) = if let Some(tail) = &f.body.tail_expr {
        if f.body.stmts.iter().any(stmt_contains_return) {
            return None;
        }
        // A tail `if` whose branches `return` is the same shape as the statement form below.
        let result = if expr_contains_return(tail) {
            normalize_returning_if_expr(tail)?
        } else {
            (**tail).clone()
        };
        (f.body.stmts.clone(), result)
    } else if let Some((last, prefix)) = f.body.stmts.split_last() {
        if prefix.iter().any(stmt_contains_return) {
            return None;
        }
        match last {
            MirStmt::Return { value: Some(e), .. } => (prefix.to_vec(), e.clone()),
            MirStmt::Expr(e) => {
                // Support `if cond { return a } else { return b }` tail pattern.
                let normalized = normalize_returning_if_expr(e)?;
                (prefix.to_vec(), normalized)
            }
            _ => return None,
        }
    } else {
        return None;
    };

    // Every `return` must have become the template's result: one left in the inlined code
    // would return from the caller.
    if prefix_stmts.iter().any(stmt_contains_return) || expr_contains_return(&result_expr) {
        return None;
    }

    let param_count = f.sig.params.len();
    if f.locals.len() < param_count {
        return None;
    }
    let params = f.locals[..param_count].to_vec();
    let extra_locals = f.locals[param_count..].to_vec();

    Some(InlineTemplate {
        params,
        extra_locals,
        prefix_stmts,
        result_expr,
        hinted: f.sig.inline_hint,
    })
}

fn normalize_returning_if_expr(expr: &MirExpr) -> Option<MirExpr> {
    let MirExprKind::If {
        condition,
        then_branch,
        else_branch: Some(else_box),
    } = &expr.kind
    else {
        return None;
    };
    let then_norm = normalize_returning_branch(then_branch)?;
    let else_norm = match &else_box.kind {
        MirExprKind::Block(b) => {
            let nb = normalize_returning_branch(b)?;
            MirExpr {
                ty: nb.ty.clone(),
                span: else_box.span,
                kind: MirExprKind::Block(nb),
            }
        }
        MirExprKind::If { .. } => normalize_returning_if_expr(else_box)?,
        _ => return None,
    };
    Some(MirExpr {
        ty: then_norm.ty.clone(),
        span: expr.span,
        kind: MirExprKind::If {
            condition: condition.clone(),
            then_branch: then_norm,
            else_branch: Some(Box::new(else_norm)),
        },
    })
}

fn normalize_returning_branch(block: &MirBlock) -> Option<MirBlock> {
    if let Some(tail) = &block.tail_expr {
        if block.stmts.iter().any(stmt_contains_return) {
            return None;
        }
        let tail = if expr_contains_return(tail) {
            Box::new(normalize_returning_if_expr(tail)?)
        } else {
            tail.clone()
        };
        return Some(MirBlock {
            stmts: block.stmts.clone(),
            ty: tail.ty.clone(),
            tail_expr: Some(tail),
            span: block.span,
        });
    }
    let (last, prefix) = block.stmts.split_last()?;
    if prefix.iter().any(stmt_contains_return) {
        return None;
    }
    if let MirStmt::Return { value: Some(e), .. } = last {
        Some(MirBlock {
            stmts: prefix.to_vec(),
            tail_expr: Some(Box::new(e.clone())),
            ty: e.ty.clone(),
            span: block.span,
        })
    } else {
        None
    }
}

/// Whether `stmt` is or contains a `return`, at any depth (block tails, branches, nested
/// expressions). An inlined `return` would leave the caller, so a template must have none.
fn stmt_contains_return(stmt: &MirStmt) -> bool {
    let block = MirBlock {
        stmts: vec![stmt.clone()],
        tail_expr: None,
        ty: Ty::Unit,
        span: avocet_diag::ByteSpan::default(),
    };
    block_contains_return(&block)
}

fn expr_contains_return(expr: &MirExpr) -> bool {
    let block = MirBlock {
        stmts: Vec::new(),
        tail_expr: Some(Box::new(expr.clone())),
        ty: expr.ty.clone(),
        span: expr.span,
    };
    block_contains_return(&block)
}

fn block_contains_return(block: &MirBlock) -> bool {
    let mut found = false;
    visit_block_stmts(block, &mut |stmt| {
        found |= matches!(stmt, MirStmt::Return { .. });
    });
    found
}

fn block_is_inlinable(block: &MirBlock, self_id: FnId, nodes: &mut usize) -> bool {
    for stmt in &block.stmts {
        match stmt {
            MirStmt::Let { value, .. } => {
                if !expr_is_inlinable(value, self_id, nodes) {
                    return false;
                }
            }
            MirStmt::Assign { target, value, .. } => {
                if !expr_is_inlinable(target, self_id, nodes)
                    || !expr_is_inlinable(value, self_id, nodes)
                {
                    return false;
                }
            }
            MirStmt::Return { value: Some(v), .. } | MirStmt::Expr(v) => {
                if !expr_is_inlinable(v, self_id, nodes) {
                    return false;
                }
            }
            // Disallow loops, defers, asserts, consts, and bare returns inside tiny inline helpers.
            MirStmt::Return { value: None, .. }
            | MirStmt::While { .. }
            | MirStmt::For { .. }
            | MirStmt::Defer { .. }
            | MirStmt::Assert { .. }
            | MirStmt::Const(_) => return false,
        }
    }
    if let Some(tail) = &block.tail_expr
        && !expr_is_inlinable(tail, self_id, nodes)
    {
        return false;
    }
    true
}

fn expr_is_inlinable(expr: &MirExpr, self_id: FnId, nodes: &mut usize) -> bool {
    *nodes += 1;
    if *nodes > MAX_INLINE_EXPR_NODES {
        return false;
    }
    match &expr.kind {
        MirExprKind::IntLit(_)
        | MirExprKind::FloatLit(_)
        | MirExprKind::StringLit(_)
        | MirExprKind::BoolLit(_)
        | MirExprKind::NoneLit
        | MirExprKind::Local(_)
        | MirExprKind::ConstRef { .. }
        | MirExprKind::EnumVariant { .. } => true,
        MirExprKind::Unary { operand, .. } => expr_is_inlinable(operand, self_id, nodes),
        MirExprKind::Binary { left, right, .. } => {
            expr_is_inlinable(left, self_id, nodes) && expr_is_inlinable(right, self_id, nodes)
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            expr_is_inlinable(condition, self_id, nodes)
                && block_is_inlinable(then_branch, self_id, nodes)
                && else_branch
                    .as_deref()
                    .is_none_or(|e| expr_is_inlinable(e, self_id, nodes))
        }
        MirExprKind::Block(b) => block_is_inlinable(b, self_id, nodes),
        MirExprKind::StructLit { fields, .. } => fields
            .iter()
            .all(|f| expr_is_inlinable(&f.value, self_id, nodes)),
        MirExprKind::Field { base, .. } => expr_is_inlinable(base, self_id, nodes),
        MirExprKind::ListLit(es) | MirExprKind::TupleLit(es) => {
            es.iter().all(|e| expr_is_inlinable(e, self_id, nodes))
        }
        MirExprKind::Index { base, index } => {
            expr_is_inlinable(base, self_id, nodes) && expr_is_inlinable(index, self_id, nodes)
        }
        MirExprKind::Call { callee, args } => {
            // Avoid recursion and mut-arg calls inside inlined templates.
            if matches!(callee, MirCallee::Function(id) if *id == self_id) {
                return false;
            }
            if matches!(
                callee,
                MirCallee::Dynamic(_)
                    | MirCallee::BuiltinPrint { .. }
                    | MirCallee::ImportedFunction { .. }
            ) {
                return false;
            }
            if args.iter().any(|a| a.pass_by_mut) {
                return false;
            }
            if let MirCallee::Method {
                receiver,
                is_mut_self,
                ..
            } = callee
                && (*is_mut_self || !expr_is_inlinable(receiver, self_id, nodes))
            {
                return false;
            }
            if let MirCallee::BuiltinFloatUnary(_, receiver)
            | MirCallee::BuiltinFloatMinMax { receiver, .. } = callee
                && !expr_is_inlinable(receiver, self_id, nodes)
            {
                return false;
            }
            args.iter()
                .all(|a| expr_is_inlinable(&a.expr, self_id, nodes))
        }
        // Keep lambdas, match patterns, try, async blocks, and string interp out of tiny templates.
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn inline_in_block(
    block: &mut MirBlock,
    caller_locals: &mut Vec<LocalInfo>,
    templates: &HashMap<usize, InlineTemplate>,
    self_fn_idx: Option<usize>,
    loop_depth: usize,
    loop_only: bool,
    counts: &mut SiteCounts,
) {
    for stmt in &mut block.stmts {
        match stmt {
            MirStmt::Let { value, .. } => {
                inline_in_expr(
                    value,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
            }
            MirStmt::Assign { target, value, .. } => {
                inline_in_expr(
                    target,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
                inline_in_expr(
                    value,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
            }
            MirStmt::Return { value: Some(v), .. } | MirStmt::Expr(v) => {
                inline_in_expr(
                    v,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
            }
            MirStmt::Assert {
                condition, message, ..
            } => {
                inline_in_expr(
                    condition,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
                if let Some(m) = message {
                    inline_in_expr(
                        m,
                        caller_locals,
                        templates,
                        self_fn_idx,
                        loop_depth,
                        loop_only,
                        counts,
                    );
                }
            }
            MirStmt::While {
                condition, body, ..
            } => {
                inline_in_expr(
                    condition,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth + 1,
                    loop_only,
                    counts,
                );
                inline_in_block(
                    body,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth + 1,
                    loop_only,
                    counts,
                );
            }
            MirStmt::For { plan, body, .. } => {
                plan.visit_exprs_mut(|expr| {
                    inline_in_expr(
                        expr,
                        caller_locals,
                        templates,
                        self_fn_idx,
                        loop_depth,
                        loop_only,
                        counts,
                    )
                });
                inline_in_block(
                    body,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth + 1,
                    loop_only,
                    counts,
                );
            }
            MirStmt::Defer { body, .. } => {
                inline_in_expr(
                    body,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
            }
            MirStmt::Return { value: None, .. } | MirStmt::Const(_) => {}
        }
    }
    if let Some(tail) = &mut block.tail_expr {
        inline_in_expr(
            tail,
            caller_locals,
            templates,
            self_fn_idx,
            loop_depth,
            loop_only,
            counts,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn inline_in_expr(
    expr: &mut MirExpr,
    caller_locals: &mut Vec<LocalInfo>,
    templates: &HashMap<usize, InlineTemplate>,
    self_fn_idx: Option<usize>,
    loop_depth: usize,
    loop_only: bool,
    counts: &mut SiteCounts,
) {
    // First recursively inline arguments / nested sub-expressions bottom-up.
    match &mut expr.kind {
        MirExprKind::Unary { operand, .. } | MirExprKind::Try(operand) => {
            inline_in_expr(
                operand,
                caller_locals,
                templates,
                self_fn_idx,
                loop_depth,
                loop_only,
                counts,
            );
        }
        MirExprKind::Binary { left, right, .. } => {
            inline_in_expr(
                left,
                caller_locals,
                templates,
                self_fn_idx,
                loop_depth,
                loop_only,
                counts,
            );
            inline_in_expr(
                right,
                caller_locals,
                templates,
                self_fn_idx,
                loop_depth,
                loop_only,
                counts,
            );
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            inline_in_expr(
                condition,
                caller_locals,
                templates,
                self_fn_idx,
                loop_depth,
                loop_only,
                counts,
            );
            inline_in_block(
                then_branch,
                caller_locals,
                templates,
                self_fn_idx,
                loop_depth,
                loop_only,
                counts,
            );
            if let Some(eb) = else_branch {
                inline_in_expr(
                    eb,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
            }
        }
        MirExprKind::Block(b) | MirExprKind::AsyncBlock(b) => {
            inline_in_block(
                b,
                caller_locals,
                templates,
                self_fn_idx,
                loop_depth,
                loop_only,
                counts,
            );
        }
        MirExprKind::StructLit { fields, .. } => {
            for f in fields {
                inline_in_expr(
                    &mut f.value,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
            }
        }
        MirExprKind::Field { base, .. } => {
            inline_in_expr(
                base,
                caller_locals,
                templates,
                self_fn_idx,
                loop_depth,
                loop_only,
                counts,
            );
        }
        MirExprKind::ListLit(es) | MirExprKind::TupleLit(es) => {
            for e in es {
                inline_in_expr(
                    e,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
            }
        }
        MirExprKind::MapLit(entries) => {
            for e in entries {
                inline_in_expr(
                    &mut e.key,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
                inline_in_expr(
                    &mut e.value,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
            }
        }
        MirExprKind::Index { base, index } => {
            inline_in_expr(
                base,
                caller_locals,
                templates,
                self_fn_idx,
                loop_depth,
                loop_only,
                counts,
            );
            inline_in_expr(
                index,
                caller_locals,
                templates,
                self_fn_idx,
                loop_depth,
                loop_only,
                counts,
            );
        }
        MirExprKind::Match { scrutinee, arms } => {
            inline_in_expr(
                scrutinee,
                caller_locals,
                templates,
                self_fn_idx,
                loop_depth,
                loop_only,
                counts,
            );
            for arm in arms {
                if let Some(g) = &mut arm.guard {
                    inline_in_expr(
                        g,
                        caller_locals,
                        templates,
                        self_fn_idx,
                        loop_depth,
                        loop_only,
                        counts,
                    );
                }
                inline_in_expr(
                    &mut arm.body,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
            }
        }
        MirExprKind::StringInterp(parts) => {
            for p in parts {
                if let MirStringPart::Expr { expr: e, .. } = p {
                    inline_in_expr(
                        e,
                        caller_locals,
                        templates,
                        self_fn_idx,
                        loop_depth,
                        loop_only,
                        counts,
                    );
                }
            }
        }
        MirExprKind::Call { callee, args } => {
            if let MirCallee::Method { receiver, .. }
            | MirCallee::BuiltinFloatUnary(_, receiver)
            | MirCallee::BuiltinFloatMinMax { receiver, .. } = callee
            {
                inline_in_expr(
                    receiver,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
            } else if let MirCallee::Dynamic(inner) = callee {
                inline_in_expr(
                    inner,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
            }
            for a in args {
                inline_in_expr(
                    &mut a.expr,
                    caller_locals,
                    templates,
                    self_fn_idx,
                    loop_depth,
                    loop_only,
                    counts,
                );
            }
        }
        _ => {}
    }

    // Now check if this node itself is an inlinable call!
    let callee_idx = match &expr.kind {
        MirExprKind::Call {
            callee: MirCallee::Function(FnId(idx)),
            args,
        } if Some(*idx) != self_fn_idx && !args.iter().any(|a| a.pass_by_mut) => Some(*idx),
        _ => None,
    };

    let Some(idx) = callee_idx else {
        return;
    };
    let Some(tpl) = templates.get(&idx) else {
        return;
    };
    // `@inline` widens the candidate call sites only; eligibility is still decided by
    // `build_inline_template`.
    if loop_only && loop_depth == 0 && !tpl.hinted {
        return;
    }

    let MirExprKind::Call { args, .. } = &expr.kind else {
        return;
    };
    if args.len() != tpl.params.len() {
        return;
    }

    // Allocate fresh caller locals for every parameter & body local of the callee.
    let mut local_remap: HashMap<usize, LocalId> = HashMap::new();
    let mut stmts: Vec<MirStmt> = Vec::with_capacity(tpl.params.len() + tpl.prefix_stmts.len());

    for (p_info, arg) in tpl.params.iter().zip(args.iter()) {
        let new_id = LocalId(caller_locals.len());
        local_remap.insert(p_info.id.0, new_id);
        caller_locals.push(LocalInfo {
            id: new_id,
            name: format!("__inl_{}_{}", p_info.name, new_id.0),
            ty: p_info.ty.clone(),
            is_mut: p_info.is_mut,
            origin: BindingOrigin::Let {
                insert_mut_at: arg.span.start,
            },
            decl_span: arg.span,
            borrowed: false,
            inline_arg: crate::needs_rc(&p_info.ty),
        });
        stmts.push(MirStmt::Let {
            local_id: new_id,
            value: arg.expr.clone(),
            span: arg.span,
        });
    }

    for l_info in &tpl.extra_locals {
        let new_id = LocalId(caller_locals.len());
        local_remap.insert(l_info.id.0, new_id);
        caller_locals.push(LocalInfo {
            id: new_id,
            name: format!("__inl_{}_{}", l_info.name, new_id.0),
            ty: l_info.ty.clone(),
            is_mut: l_info.is_mut,
            origin: BindingOrigin::Let {
                insert_mut_at: expr.span.start,
            },
            decl_span: expr.span,
            // The borrowed element's list is remapped with it and keeps the same lifetime.
            borrowed: l_info.borrowed,
            inline_arg: l_info.inline_arg,
        });
    }

    for s in &tpl.prefix_stmts {
        stmts.push(remap_stmt(s, &local_remap));
    }
    let tail_expr = remap_expr(&tpl.result_expr, &local_remap);
    let block_ty = if expr.ty == Ty::Error {
        tail_expr.ty.clone()
    } else {
        expr.ty.clone()
    };

    expr.kind = MirExprKind::Block(MirBlock {
        stmts,
        tail_expr: Some(Box::new(tail_expr)),
        ty: block_ty,
        span: expr.span,
    });
    counts.sites += 1;
    if loop_depth > 0 {
        counts.loop_sites += 1;
    }
    if tpl.hinted {
        counts.hinted_sites += 1;
    }
}

fn remap_block(block: &MirBlock, map: &HashMap<usize, LocalId>) -> MirBlock {
    MirBlock {
        stmts: block.stmts.iter().map(|s| remap_stmt(s, map)).collect(),
        tail_expr: block
            .tail_expr
            .as_deref()
            .map(|e| Box::new(remap_expr(e, map))),
        ty: block.ty.clone(),
        span: block.span,
    }
}

fn remap_iteration_plan(
    plan: &MirIterationPlan,
    map: &HashMap<usize, LocalId>,
) -> MirIterationPlan {
    let source = match &plan.source {
        MirIterationSource::Expression(expr) => {
            MirIterationSource::Expression(remap_expr(expr, map))
        }
        MirIterationSource::Range(range) => MirIterationSource::Range(MirRange {
            start: remap_expr(&range.start, map),
            end: remap_expr(&range.end, map),
            step: range.step.as_ref().map(|step| remap_expr(step, map)),
            ty: range.ty.clone(),
            span: range.span,
        }),
    };
    MirIterationPlan {
        source,
        item_type: plan.item_type.clone(),
        order: plan.order,
        access: plan.access,
        effects: plan.effects.clone(),
        adapters: plan.adapters.clone(),
    }
}

fn remap_stmt(stmt: &MirStmt, map: &HashMap<usize, LocalId>) -> MirStmt {
    match stmt {
        MirStmt::Let {
            local_id,
            value,
            span,
        } => MirStmt::Let {
            local_id: map.get(&local_id.0).copied().unwrap_or(*local_id),
            value: remap_expr(value, map),
            span: *span,
        },
        MirStmt::Assign {
            target,
            op,
            value,
            span,
        } => MirStmt::Assign {
            target: remap_expr(target, map),
            op: *op,
            value: remap_expr(value, map),
            span: *span,
        },
        MirStmt::Return { value, span } => MirStmt::Return {
            value: value.as_ref().map(|v| remap_expr(v, map)),
            span: *span,
        },
        MirStmt::Expr(e) => MirStmt::Expr(remap_expr(e, map)),
        MirStmt::Assert {
            condition,
            message,
            span,
        } => MirStmt::Assert {
            condition: remap_expr(condition, map),
            message: message.as_ref().map(|m| remap_expr(m, map)),
            span: *span,
        },
        MirStmt::While {
            condition,
            body,
            span,
        } => MirStmt::While {
            condition: remap_expr(condition, map),
            body: remap_block(body, map),
            span: *span,
        },
        MirStmt::For {
            pattern,
            plan,
            body,
            span,
        } => MirStmt::For {
            pattern: pattern.clone(),
            plan: remap_iteration_plan(plan, map),
            body: remap_block(body, map),
            span: *span,
        },
        MirStmt::Defer { body, span } => MirStmt::Defer {
            body: remap_expr(body, map),
            span: *span,
        },
        MirStmt::Const(c) => MirStmt::Const(c.clone()),
    }
}

fn remap_expr(expr: &MirExpr, map: &HashMap<usize, LocalId>) -> MirExpr {
    let kind = match &expr.kind {
        MirExprKind::Local(id) => MirExprKind::Local(map.get(&id.0).copied().unwrap_or(*id)),
        MirExprKind::Unary { op, operand } => MirExprKind::Unary {
            op: *op,
            operand: Box::new(remap_expr(operand, map)),
        },
        MirExprKind::Binary {
            op,
            left,
            right,
            value_eq_plan,
            value_eq_requirement,
        } => MirExprKind::Binary {
            op: *op,
            left: Box::new(remap_expr(left, map)),
            right: Box::new(remap_expr(right, map)),
            value_eq_plan: value_eq_plan.clone(),
            value_eq_requirement: value_eq_requirement.clone(),
        },
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => MirExprKind::If {
            condition: Box::new(remap_expr(condition, map)),
            then_branch: remap_block(then_branch, map),
            else_branch: else_branch.as_deref().map(|e| Box::new(remap_expr(e, map))),
        },
        MirExprKind::Block(b) => MirExprKind::Block(remap_block(b, map)),
        MirExprKind::AsyncBlock(b) => MirExprKind::AsyncBlock(remap_block(b, map)),
        MirExprKind::StructLit {
            struct_id,
            enum_variant,
            fields,
        } => MirExprKind::StructLit {
            struct_id: *struct_id,
            enum_variant: enum_variant.clone(),
            fields: fields
                .iter()
                .map(|f| MirStructLitField {
                    name: f.name.clone(),
                    value: remap_expr(&f.value, map),
                    span: f.span,
                })
                .collect(),
        },
        MirExprKind::Field { base, field } => MirExprKind::Field {
            base: Box::new(remap_expr(base, map)),
            field: field.clone(),
        },
        MirExprKind::ListLit(es) => {
            MirExprKind::ListLit(es.iter().map(|e| remap_expr(e, map)).collect())
        }
        MirExprKind::TupleLit(es) => {
            MirExprKind::TupleLit(es.iter().map(|e| remap_expr(e, map)).collect())
        }
        MirExprKind::MapLit(entries) => MirExprKind::MapLit(
            entries
                .iter()
                .map(|e| MirMapEntry {
                    key: remap_expr(&e.key, map),
                    value: remap_expr(&e.value, map),
                    span: e.span,
                })
                .collect(),
        ),
        MirExprKind::Index { base, index } => MirExprKind::Index {
            base: Box::new(remap_expr(base, map)),
            index: Box::new(remap_expr(index, map)),
        },
        MirExprKind::Call { callee, args } => {
            let new_callee = match callee {
                MirCallee::Method {
                    receiver,
                    method,
                    is_mut_self,
                } => MirCallee::Method {
                    receiver: Box::new(remap_expr(receiver, map)),
                    method: method.clone(),
                    is_mut_self: *is_mut_self,
                },
                MirCallee::Dynamic(inner) => MirCallee::Dynamic(Box::new(remap_expr(inner, map))),
                MirCallee::BuiltinFloatUnary(op, receiver) => {
                    MirCallee::BuiltinFloatUnary(*op, Box::new(remap_expr(receiver, map)))
                }
                MirCallee::BuiltinFloatMinMax { receiver, is_max } => {
                    MirCallee::BuiltinFloatMinMax {
                        receiver: Box::new(remap_expr(receiver, map)),
                        is_max: *is_max,
                    }
                }
                other @ (MirCallee::Function(_)
                | MirCallee::ImportedFunction { .. }
                | MirCallee::BuiltinCast(_)
                | MirCallee::BuiltinPrint { .. }
                | MirCallee::BuiltinOk
                | MirCallee::BuiltinErr
                | MirCallee::BuiltinSome) => other.clone(),
            };
            MirExprKind::Call {
                callee: new_callee,
                args: args
                    .iter()
                    .map(|a| MirCallArg {
                        expr: remap_expr(&a.expr, map),
                        pass_by_mut: a.pass_by_mut,
                        span: a.span,
                    })
                    .collect(),
            }
        }
        MirExprKind::Try(inner) => MirExprKind::Try(Box::new(remap_expr(inner, map))),
        MirExprKind::Match { scrutinee, arms } => MirExprKind::Match {
            scrutinee: Box::new(remap_expr(scrutinee, map)),
            arms: arms
                .iter()
                .map(|a| MirMatchArm {
                    pattern: a.pattern.clone(),
                    guard: a.guard.as_ref().map(|g| remap_expr(g, map)),
                    body: remap_expr(&a.body, map),
                    span: a.span,
                })
                .collect(),
        },
        other => other.clone(),
    };
    MirExpr {
        kind,
        ty: expr.ty.clone(),
        span: expr.span,
    }
}
