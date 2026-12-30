//! What the closure of a list adapter and the source of an iteration can do (RFC-0018).
//!
//! The walk proves the absence of an effect only for the expressions it knows. Everything else,
//! above all a call of a function, leaves the facts it could change `Unknown`.

use std::collections::HashSet;

use avocet_parser::{AssignOp, BinaryOp, UnaryOp};

use crate::hir::*;
use crate::lower::contract_calls::{changes_only_receiver, is_pure_builtin};
use crate::ty::Ty;
use crate::value_layout::needs_rc;

/// The least that is known about one effect. A later variant wins when two parts are joined.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Effect {
    #[default]
    Absent,
    Unknown,
    /// Something in the code does it, though perhaps not on every path.
    Present,
}

impl Effect {
    fn fact<T>(self, absent: T, present: T) -> IterationFact<T> {
        match self {
            Self::Absent => IterationFact::Known(absent),
            Self::Unknown => IterationFact::Unknown,
            Self::Present => IterationFact::Known(present),
        }
    }
}

impl IterationClosureSummary {
    /// The summary of `closure`, the argument of a `kind` adapter.
    pub fn of(kind: IterationAdapterKind, closure: &HirExpr) -> Self {
        let HirExprKind::Lambda { params, body } = &closure.kind else {
            return Self {
                effects: IterationEffectSummary::unknown_callback(),
                identity_parameter: None,
            };
        };
        if let ([param], HirExprKind::Local(local)) = (&params[..], &body.kind)
            && *local == param.local_id
        {
            return Self {
                effects: IterationEffectSummary::pure_item_callback(),
                identity_parameter: Some(0),
            };
        }
        let mut walk = Walk::default();
        // A `mut` parameter is a variable of the caller.
        let own = params.iter().filter(|p| !p.is_mut);
        walk.own.extend(own.map(|p| p.local_id));
        walk.expr(body);

        let carries_state = kind == IterationAdapterKind::Fold || walk.writes_outside;
        let ownership = if needs_rc(&body.ty) {
            IterationFact::Known(IterationOwnership::OwnedResult)
        } else if walk.side_effects == Effect::Absent {
            IterationFact::Known(IterationOwnership::SourceRetainedItemBorrowed)
        } else {
            IterationFact::Unknown
        };
        Self {
            effects: IterationEffectSummary {
                side_effects: walk.side_effects(),
                traps: walk.traps(),
                termination: if walk.may_not_end {
                    IterationFact::Unknown
                } else {
                    IterationFact::Known(IterationTermination::Finite)
                },
                ownership,
                item_dependencies: if carries_state {
                    IterationFact::Known(IterationItemDependency::DependsOnEarlierItems)
                } else if walk.side_effects == Effect::Unknown {
                    IterationFact::Unknown
                } else {
                    IterationFact::Known(IterationItemDependency::Independent)
                },
                ..IterationEffectSummary::unknown_callback()
            },
            identity_parameter: None,
        }
    }
}

/// The side effects and traps of evaluating `exprs`, the source of an iteration.
pub(crate) fn of_source(
    exprs: &[&HirExpr],
) -> (
    IterationFact<IterationSideEffectSet>,
    IterationFact<IterationTrapSet>,
) {
    let mut walk = Walk::default();
    exprs.iter().for_each(|expr| walk.expr(expr));
    (walk.side_effects(), walk.traps())
}

/// Whether `step` is an integer literal other than zero, perhaps with a sign.
pub(crate) fn is_nonzero_literal(step: &HirExpr) -> bool {
    match &step.kind {
        HirExprKind::IntLit(text) => text.bytes().any(|digit| matches!(digit, b'1'..=b'9')),
        HirExprKind::Unary {
            op: UnaryOp::Neg,
            operand,
        } => is_nonzero_literal(operand),
        _ => false,
    }
}

#[derive(Default)]
struct Walk {
    /// The variables that the walked code declares.
    own: HashSet<LocalId>,
    side_effects: Effect,
    traps: Effect,
    may_not_end: bool,
    /// Whether the code changes a variable that it does not declare.
    writes_outside: bool,
}

impl Walk {
    fn side_effects(&self) -> IterationFact<IterationSideEffectSet> {
        self.side_effects.fact(
            IterationSideEffectSet::None,
            IterationSideEffectSet::MayOccur,
        )
    }

    fn traps(&self) -> IterationFact<IterationTrapSet> {
        self.traps
            .fact(IterationTrapSet::None, IterationTrapSet::MayTrap)
    }

    fn side_effect(&mut self, effect: Effect) {
        self.side_effects = self.side_effects.max(effect);
    }

    fn trap(&mut self, effect: Effect) {
        self.traps = self.traps.max(effect);
    }

