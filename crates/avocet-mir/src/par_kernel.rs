//! Scalar kernel patterns shared by the native backends.

use std::collections::BTreeSet;

use avocet_hir::{HirLambdaParam, LocalId};
use avocet_parser::{BinaryOp, UnaryOp};

use crate::{MirCallee, MirExpr, MirExprKind};

/// Collects the scalar kernel's free local bindings in local-ID order.
pub fn captured_locals(params: &[HirLambdaParam], body: &MirExpr) -> BTreeSet<usize> {
    let mut defined = params.iter().map(|param| param.local_id).collect();
    let mut referenced = BTreeSet::new();
    crate::promote::collect_expr_local_uses(body, &mut defined, &mut referenced);
    referenced
}

fn expr_uses_local(expr: &MirExpr, id: LocalId) -> bool {
    match &expr.kind {
        MirExprKind::Local(lid) => *lid == id,
        MirExprKind::Unary { operand, .. } | MirExprKind::Try(operand) => {
            expr_uses_local(operand, id)
        }
        MirExprKind::Binary { left, right, .. } => {
            expr_uses_local(left, id) || expr_uses_local(right, id)
        }
        MirExprKind::Call { callee, args } => {
            matches!(callee, MirCallee::BuiltinFloatUnary(_, receiver) if expr_uses_local(receiver, id))
                || args.iter().any(|a| expr_uses_local(&a.expr, id))
        }
        MirExprKind::Field { base, .. } => expr_uses_local(base, id),
        MirExprKind::Index { base, index } => {
            expr_uses_local(base, id) || expr_uses_local(index, id)
        }
        MirExprKind::Block(blk) => blk
            .tail_expr
            .as_ref()
            .is_some_and(|t| expr_uses_local(t, id)),
        _ => false,
    }
}

fn unwrap_tail_expr(expr: &MirExpr) -> &MirExpr {
    match &expr.kind {
        MirExprKind::Block(blk) if blk.stmts.is_empty() => blk
            .tail_expr
            .as_deref()
            .map(unwrap_tail_expr)
            .unwrap_or(expr),
        _ => expr,
    }
}

/// Matches `alpha * x + y` (or any commutative arrangement) returning `(alpha_expr, swapped)`.
pub fn match_scale_add_expr<'a>(
    body: &'a MirExpr,
    x_id: LocalId,
    y_id: LocalId,
) -> Option<(&'a MirExpr, bool)> {
    let body = unwrap_tail_expr(body);
    let MirExprKind::Binary {
        op: BinaryOp::Add,
        left,
        right,
        ..
    } = &body.kind
    else {
        return None;
    };
    let check_mul_and_other =
        |mul_side: &'a MirExpr, add_side: &'a MirExpr| -> Option<(&'a MirExpr, bool)> {
            let MirExprKind::Local(add_lid) = add_side.kind else {
                return None;
            };
            let MirExprKind::Binary {
                op: BinaryOp::Mul,
                left: ml,
                right: mr,
                ..
            } = &mul_side.kind
            else {
                return None;
            };
            let (target_mul_id, swapped) = if add_lid == y_id {
                (x_id, false)
            } else if add_lid == x_id {
                (y_id, true)
            } else {
                return None;
            };
            if matches!(mr.kind, MirExprKind::Local(lid) if lid == target_mul_id)
                && !expr_uses_local(ml, x_id)
                && !expr_uses_local(ml, y_id)
            {
                return Some((ml, swapped));
            }
            if matches!(ml.kind, MirExprKind::Local(lid) if lid == target_mul_id)
                && !expr_uses_local(mr, x_id)
                && !expr_uses_local(mr, y_id)
            {
                return Some((mr, swapped));
            }
            None
        };
    check_mul_and_other(left, right).or_else(|| check_mul_and_other(right, left))
}

