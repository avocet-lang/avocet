//! Constant collection and inlining for MIR → `avocet` MLIR lowering.

use std::collections::HashMap;

use avocet_diag::ByteSpan;
use avocet_hir::Ty;
use avocet_mir::{MirBlock, MirCallee, MirCfgBody, MirExpr, MirExprKind, MirOperand, MirProgram};

/// The 64-bit word of an integer literal (`u64` values above `i64::MAX` as their bit pattern).
pub(super) fn literal_word(raw: &str) -> i64 {
    avocet_hir::int_literal_value(raw).map_or(0, |v| {
        i64::try_from(v).unwrap_or_else(|_| u64::try_from(v).map_or(0, |u| u as i64))
    })
}

fn const_val_to_wasm_operand(
    value: &avocet_hir::const_eval::ConstVal,
    ty: &Ty,
) -> Option<MirOperand> {
    use avocet_hir::const_eval::ConstVal;
    match (value, ty) {
        (ConstVal::Int(n), Ty::Bool) => Some(MirOperand::ConstBool(*n != 0)),
        (ConstVal::Int(n), Ty::U64) => Some(MirOperand::ConstU64((*n as u64).to_string())),
        (ConstVal::Int(n), ty) if ty.is_int() => Some(MirOperand::ConstInt(n.to_string())),
        (ConstVal::F32(n), Ty::F32) => Some(MirOperand::ConstFloat32(format!("{n:?}"))),
        (ConstVal::F64(n), Ty::F64) => Some(MirOperand::ConstFloat(format!("{n:?}"))),
        (ConstVal::Str(s), Ty::Str) => Some(MirOperand::ConstStr(s.clone())),
        _ => None,
    }
}

/// The value of the constant a `ConstRef` names among `consts`, innermost scope last.
pub(super) fn find_const<'a>(
    consts: &'a [(String, ByteSpan, MirOperand)],
    name: &str,
    decl_span: ByteSpan,
) -> Option<&'a MirOperand> {
    consts
        .iter()
        .rev()
        .find(|(n, span, _)| {
            // `module.NAME` is unique, and its declaration is in another file.
            n == name
                && (n.contains('.') || span.start <= decl_span.start && decl_span.end <= span.end)
        })
        .map(|(_, _, literal)| literal)
}

pub(super) fn collect_local_wasm_consts(
    block: &MirBlock,
    outer_env: &HashMap<String, avocet_hir::const_eval::ConstVal>,
    out: &mut Vec<(String, ByteSpan, MirOperand)>,
) {
    let mut env = outer_env.clone();
    for stmt in &block.stmts {
        match stmt {
            avocet_mir::MirStmt::Const(c) => {
                if let Ok(value) = avocet_hir::const_eval::eval_const_expr(&c.value, &|name, _| {
                    env.get(name).cloned()
                }) {
                    if let Some(literal) = const_val_to_wasm_operand(&value, &c.ty) {
                        out.push((c.name.clone(), c.span, literal));
                    }
                    env.insert(c.name.clone(), value);
                }
            }
            avocet_mir::MirStmt::While {
                condition, body, ..
            } => {
                collect_local_wasm_consts_expr(condition, &env, out);
                collect_local_wasm_consts(body, &env, out);
            }
            avocet_mir::MirStmt::For { plan, body, .. } => {
                match &plan.source {
                    avocet_mir::MirIterationSource::Expression(expr) => {
                        collect_local_wasm_consts_expr(expr, &env, out);
                    }
                    avocet_mir::MirIterationSource::Range(range) => {
                        collect_local_wasm_consts_expr(&range.start, &env, out);
                        collect_local_wasm_consts_expr(&range.end, &env, out);
                        if let Some(step) = &range.step {
                            collect_local_wasm_consts_expr(step, &env, out);
                        }
                    }
                }
                collect_local_wasm_consts(body, &env, out);
            }
            avocet_mir::MirStmt::Defer { body, .. } => {
                collect_local_wasm_consts_expr(body, &env, out);
            }
            avocet_mir::MirStmt::Assert {
                condition, message, ..
            } => {
                collect_local_wasm_consts_expr(condition, &env, out);
                if let Some(msg) = message {
                    collect_local_wasm_consts_expr(msg, &env, out);
                }
            }
            avocet_mir::MirStmt::Let { value, .. } | avocet_mir::MirStmt::Expr(value) => {
                collect_local_wasm_consts_expr(value, &env, out);
            }
            avocet_mir::MirStmt::Assign { target, value, .. } => {
                collect_local_wasm_consts_expr(target, &env, out);
                collect_local_wasm_consts_expr(value, &env, out);
            }
            avocet_mir::MirStmt::Return {
                value: Some(value), ..
            } => {
                collect_local_wasm_consts_expr(value, &env, out);
            }
            avocet_mir::MirStmt::Return { value: None, .. } => {}
        }
    }
    if let Some(tail) = &block.tail_expr {
        collect_local_wasm_consts_expr(tail, &env, out);
    }
}