    /// Code that the walk does not look into.
    fn unknown(&mut self) {
        self.side_effect(Effect::Unknown);
        self.trap(Effect::Unknown);
        self.may_not_end = true;
    }

    /// A change of the variable that `place` is in.
    fn changes(&mut self, place: &HirExpr) {
        let mut root = place;
        while let HirExprKind::Field { base, .. } | HirExprKind::Index { base, .. } = &root.kind {
            root = base;
        }
        if !matches!(&root.kind, HirExprKind::Local(id) if self.own.contains(id)) {
            self.writes_outside = true;
            self.side_effect(Effect::Present);
        }
    }

    fn declare(&mut self, pattern: &HirPattern) {
        match &pattern.kind {
            HirPatternKind::Binding(id) => {
                self.own.insert(*id);
            }
            HirPatternKind::Tuple(items) | HirPatternKind::EnumVariant { args: items, .. } => {
                items.iter().for_each(|item| self.declare(item));
            }
            HirPatternKind::Some(item) | HirPatternKind::Ok(item) | HirPatternKind::Err(item) => {
                self.declare(item);
            }
            HirPatternKind::StructVariant { fields, .. } => {
                fields.iter().for_each(|(_, item)| self.declare(item));
            }
            HirPatternKind::Wildcard
            | HirPatternKind::IntLit(_)
            | HirPatternKind::FloatLit(_)
            | HirPatternKind::StringLit(_)
            | HirPatternKind::BoolLit(_)
            | HirPatternKind::NoneLit
            | HirPatternKind::Error => {}
        }
    }

    fn block(&mut self, block: &HirBlock) {
        block.stmts.iter().for_each(|stmt| self.stmt(stmt));
        if let Some(tail) = &block.tail_expr {
            self.expr(tail);
        }
    }

    fn stmt(&mut self, stmt: &HirStmt) {
        match stmt {
            HirStmt::Let {
                local_id, value, ..
            } => {
                self.expr(value);
                self.own.insert(*local_id);
            }
            // Evaluated by the compiler.
            HirStmt::Const(_) => {}
            // In a closure it ends the current call.
            HirStmt::Return { value, .. } => value.iter().for_each(|value| self.expr(value)),
            HirStmt::Assert {
                condition, message, ..
            } => {
                self.expr(condition);
                message.iter().for_each(|message| self.expr(message));
                self.trap(Effect::Present);
            }
            HirStmt::While {
                condition, body, ..
            } => {
                self.expr(condition);
                self.block(body);
                self.may_not_end = true;
            }
            HirStmt::For {
                pattern,
                plan,
                body,
                ..
            } => {
                plan.visit_exprs(|source| self.expr(source));
                // A range adds the trap of a zero step to those of its bounds.
                if plan.effects.traps == IterationFact::Known(IterationTrapSet::MayTrap) {
                    self.trap(Effect::Present);
                }
                self.declare(pattern);
                self.block(body);
            }
            HirStmt::Defer { body, .. } | HirStmt::Expr(body) => self.expr(body),
            HirStmt::Assign {
                target, op, value, ..
            } => {
                self.changes(target);
                self.expr(target);
                self.expr(value);
                // The new value of a field can break an invariant of its struct.
                if !matches!(target.kind, HirExprKind::Local(_)) {
                    self.trap(Effect::Unknown);
                }
                let op = match op {
                    AssignOp::Assign => return,
                    AssignOp::AddAssign => BinaryOp::Add,
                    AssignOp::SubAssign => BinaryOp::Sub,
                    AssignOp::MulAssign => BinaryOp::Mul,
                    AssignOp::DivAssign => BinaryOp::Div,
                    AssignOp::ModAssign => BinaryOp::Mod,
                    AssignOp::BitAndAssign => BinaryOp::BitAnd,
                    AssignOp::BitXorAssign => BinaryOp::BitXor,
                    AssignOp::BitOrAssign => BinaryOp::BitOr,
                    AssignOp::ShlAssign => BinaryOp::Shl,
                    AssignOp::ShrAssign => BinaryOp::Shr,
                };
                self.trap(binary_trap(op, &target.ty));
            }
        }
    }

