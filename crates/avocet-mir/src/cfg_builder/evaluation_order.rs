//! Decides when an operand must be read before the operands after it run.
//!
//! Lowering names a variable, field or element as a `MirPlace` and reads it at the instruction
//! that uses it. These checks find the later operands that would make that read too late.

use avocet_hir::{LocalId, Ty};

use crate::cfg::{MirOperand, MirPlace};
use crate::ffi_safety::{visit_block_stmts, visit_children};
use crate::mir::{MUTATING_METHODS, MirCallee, MirExpr, MirExprKind, MirStmt, RootPlace};

/// Whether `place` must be read before the expressions in `later` run: one of them can assign to
/// a variable `place` reads, or can run before a checked element read of `place` traps.
pub(super) fn must_read_before(place: &MirPlace, later: &[&MirExpr]) -> bool {
    later
        .iter()
        .any(|expr| changes_local(expr, &|id| reads_local(place, id)))
        || has_checked_read(place) && later.iter().any(|expr| !is_plain_read(expr))
}

/// Whether `place` reads the variable that holds `target`.
pub(super) fn reads_root(place: &MirPlace, target: &MirExpr) -> bool {
    matches!(target.root_place(), RootPlace::Local(root) if reads_local(place, root))
}

/// Whether an index in `expr` can change the value it indexes, as in `xs[grow(xs)].name`.
pub(super) fn index_changes_base(expr: &MirExpr) -> bool {
    match &expr.kind {
        MirExprKind::Field { base, .. } => index_changes_base(base),
        MirExprKind::Index { base, index } => changes_root(index, base) || index_changes_base(base),
        _ => false,
    }
}

/// Whether evaluating `expr` can change the variable that holds `target`.
pub(super) fn changes_root(expr: &MirExpr, target: &MirExpr) -> bool {
    let RootPlace::Local(root) = target.root_place() else {
        return false;
    };
    changes_local(expr, &|id| id == root)
}

/// Whether reading `place` checks a bound or a key, and so can trap.
fn has_checked_read(place: &MirPlace) -> bool {
    match place {
        MirPlace::Index { .. } => true,
        MirPlace::Field { base, .. } => has_checked_read(base),
        MirPlace::Local { .. } | MirPlace::Temp(_) | MirPlace::ReturnSlot => false,
    }
}

/// Whether calling `method` changes the variable that holds its receiver.
pub(super) fn changes_receiver(receiver: &MirExpr, method: &str, is_mut_self: bool) -> bool {
    is_mut_self || matches!(receiver.ty, Ty::List(_)) && MUTATING_METHODS.contains(&method)
}

/// Whether `expr` lowers to a constant or a place, with no instruction of its own.
fn is_plain_read(expr: &MirExpr) -> bool {
    match &expr.kind {
        MirExprKind::IntLit(_)
        | MirExprKind::FloatLit(_)
        | MirExprKind::StringLit(_)
        | MirExprKind::BoolLit(_)
        | MirExprKind::NoneLit
        | MirExprKind::Local(_)
        | MirExprKind::ConstRef { .. }
        | MirExprKind::FnRef(_)
        | MirExprKind::ResultRef => true,
        MirExprKind::Field { base, .. } => match &base.kind {
            MirExprKind::Index { base, index } => is_plain_read(base) && is_plain_read(index),
            _ => is_plain_read(base),
        },
        // A List element is read into a temporary; a Map value stays a place.
        MirExprKind::Index { base, index } => {
            !matches!(base.ty, Ty::List(_)) && is_plain_read(base) && is_plain_read(index)
        }
        _ => false,
    }
}

fn reads_local(place: &MirPlace, id: LocalId) -> bool {
    match place {
        MirPlace::Local { id: local, .. } => *local == id,
        MirPlace::Field { base, .. } => reads_local(base, id),
        MirPlace::Index { base, index, .. } => {
            reads_local(base, id)
                || matches!(&**index, MirOperand::Place(index) if reads_local(index, id))
        }
        MirPlace::Temp(_) | MirPlace::ReturnSlot => false,
    }
}

fn changes_local(expr: &MirExpr, is_read: &dyn Fn(LocalId) -> bool) -> bool {
    let roots_in = |target: &MirExpr| match target.root_place() {
        RootPlace::Local(id) => is_read(id),
        RootPlace::Const { .. } | RootPlace::NonPlace => false,
    };
    let mut found = match &expr.kind {
        MirExprKind::Call { callee, args } => {
            let changed = match callee {
                MirCallee::Method {
                    receiver,
                    method,
                    is_mut_self,
                } if changes_receiver(receiver, method, *is_mut_self) => Some(&**receiver),
                // `xs.push(v)` keeps its receiver in the callee.
                MirCallee::Dynamic(inner) => match &inner.kind {
                    MirExprKind::Field { base, field } if changes_receiver(base, field, false) => {
                        Some(&**base)
                    }
                    _ => None,
                },
                _ => None,
            };
            changed.is_some_and(roots_in)
                || args
                    .iter()
                    .any(|arg| arg.pass_by_mut && roots_in(&arg.expr))
        }
        MirExprKind::Block(block)
        | MirExprKind::AsyncBlock(block)
        | MirExprKind::If {
            then_branch: block, ..
        } => {
            let mut assigned = false;
            visit_block_stmts(block, &mut |stmt| {
                assigned |= matches!(stmt, MirStmt::Assign { target, .. } if roots_in(target));
            });
            assigned
        }
        _ => false,
    };
    visit_children(expr, &mut |child| {
        found = found || changes_local(child, is_read)
    });
    found
}
