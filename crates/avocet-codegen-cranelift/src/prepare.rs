//! Shared MIR preparation, monomorphization, and compile-time constant evaluation.

use std::collections::HashMap;

use avocet_diag::ByteSpan;
use avocet_hir::Ty;
use avocet_hir::const_eval::{ConstVal, eval_const_expr};
use avocet_mir::{MirBlock, MirExpr, MirExprKind, MirProgram, MirStmt, monomorphize_program};

use crate::support::{
    ownership as jit_ownership, project as jit_project, py as jit_py, task as jit_task,
};

/// Detects imports lowered by MIR or directly by Cranelift instead of linked to a project module.
pub(crate) fn is_native_builtin_import(module: &str, name: &str) -> bool {
    let callee = format!("{module}.{name}");
    avocet_mir::duration_unit_nanos(module, name).is_some()
        || jit_ownership::native_sys_call(&callee).is_some()
        || jit_ownership::pool_ctor(&callee).is_some()
        || jit_task::closure_call(&callee).is_some()
        || matches!(
            callee.as_str(),
            "task.__await" | "task.__cancel" | "task.is_cancelled" | "task.sleep_ms"
        )
}

/// The constants of `mir` that can be inlined into the CFG as literals.
fn const_val_to_operand(val: &ConstVal, ty: &Ty) -> Option<avocet_mir::MirOperand> {
    match (val, ty) {
        (ConstVal::Int(n), Ty::Bool) => Some(avocet_mir::MirOperand::ConstBool(*n != 0)),
        (ConstVal::Int(n), Ty::U64) => {
            Some(avocet_mir::MirOperand::ConstU64((*n as u64).to_string()))
        }
        (ConstVal::Int(n), ty) if ty.is_int() => {
            Some(avocet_mir::MirOperand::ConstInt(n.to_string()))
        }
        (ConstVal::F64(f), Ty::F64) => Some(avocet_mir::MirOperand::ConstFloat(format!("{f:?}"))),
        (ConstVal::F32(f), Ty::F32) => Some(avocet_mir::MirOperand::ConstFloat32(format!("{f:?}"))),
        (ConstVal::Str(s), Ty::Str) => Some(avocet_mir::MirOperand::ConstStr(s.clone())),
        _ => None,
    }
}

fn collect_local_consts(
    block: &MirBlock,
    outer_env: &HashMap<String, ConstVal>,
    out: &mut Vec<(String, avocet_diag::ByteSpan, avocet_mir::MirOperand)>,
) {
    let mut env = outer_env.clone();
    for stmt in &block.stmts {
        match stmt {
            MirStmt::Const(c) => {
                if let Ok(val) = eval_const_expr(&c.value, &|name, _| env.get(name).cloned()) {
                    if let Some(op) = const_val_to_operand(&val, &c.ty) {
                        out.push((c.name.clone(), c.span, op));
                    }
                    env.insert(c.name.clone(), val);
                }
            }
            MirStmt::While {
                condition, body, ..
            } => {
                collect_local_consts_expr(condition, &env, out);
                collect_local_consts(body, &env, out);
            }
            MirStmt::For { plan, body, .. } => {
                match &plan.source {
                    avocet_mir::MirIterationSource::Expression(expr) => {
                        collect_local_consts_expr(expr, &env, out);
                    }
                    avocet_mir::MirIterationSource::Range(range) => {
                        collect_local_consts_expr(&range.start, &env, out);
                        collect_local_consts_expr(&range.end, &env, out);
                        if let Some(step) = &range.step {
                            collect_local_consts_expr(step, &env, out);
                        }
                    }
                }
                collect_local_consts(body, &env, out);
            }
            MirStmt::Defer { body, .. } => collect_local_consts_expr(body, &env, out),
            MirStmt::Assert {
                condition, message, ..
            } => {
                collect_local_consts_expr(condition, &env, out);
                if let Some(msg) = message {
                    collect_local_consts_expr(msg, &env, out);
                }
            }
            MirStmt::Expr(e) | MirStmt::Let { value: e, .. } => {
                collect_local_consts_expr(e, &env, out);
            }
            MirStmt::Assign { target, value, .. } => {
                collect_local_consts_expr(target, &env, out);
                collect_local_consts_expr(value, &env, out);
            }
            MirStmt::Return {
                value: Some(value), ..
            } => collect_local_consts_expr(value, &env, out),
            MirStmt::Return { value: None, .. } => {}
        }
    }
    if let Some(tail) = &block.tail_expr {
        collect_local_consts_expr(tail, &env, out);
    }
}