    fn expr(&mut self, expr: &HirExpr) {
        match &expr.kind {
            HirExprKind::IntLit(_)
            | HirExprKind::FloatLit(_)
            | HirExprKind::StringLit(_)
            | HirExprKind::BoolLit(_)
            | HirExprKind::NoneLit
            | HirExprKind::Local(_)
            | HirExprKind::ConstRef { .. }
            | HirExprKind::FnRef(_)
            | HirExprKind::EnumVariant { .. }
            // Its body runs when it is called.
            | HirExprKind::Lambda { .. } => {}
            HirExprKind::StringInterp(parts) => {
                for part in parts {
                    if let HirStringPart::Expr { expr, .. } = part {
                        self.expr(expr);
                        if !is_basic(&expr.ty) {
                            self.unknown();
                        }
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
            HirExprKind::StructLit {
                enum_variant,
                fields,
                ..
            } => {
                fields.iter().for_each(|field| self.expr(&field.value));
                // The values can break an invariant of the struct.
                if enum_variant.is_none() {
                    self.trap(Effect::Unknown);
                }
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in arms {
                    self.declare(&arm.pattern);
                    arm.guard.iter().for_each(|guard| self.expr(guard));
                    self.expr(&arm.body);
                }
            }
            HirExprKind::Unary { op, operand } => {
                self.expr(operand);
                match op {
                    UnaryOp::Not | UnaryOp::BitNot => {}
                    UnaryOp::Neg if operand.ty.is_float() => {}
                    // The literal of a negative number was checked against its type.
                    UnaryOp::Neg if matches!(operand.kind, HirExprKind::IntLit(_)) => {}
                    UnaryOp::Neg => self.trap(Effect::Present),
                    UnaryOp::Await => self.unknown(),
                }
            }
            HirExprKind::Binary { op, left, right } => {
                self.expr(left);
                self.expr(right);
                self.trap(binary_trap(*op, &left.ty));
            }
            HirExprKind::Call { callee, args } => {
                args.iter().for_each(|arg| self.expr(arg));
                self.call(callee);
            }
            HirExprKind::Field { base, .. } => self.expr(base),
            HirExprKind::Index { base, index } => {
                self.expr(base);
                self.expr(index);
                self.trap(Effect::Present);
            }
            HirExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.expr(condition);
                self.block(then_branch);
                else_branch.iter().for_each(|other| self.expr(other));
            }
            HirExprKind::Block(block) => self.block(block),
            HirExprKind::Try(_)
            | HirExprKind::Old { .. }
            | HirExprKind::ResultRef
            | HirExprKind::AsyncBlock(_)
            | HirExprKind::Error => self.unknown(),
        }
    }

    /// The call itself; the arguments were visited before.
    fn call(&mut self, callee: &HirCallee) {
        match callee {
            HirCallee::BuiltinOk | HirCallee::BuiltinErr | HirCallee::BuiltinSome => {}
            HirCallee::BuiltinCast(to) if to.is_float() => {}
            HirCallee::BuiltinCast(_) => self.trap(Effect::Present),
            HirCallee::BuiltinClamp(receiver) => {
                self.expr(receiver);
                self.trap(Effect::Present);
            }
            HirCallee::BuiltinFloatUnary(_, receiver)
            | HirCallee::BuiltinFloatMinMax { receiver, .. } => self.expr(receiver),
            HirCallee::BuiltinPrint { .. } => {
                self.side_effect(Effect::Present);
                self.trap(Effect::Unknown);
            }
            HirCallee::Dynamic(callee) => match &callee.kind {
                // How expansions of built-in methods call the runtime.
                HirExprKind::Field { base, field, .. } if callee.ty.is_error() => {
                    self.expr(base);
                    self.trap(Effect::Unknown);
                    if changes_only_receiver(&base.ty, field) {
                        self.changes(base);
                    } else if !is_pure_builtin(&base.ty, field) {
                        self.unknown();
                    }
                }
                _ => self.unknown(),
            },
            HirCallee::Function(_)
            | HirCallee::ImportedFunction { .. }
            | HirCallee::Method { .. } => self.unknown(),
        }
    }
}

/// Numbers, `bool` and `str`: their operators and their formatting are built in.
fn is_basic(ty: &Ty) -> bool {
    ty.is_numeric() || matches!(ty, Ty::Bool | Ty::Str)
}

fn binary_trap(op: BinaryOp, ty: &Ty) -> Effect {
    match op {
        BinaryOp::Coalesce | BinaryOp::Or | BinaryOp::And => Effect::Absent,
        _ if !is_basic(ty) => Effect::Unknown,
        BinaryOp::Eq
        | BinaryOp::Ne
        | BinaryOp::Lt
        | BinaryOp::Le
        | BinaryOp::Gt
        | BinaryOp::Ge
        | BinaryOp::BitAnd
        | BinaryOp::BitXor
        | BinaryOp::BitOr => Effect::Absent,
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
            if !ty.is_int() =>
        {
            Effect::Absent
        }
        BinaryOp::Add
        | BinaryOp::Sub
        | BinaryOp::Mul
        | BinaryOp::Div
        | BinaryOp::Mod
        | BinaryOp::Shl
        | BinaryOp::Shr => Effect::Present,
    }
}