/// Matches `x <op> y` returning `0:add, 1:sub, 2:mul, 3:div`.
pub fn match_zip_binop_expr(body: &MirExpr, x_id: LocalId, y_id: LocalId) -> Option<i64> {
    let body = unwrap_tail_expr(body);
    let MirExprKind::Binary {
        op, left, right, ..
    } = &body.kind
    else {
        return None;
    };
    let (MirExprKind::Local(l), MirExprKind::Local(r)) = (&left.kind, &right.kind) else {
        return None;
    };
    if *l == x_id && *r == y_id {
        match op {
            BinaryOp::Add => Some(0),
            BinaryOp::Sub => Some(1),
            BinaryOp::Mul => Some(2),
            BinaryOp::Div => Some(3),
            _ => None,
        }
    } else if *l == y_id && *r == x_id {
        match op {
            BinaryOp::Add => Some(0),
            BinaryOp::Mul => Some(2),
            _ => None,
        }
    } else {
        None
    }
}

/// Matches `alpha * x + beta`, `alpha * x`, or `x + beta`.
pub fn match_map_affine_expr(
    body: &MirExpr,
    x_id: LocalId,
) -> Option<(Option<&MirExpr>, Option<&MirExpr>)> {
    let body = unwrap_tail_expr(body);
    match &body.kind {
        MirExprKind::Binary {
            op: BinaryOp::Mul,
            left,
            right,
            ..
        } => {
            if matches!(right.kind, MirExprKind::Local(lid) if lid == x_id)
                && !expr_uses_local(left, x_id)
            {
                Some((Some(left), None))
            } else if matches!(left.kind, MirExprKind::Local(lid) if lid == x_id)
                && !expr_uses_local(right, x_id)
            {
                Some((Some(right), None))
            } else {
                None
            }
        }
        MirExprKind::Binary {
            op: BinaryOp::Add,
            left,
            right,
            ..
        } => {
            if matches!(left.kind, MirExprKind::Local(lid) if lid == x_id)
                && !expr_uses_local(right, x_id)
            {
                return Some((None, Some(right)));
            }
            if matches!(right.kind, MirExprKind::Local(lid) if lid == x_id)
                && !expr_uses_local(left, x_id)
            {
                return Some((None, Some(left)));
            }
            if let Some((alpha, None)) = match_map_affine_expr(left, x_id)
                && !expr_uses_local(right, x_id)
            {
                return Some((alpha, Some(right)));
            }
            if let Some((alpha, None)) = match_map_affine_expr(right, x_id)
                && !expr_uses_local(left, x_id)
            {
                return Some((alpha, Some(left)));
            }
            None
        }
        _ => None,
    }
}

/// Matches `acc + x` or `x + acc`.
pub fn match_reduce_add_expr(body: &MirExpr, acc_id: LocalId, x_id: LocalId) -> bool {
    let body = unwrap_tail_expr(body);
    matches!(
        &body.kind,
        MirExprKind::Binary {
            op: BinaryOp::Add,
            left,
            right,
            ..
        } if matches!(
            (&left.kind, &right.kind),
            (MirExprKind::Local(l), MirExprKind::Local(r))
                if (*l == acc_id && *r == x_id) || (*l == x_id && *r == acc_id)
        )
    )
}

/// True for floating-point expressions whose evaluation cannot trap.
pub fn float_kernel_without_traps(expr: &MirExpr) -> bool {
    expr.ty.is_float()
        && match &expr.kind {
            MirExprKind::Local(_) | MirExprKind::FloatLit(_) | MirExprKind::ConstRef { .. } => true,
            MirExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            } => float_kernel_without_traps(operand),
            MirExprKind::Binary {
                op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div,
                left,
                right,
                ..
            } => float_kernel_without_traps(left) && float_kernel_without_traps(right),
            MirExprKind::Call {
                callee: MirCallee::BuiltinFloatUnary(_, receiver),
                args,
            } => args.is_empty() && float_kernel_without_traps(receiver),
            MirExprKind::Block(block) if block.stmts.is_empty() => block
                .tail_expr
                .as_deref()
                .is_some_and(float_kernel_without_traps),
            _ => false,
        }
}
