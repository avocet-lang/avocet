//! Inspection and GPU dialect `std.par.*` kernel lowering for MIR → `avocet` MLIR lowering.

use std::collections::HashMap;

use avocet_diag::ByteSpan;
use avocet_hir::{HirLambdaParam, Ty};
use avocet_mir::{MirBlock, MirCallee, MirExpr, MirExprKind, MirStmt};
use avocet_parser::{BinaryOp, UnaryOp};

use super::consts::literal_word;
use super::{FnLowerer, SlotKey, ty_to_mlir};
use crate::dialect::{
    ArithFloatBinOp, ArithIntBinOp, CmpFPred, CmpIPred, MlirOp, MlirType, MlirValue,
    ParKernelRegion,
};

impl FnLowerer<'_> {
    /// Lowers a `std.par.*` lambda (`|x, y| alpha * x + y`) into a self-contained
    /// [`ParKernelRegion`] whose captured outer variables are loaded in `outer_ops`.
    pub(super) fn lower_par_kernel_lambda(
        &mut self,
        lparams: &[HirLambdaParam],
        lbody: &MirExpr,
        span: ByteSpan,
        outer_ops: &mut Vec<MlirOp>,
    ) -> ParKernelRegion {
        let mut param_map: HashMap<usize, (MlirValue, MlirType)> = HashMap::new();
        let mut params = Vec::with_capacity(lparams.len());
        for lp in lparams {
            let mty = ty_to_mlir(&lp.ty);
            let pname = self.fresh_val();
            let pval = MlirValue(format!("{}_{}", lp.name, pname.0));
            param_map.insert(lp.local_id.0, (pval.clone(), mty.clone()));
            params.push((pval, mty));
        }

        self.par_unsupported.clear();
        let mut body_ops = Vec::new();
        let mut captures = Vec::new();
        let mut captured_map: HashMap<usize, (MlirValue, MlirType)> = HashMap::new();
        let (yield_v, yield_ty) = self.lower_par_kernel_expr(
            lbody,
            &param_map,
            &mut captured_map,
            &mut captures,
            outer_ops,
            &mut body_ops,
        );

        let (capture_locals, captures) = captures.into_iter().unzip();
        ParKernelRegion {
            site: Some(span),
            capture_locals,
            params,
            captures,
            body_ops,
            yield_val: Some((yield_v, yield_ty)),
            unsupported: std::mem::take(&mut self.par_unsupported),
        }
    }

    fn lower_par_kernel_expr(
        &mut self,
        expr: &MirExpr,
        param_map: &HashMap<usize, (MlirValue, MlirType)>,
        captured_map: &mut HashMap<usize, (MlirValue, MlirType)>,
        captures: &mut Vec<(usize, (MlirValue, MlirType))>,
        outer_ops: &mut Vec<MlirOp>,
        body_ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let mty = ty_to_mlir(&expr.ty);
        match &expr.kind {
            MirExprKind::Local(lid) => {
                if let Some((v, t)) = param_map.get(&lid.0) {
                    return (v.clone(), t.clone());
                }
                if let Some((v, t)) = captured_map.get(&lid.0) {
                    return (v.clone(), t.clone());
                }
                let (v, t) = self.read_slot_key(SlotKey::Local(lid.0), outer_ops);
                captured_map.insert(lid.0, (v.clone(), t.clone()));
                captures.push((lid.0, (v.clone(), t.clone())));
                (v, t)
            }
            MirExprKind::IntLit(raw) => {
                let v = literal_word(raw);
                let res = self.fresh_val();
                let ty = if matches!(mty, MlirType::F32 | MlirType::F64) {
                    body_ops.push(MlirOp::ConstFloat {
                        result: res.clone(),
                        raw: format!("{v}.0"),
                        ty: mty.clone(),
                    });
                    mty
                } else {
                    body_ops.push(MlirOp::ConstInt {
                        result: res.clone(),
                        value: v,
                        ty: mty.clone(),
                    });
                    mty
                };
                (res, ty)
            }
            MirExprKind::FloatLit(raw) => {
                let res = self.fresh_val();
                let ty = if matches!(mty, MlirType::F32 | MlirType::F64) {
                    mty
                } else {
                    MlirType::F64
                };
                body_ops.push(MlirOp::ConstFloat {
                    result: res.clone(),
                    raw: raw.clone(),
                    ty: ty.clone(),
                });
                (res, ty)
            }
            MirExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            } => {
                let (ov, oty) = self.lower_par_kernel_expr(
                    operand,
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                let zero = self.fresh_val();
                let res = self.fresh_val();
                if matches!(oty, MlirType::F32 | MlirType::F64) {
                    body_ops.push(MlirOp::ConstFloat {
                        result: zero.clone(),
                        raw: "0.0".to_string(),
                        ty: oty.clone(),
                    });
                    body_ops.push(MlirOp::ArithFloatBin {
                        result: res.clone(),
                        op: ArithFloatBinOp::SubF,
                        lhs: zero,
                        rhs: ov,
                        ty: oty.clone(),
                    });
                } else {
                    body_ops.push(MlirOp::ConstInt {
                        result: zero.clone(),
                        value: 0,
                        ty: oty.clone(),
                    });
                    body_ops.push(MlirOp::ArithIntBin {
                        result: res.clone(),
                        op: ArithIntBinOp::SubI,
                        lhs: zero,
                        rhs: ov,
                        ty: oty.clone(),
                    });
                }
                (res, oty)
            }
            MirExprKind::Binary {
                op, left, right, ..
            } => {
                let (lv, lty) = self.lower_par_kernel_expr(
                    left,
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                let (rv, rty) = self.lower_par_kernel_expr(
                    right,
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                let res = self.fresh_val();
                if lty != rty {
                    self.par_unsupported.push("mixed scalar operands".into());
                }
                let cmp = match op {
                    BinaryOp::Eq => Some((CmpIPred::Eq, CmpFPred::Oeq)),
                    BinaryOp::Ne => Some((CmpIPred::Ne, CmpFPred::Une)),
                    BinaryOp::Lt => Some((CmpIPred::Slt, CmpFPred::Olt)),
                    BinaryOp::Le => Some((CmpIPred::Sle, CmpFPred::Ole)),
                    BinaryOp::Gt => Some((CmpIPred::Sgt, CmpFPred::Ogt)),
                    BinaryOp::Ge => Some((CmpIPred::Sge, CmpFPred::Oge)),
                    _ => None,
                };
                if let Some((int, float)) = cmp {
                    body_ops.push(if matches!(lty, MlirType::F32 | MlirType::F64) {
                        MlirOp::CmpF {
                            result: res.clone(),
                            pred: float,
                            lhs: lv,
                            rhs: rv,
                            ty: lty,
                        }
                    } else {
                        MlirOp::CmpI {
                            result: res.clone(),
                            pred: int,
                            lhs: lv,
                            rhs: rv,
                            ty: lty,
                        }
                    });
                    return (res, MlirType::I1);
                }
                let ty = if matches!(lty, MlirType::F32 | MlirType::F64) {
                    let fop = match op {
                        BinaryOp::Add => ArithFloatBinOp::AddF,
                        BinaryOp::Sub => ArithFloatBinOp::SubF,
                        BinaryOp::Mul => ArithFloatBinOp::MulF,
                        BinaryOp::Div => ArithFloatBinOp::DivF,
                        _ => {
                            self.par_unsupported
                                .push(format!("float operator '{op:?}'"));
                            ArithFloatBinOp::AddF
                        }
                    };
                    body_ops.push(MlirOp::ArithFloatBin {
                        result: res.clone(),
                        op: fop,
                        lhs: lv,
                        rhs: rv,
                        ty: lty.clone(),
                    });
                    lty
                } else {
                    let iop = match op {
                        BinaryOp::Add => ArithIntBinOp::AddI,
                        BinaryOp::Sub => ArithIntBinOp::SubI,
                        BinaryOp::Mul => ArithIntBinOp::MulI,
                        BinaryOp::Div => ArithIntBinOp::DivSI,
                        BinaryOp::Mod => ArithIntBinOp::RemSI,
                        _ => {
                            self.par_unsupported
                                .push(format!("integer operator '{op:?}'"));
                            ArithIntBinOp::AddI
                        }
                    };
                    body_ops.push(MlirOp::ArithIntBin {
                        result: res.clone(),
                        op: iop,
                        lhs: lv,
                        rhs: rv,
                        ty: lty.clone(),
                    });
                    lty
                };
                (res, ty)
            }
            MirExprKind::Call {
                callee: MirCallee::BuiltinFloatUnary(op, receiver),
                args,
            } if args.is_empty() => {
                let (value, ty) = self.lower_par_kernel_expr(
                    receiver,
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                let result = self.fresh_val();
                body_ops.push(MlirOp::AvocetGeneric {
                    op_name: format!("avocet.float_{}", op.name()),
                    result: Some((result.clone(), ty.clone())),
                    operands: vec![(value, ty.clone())],
                    attrs: Vec::new(),
                });
                (result, ty)
            }
            MirExprKind::Call {
                callee: MirCallee::BuiltinCast(target_ty),
                args,
            } if args.len() == 1 => {
                let target_mlir = ty_to_mlir(target_ty);
                if matches!(target_mlir, MlirType::F32 | MlirType::F64)
                    && let MirExprKind::FloatLit(raw) = &args[0].expr.kind
                {
                    let res = self.fresh_val();
                    body_ops.push(MlirOp::ConstFloat {
                        result: res.clone(),
                        raw: raw.clone(),
                        ty: target_mlir.clone(),
                    });
                    return (res, target_mlir);
                }
                let (v, vty) = self.lower_par_kernel_expr(
                    &args[0].expr,
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                let op = match (&vty, &target_mlir) {
                    (MlirType::F32, MlirType::F64) => "arith.extf",
                    (MlirType::F64, MlirType::F32) => "arith.truncf",
                    (MlirType::I32, MlirType::I64) => "arith.extsi",
                    (MlirType::I32 | MlirType::I64, MlirType::F32 | MlirType::F64)
                        if matches!(args[0].expr.ty, Ty::I32 | Ty::I64) =>
                    {
                        "arith.sitofp"
                    }
                    (from, to) if from == to && args[0].expr.ty == *target_ty => return (v, vty),
                    _ => {
                        self.par_unsupported
                            .push(format!("numeric cast from '{vty}' to '{target_mlir}'"));
                        return (v, vty);
                    }
                };
                let res = self.fresh_val();
                body_ops.push(MlirOp::AvocetGeneric {
                    op_name: op.into(),
                    result: Some((res.clone(), target_mlir.clone())),
                    operands: vec![(v, vty)],
                    attrs: Vec::new(),
                });
                (res, target_mlir)
            }
            MirExprKind::If {
                condition,
                then_branch,
                else_branch: Some(else_branch),
            } if then_branch.stmts.is_empty()
                && then_branch
                    .tail_expr
                    .as_deref()
                    .is_some_and(can_speculate_kernel_expr)
                && can_speculate_kernel_expr(else_branch) =>
            {
                let (cond, cond_ty) = self.lower_par_kernel_expr(
                    condition,
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                let (yes, yes_ty) = self.lower_par_kernel_expr(
                    then_branch.tail_expr.as_deref().unwrap(),
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                let (no, no_ty) = self.lower_par_kernel_expr(
                    else_branch,
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                if cond_ty != MlirType::I1 || yes_ty != no_ty {
                    self.par_unsupported
                        .push("incompatible scalar select operands".into());
                }
                let res = self.fresh_val();
                body_ops.push(MlirOp::AvocetGeneric {
                    op_name: "arith.select".into(),
                    result: Some((res.clone(), yes_ty.clone())),
                    operands: vec![(cond, cond_ty), (yes, yes_ty.clone()), (no, no_ty)],
                    attrs: Vec::new(),
                });
                (res, yes_ty)
            }
            MirExprKind::Block(blk) => {
                if !blk.stmts.is_empty() {
                    self.par_unsupported
                        .push("statements in a kernel block".to_string());
                    let z = self.emit_default_value(&mty, body_ops);
                    return (z, mty);
                }
                if let Some(tail) = &blk.tail_expr {
                    self.lower_par_kernel_expr(
                        tail,
                        param_map,
                        captured_map,
                        captures,
                        outer_ops,
                        body_ops,
                    )
                } else {
                    let z = self.emit_default_value(&mty, body_ops);
                    (z, mty)
                }
            }
            _ => {
                self.par_unsupported
                    .push(kernel_expr_kind(&expr.kind).to_string());
                let z = self.emit_default_value(&mty, body_ops);
                (z, mty)
            }
        }
    }
}

fn can_speculate_kernel_expr(expr: &MirExpr) -> bool {
    match &expr.kind {
        MirExprKind::Local(_) | MirExprKind::IntLit(_) | MirExprKind::FloatLit(_) => true,
        MirExprKind::Unary {
            op: UnaryOp::Neg,
            operand,
        } => can_speculate_kernel_expr(operand),
        MirExprKind::Binary {
            op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul,
            left,
            right,
            ..
        } => can_speculate_kernel_expr(left) && can_speculate_kernel_expr(right),
        MirExprKind::Call {
            callee: MirCallee::BuiltinCast(_),
            args,
        } if args.len() == 1 => can_speculate_kernel_expr(&args[0].expr),
        MirExprKind::Block(block) if block.stmts.is_empty() => block
            .tail_expr
            .as_deref()
            .is_some_and(can_speculate_kernel_expr),
        _ => false,
    }
}

pub(super) fn collect_par_lambdas_in_block(
    block: &MirBlock,
    out: &mut HashMap<ByteSpan, (Vec<HirLambdaParam>, MirExpr)>,
) {
    for stmt in &block.stmts {
        match stmt {
            MirStmt::Let { value, .. }
            | MirStmt::Assign { value, .. }
            | MirStmt::Defer { body: value, .. }
            | MirStmt::Expr(value) => collect_par_lambdas_in_expr(value, out),
            MirStmt::Return { value: Some(v), .. } => collect_par_lambdas_in_expr(v, out),
            MirStmt::Assert {
                condition, message, ..
            } => {
                collect_par_lambdas_in_expr(condition, out);
                if let Some(m) = message {
                    collect_par_lambdas_in_expr(m, out);
                }
            }
            MirStmt::While {
                condition, body, ..
            } => {
                collect_par_lambdas_in_expr(condition, out);
                collect_par_lambdas_in_block(body, out);
            }
            MirStmt::For { plan, body, .. } => {
                plan.visit_exprs(|expr| collect_par_lambdas_in_expr(expr, out));
                collect_par_lambdas_in_block(body, out);
            }
            MirStmt::Const(_) | MirStmt::Return { value: None, .. } => {}
        }
    }
    if let Some(tail) = &block.tail_expr {
        collect_par_lambdas_in_expr(tail, out);
    }
}

fn collect_par_lambdas_in_expr(
    expr: &MirExpr,
    out: &mut HashMap<ByteSpan, (Vec<HirLambdaParam>, MirExpr)>,
) {
    match &expr.kind {
        MirExprKind::Call { callee, args } => {
            for a in args {
                collect_par_lambdas_in_expr(&a.expr, out);
            }
            if let MirCallee::ImportedFunction { module, name } = callee
                && module == "std.par"
                && matches!(name.as_str(), "map" | "zip_map" | "reduce")
            {
                let lambda_idx = if name == "map" { 1 } else { 2 };
                if let Some(arg) = args.get(lambda_idx)
                    && let MirExprKind::Lambda { params, body } = &arg.expr.kind
                {
                    out.insert(expr.span, (params.clone(), body.as_ref().clone()));
                }
            }
            if let MirCallee::Method { receiver, .. }
            | MirCallee::BuiltinFloatUnary(_, receiver)
            | MirCallee::BuiltinFloatMinMax { receiver, .. } = callee
            {
                collect_par_lambdas_in_expr(receiver, out);
            } else if let MirCallee::Dynamic(inner) = callee {
                collect_par_lambdas_in_expr(inner, out);
            }
        }
        MirExprKind::Unary { operand, .. } | MirExprKind::Try(operand) => {
            collect_par_lambdas_in_expr(operand, out);
        }
        MirExprKind::Binary { left, right, .. } => {
            collect_par_lambdas_in_expr(left, out);
            collect_par_lambdas_in_expr(right, out);
        }
        MirExprKind::Field { base, .. } => collect_par_lambdas_in_expr(base, out),
        MirExprKind::Index { base, index } => {
            collect_par_lambdas_in_expr(base, out);
            collect_par_lambdas_in_expr(index, out);
        }
        MirExprKind::Block(blk) | MirExprKind::AsyncBlock(blk) => {
            collect_par_lambdas_in_block(blk, out);
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_par_lambdas_in_expr(condition, out);
            collect_par_lambdas_in_block(then_branch, out);
            if let Some(eb) = else_branch {
                collect_par_lambdas_in_expr(eb, out);
            }
        }
        MirExprKind::ListLit(xs) | MirExprKind::TupleLit(xs) => {
            for x in xs {
                collect_par_lambdas_in_expr(x, out);
            }
        }
        MirExprKind::Match { scrutinee, arms } => {
            collect_par_lambdas_in_expr(scrutinee, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_par_lambdas_in_expr(g, out);
                }
                collect_par_lambdas_in_expr(&arm.body, out);
            }
        }
        MirExprKind::StructLit { fields, .. } => {
            for f in fields {
                collect_par_lambdas_in_expr(&f.value, out);
            }
        }
        MirExprKind::MapLit(entries) => {
            for entry in entries {
                collect_par_lambdas_in_expr(&entry.key, out);
                collect_par_lambdas_in_expr(&entry.value, out);
            }
        }
        MirExprKind::StringInterp(parts) => {
            for part in parts {
                if let avocet_mir::MirStringPart::Expr { expr, .. } = part {
                    collect_par_lambdas_in_expr(expr, out);
                }
            }
        }
        MirExprKind::Lambda { body, .. } => collect_par_lambdas_in_expr(body, out),
        _ => {}
    }
}

/// Short description of a kernel expression kind with no scalar MLIR lowering yet.
pub(super) fn kernel_expr_kind(kind: &MirExprKind) -> &'static str {
    match kind {
        MirExprKind::If { .. } => "'if' expression",
        MirExprKind::Match { .. } => "'match' expression",
        MirExprKind::Call { .. } => "function call",
        MirExprKind::Field { .. } => "field access",
        MirExprKind::Index { .. } => "indexing",
        MirExprKind::BoolLit(_) => "bool literal",
        MirExprKind::Unary { .. } => "logical 'not'",
        MirExprKind::ConstRef { .. } => "constant reference",
        _ => "unsupported expression",
    }
}