fn collect_local_wasm_consts_expr(
    expr: &MirExpr,
    env: &HashMap<String, avocet_hir::const_eval::ConstVal>,
    out: &mut Vec<(String, ByteSpan, MirOperand)>,
) {
    match &expr.kind {
        MirExprKind::Block(b) | MirExprKind::AsyncBlock(b) => {
            collect_local_wasm_consts(b, env, out);
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_local_wasm_consts_expr(condition, env, out);
            collect_local_wasm_consts(then_branch, env, out);
            if let Some(eb) = else_branch {
                collect_local_wasm_consts_expr(eb, env, out);
            }
        }
        MirExprKind::Match { scrutinee, arms } => {
            collect_local_wasm_consts_expr(scrutinee, env, out);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    collect_local_wasm_consts_expr(guard, env, out);
                }
                collect_local_wasm_consts_expr(&arm.body, env, out);
            }
        }
        MirExprKind::StringInterp(parts) => {
            for part in parts {
                if let avocet_mir::MirStringPart::Expr { expr, .. } = part {
                    collect_local_wasm_consts_expr(expr, env, out);
                }
            }
        }
        MirExprKind::ListLit(items) | MirExprKind::TupleLit(items) => {
            for item in items {
                collect_local_wasm_consts_expr(item, env, out);
            }
        }
        MirExprKind::MapLit(entries) => {
            for entry in entries {
                collect_local_wasm_consts_expr(&entry.key, env, out);
                collect_local_wasm_consts_expr(&entry.value, env, out);
            }
        }
        MirExprKind::StructLit { fields, .. } => {
            for field in fields {
                collect_local_wasm_consts_expr(&field.value, env, out);
            }
        }
        MirExprKind::Lambda { body, .. }
        | MirExprKind::Unary { operand: body, .. }
        | MirExprKind::Field { base: body, .. }
        | MirExprKind::Try(body)
        | MirExprKind::Old { inner: body, .. } => {
            collect_local_wasm_consts_expr(body, env, out);
        }
        MirExprKind::Binary { left, right, .. }
        | MirExprKind::Index {
            base: left,
            index: right,
        } => {
            collect_local_wasm_consts_expr(left, env, out);
            collect_local_wasm_consts_expr(right, env, out);
        }
        MirExprKind::Call { callee, args } => {
            match callee {
                MirCallee::Method { receiver, .. }
                | MirCallee::BuiltinFloatUnary(_, receiver)
                | MirCallee::BuiltinFloatMinMax { receiver, .. }
                | MirCallee::Dynamic(receiver) => {
                    collect_local_wasm_consts_expr(receiver, env, out);
                }
                _ => {}
            }
            for arg in args {
                collect_local_wasm_consts_expr(&arg.expr, env, out);
            }
        }
        _ => {}
    }
}

pub(crate) type ConstValues = HashMap<String, avocet_hir::const_eval::ConstVal>;

/// The values of the constants a module names, and their literals in source order.
pub(super) fn program_consts(
    program: &MirProgram,
) -> (ConstValues, Vec<(String, ByteSpan, MirOperand)>) {
    let consts = || program.imported_consts.iter().chain(&program.consts);
    let values = avocet_hir::const_eval::eval_consts(consts());
    let literals = consts()
        .filter_map(|c| {
            let literal = const_val_to_wasm_operand(values.get(&c.name)?, &c.ty)?;
            Some((c.name.clone(), c.span, literal))
        })
        .collect();
    (values, literals)
}

pub(super) fn inline_cfg_consts(cfg: &mut MirCfgBody, consts: &[(String, ByteSpan, MirOperand)]) {
    avocet_mir::for_each_operand_mut(cfg, &mut |op| {
        if let MirOperand::ConstRef { name, decl_span } = op
            && let Some(literal) = find_const(consts, name, *decl_span)
        {
            *op = literal.clone();
        }
    });
}

/// Replaces the constants in the function and method bodies of `program` with their literals,
/// and returns the values of the module's constants.
pub(crate) fn inline_program_consts(program: &mut MirProgram) -> ConstValues {
    let (values, literals) = program_consts(program);
    for f in program
        .functions
        .iter_mut()
        .chain(program.impls.iter_mut().flat_map(|i| &mut i.methods))
    {
        let mut scoped = literals.clone();
        collect_local_wasm_consts(&f.body, &values, &mut scoped);
        inline_cfg_consts(&mut f.cfg, &scoped);
    }
    values
}