fn collect_local_consts_expr(
    expr: &MirExpr,
    env: &HashMap<String, ConstVal>,
    out: &mut Vec<(String, avocet_diag::ByteSpan, avocet_mir::MirOperand)>,
) {
    match &expr.kind {
        MirExprKind::Block(b) | MirExprKind::AsyncBlock(b) => collect_local_consts(b, env, out),
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_local_consts_expr(condition, env, out);
            collect_local_consts(then_branch, env, out);
            if let Some(eb) = else_branch {
                collect_local_consts_expr(eb, env, out);
            }
        }
        MirExprKind::Match { scrutinee, arms } => {
            collect_local_consts_expr(scrutinee, env, out);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    collect_local_consts_expr(guard, env, out);
                }
                collect_local_consts_expr(&arm.body, env, out);
            }
        }
        MirExprKind::StringInterp(parts) => {
            for part in parts {
                if let avocet_mir::MirStringPart::Expr { expr, .. } = part {
                    collect_local_consts_expr(expr, env, out);
                }
            }
        }
        MirExprKind::ListLit(items) | MirExprKind::TupleLit(items) => {
            for item in items {
                collect_local_consts_expr(item, env, out);
            }
        }
        MirExprKind::MapLit(entries) => {
            for entry in entries {
                collect_local_consts_expr(&entry.key, env, out);
                collect_local_consts_expr(&entry.value, env, out);
            }
        }
        MirExprKind::StructLit { fields, .. } => {
            for field in fields {
                collect_local_consts_expr(&field.value, env, out);
            }
        }
        MirExprKind::Lambda { body, .. }
        | MirExprKind::Unary { operand: body, .. }
        | MirExprKind::Field { base: body, .. }
        | MirExprKind::Try(body)
        | MirExprKind::Old { inner: body, .. } => {
            collect_local_consts_expr(body, env, out);
        }
        MirExprKind::Binary { left, right, .. }
        | MirExprKind::Index {
            base: left,
            index: right,
        } => {
            collect_local_consts_expr(left, env, out);
            collect_local_consts_expr(right, env, out);
        }
        MirExprKind::Call { callee, args } => {
            match callee {
                avocet_mir::MirCallee::Method { receiver, .. }
                | avocet_mir::MirCallee::BuiltinFloatUnary(_, receiver)
                | avocet_mir::MirCallee::BuiltinFloatMinMax { receiver, .. }
                | avocet_mir::MirCallee::Dynamic(receiver) => {
                    collect_local_consts_expr(receiver, env, out);
                }
                _ => {}
            }
            for arg in args {
                collect_local_consts_expr(&arg.expr, env, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn const_literals(mir: &MirProgram) -> HashMap<String, avocet_mir::MirOperand> {
    eval_consts(mir)
        .map(|values| {
            mir.imported_consts
                .iter()
                .chain(&mir.consts)
                .filter_map(|c| {
                    let literal = const_val_to_operand(values.get(&c.name)?, &c.ty)?;
                    Some((c.name.clone(), literal))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Monomorphizes generic instances and normalizes CFG integer bindings to 64-bit words.
pub(crate) fn prepare_program(raw: &MirProgram) -> MirProgram {
    let mut mir = monomorphize_program(raw);
    jit_ownership::specialize_cfg_records(&mut mir);
    mir.structs.extend(
        mir.imported_structs
            .iter()
            .filter(|def| jit_project::is_runtime_record(&def.name))
            .map(jit_project::native_runtime_record),
    );
    // The records of C structs passed by value (FFI-6) are laid out like this module's own.
    mir.structs.extend(
        mir.imported_structs
            .iter()
            .filter(|def| def.name.starts_with(avocet_ffi::C_MODULE_PREFIX))
            .cloned(),
    );
    let base_env = eval_consts(&mir).unwrap_or_default();
    let literals = const_literals(&mir);
    let structs = mir.structs.clone();
    let bodies = mir
        .functions
        .iter_mut()
        .chain(mir.impls.iter_mut().flat_map(|i| i.methods.iter_mut()))
        .map(|f| (&mut f.body, &mut f.cfg))
        .chain(mir.tests.iter_mut().map(|t| (&mut t.body, &mut t.cfg)));
    for (source_body, cfg) in bodies {
        let mut local_literals = Vec::new();
        collect_local_consts(source_body, &base_env, &mut local_literals);
        jit_py::preserve_buffer_element_kinds(cfg, &structs, &mir.imported_structs);
        jit_ownership::widen_int_types(cfg);
        let resolve = |name: &str, decl_span: &ByteSpan| {
            local_literals
                .iter()
                .rev()
                .find(|(n, span, _)| {
                    n == name && span.start <= decl_span.start && decl_span.end <= span.end
                })
                .map(|(_, _, literal)| literal)
                .or_else(|| literals.get(name))
        };
        avocet_mir::for_each_operand_mut(cfg, &mut |op| {
            if let avocet_mir::MirOperand::ConstRef { name, decl_span } = op
                && let Some(literal) = resolve(name, decl_span)
            {
                *op = literal.clone();
            }
        });
        // `std.par` kernels are compiled from the lambdas of the source body.
        avocet_mir::cross_module::walk_block(source_body, &mut |expr| {
            if let MirExprKind::ConstRef { name, decl_span } = &expr.kind {
                expr.kind = match resolve(name, decl_span) {
                    Some(
                        avocet_mir::MirOperand::ConstInt(raw)
                        | avocet_mir::MirOperand::ConstU64(raw),
                    ) => MirExprKind::IntLit(raw.clone()),
                    Some(
                        avocet_mir::MirOperand::ConstFloat(raw)
                        | avocet_mir::MirOperand::ConstFloat32(raw),
                    ) => MirExprKind::FloatLit(raw.clone()),
                    Some(avocet_mir::MirOperand::ConstBool(value)) => MirExprKind::BoolLit(*value),
                    _ => return,
                };
            }
        });
    }
    mir
}

pub(crate) fn eval_consts(mir: &MirProgram) -> Result<HashMap<String, ConstVal>, String> {
    let mut map = HashMap::new();
    for c in mir.imported_consts.iter().chain(&mir.consts) {
        let val = eval_const_expr(&c.value, &|name, _| map.get(name).cloned())
            .map_err(|err| err.to_string())?;
        map.insert(c.name.clone(), val);
    }
    Ok(map)
}
