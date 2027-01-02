//! Native CFG lowering for `std.par.map`, `std.par.zip_map`, and `std.par.reduce`, including
//! SIMD fast paths (`avocet-rt::simd`), fat-binary GPU dispatch, and general inline scalar loops.

use std::collections::HashMap;

use avocet_diag::ByteSpan;
use avocet_hir::{HirLambdaParam, LocalId, Ty};
use avocet_mir::par_kernel::{clamp_expr_bounds_proven_valid, float_kernel_without_traps};
use avocet_mir::{BodySource, MirBlock, MirCallee, MirExpr, MirExprKind, MirStmt};
use avocet_parser::{BinaryOp, UnaryOp};
use cranelift_codegen::ir::{
    Block, InstBuilder, MemFlags, StackSlotData, StackSlotKind, Type, Value,
    condcodes::{FloatCC, IntCC},
    types,
};
use cranelift_frontend::FunctionBuilder;

use avocet_hir::const_eval::{parse_float_literal, parse_int_literal};
use avocet_mir::par_kernel::{
    match_map_affine_expr, match_reduce_add_expr, match_scale_add_expr, match_zip_binop_expr,
};

use crate::checked_ops::{
    emit_bit_not, emit_cfg_bitop, emit_checked_clamp, emit_checked_integer_binop,
    emit_checked_shift, emit_native_check, emit_native_narrow_check, emit_native_numeric_cast,
    integer_bit_width, unsigned_order,
};
use crate::meta::{ProgramMeta, target_type_name};
use crate::runtime::TrapTable;
use crate::runtime_abi::LocalRtRefs;
use crate::value_ops::{
    clif_val_ty, list_elem_addr as elem_addr, list_element_stride, load_elem_word,
    load_layout_value, sign_extend_narrow, store_elem_word,
};

/// Collects every inline lambda in `block`, indexed by source span, so CFG `MirRvalue::Lambda`
/// instructions for `std.par` kernels can recover their parameter IDs and kernel body.
pub(crate) fn collect_par_lambdas(
    block: &MirBlock,
) -> HashMap<ByteSpan, (&[HirLambdaParam], &MirExpr)> {
    let mut out = HashMap::new();
    walk_block(block, &mut out);
    out
}

fn walk_block<'a>(
    block: &'a MirBlock,
    out: &mut HashMap<ByteSpan, (&'a [HirLambdaParam], &'a MirExpr)>,
) {
    for stmt in &block.stmts {
        match stmt {
            MirStmt::Let { value, .. } => walk_expr(value, out),
            MirStmt::Const(_) => {}
            MirStmt::Assign { target, value, .. } => {
                walk_expr(target, out);
                walk_expr(value, out);
            }
            MirStmt::Return { value, .. } => {
                if let Some(v) = value {
                    walk_expr(v, out);
                }
            }
            MirStmt::Assert {
                condition, message, ..
            } => {
                walk_expr(condition, out);
                if let Some(m) = message {
                    walk_expr(m, out);
                }
            }
            MirStmt::While {
                condition, body, ..
            } => {
                walk_expr(condition, out);
                walk_block(body, out);
            }
            MirStmt::For { plan, body, .. } => {
                match &plan.source {
                    avocet_mir::MirIterationSource::Expression(expr) => walk_expr(expr, out),
                    avocet_mir::MirIterationSource::Range(range) => {
                        for expr in range.expressions() {
                            walk_expr(expr, out);
                        }
                    }
                }
                walk_block(body, out);
            }
            MirStmt::Defer { body, .. } => walk_expr(body, out),
            MirStmt::Expr(e) => walk_expr(e, out),
        }
    }
    if let Some(tail) = &block.tail_expr {
        walk_expr(tail, out);
    }
}

fn walk_expr<'a>(
    expr: &'a MirExpr,
    out: &mut HashMap<ByteSpan, (&'a [HirLambdaParam], &'a MirExpr)>,
) {
    match &expr.kind {
        MirExprKind::Lambda { params, body } => {
            out.insert(expr.span, (params.as_slice(), body.as_ref()));
            walk_expr(body, out);
        }
        MirExprKind::Call { callee, args } => {
            match callee {
                MirCallee::Method { receiver, .. }
                | MirCallee::BuiltinFloatUnary(_, receiver)
                | MirCallee::BuiltinFloatMinMax { receiver, .. } => walk_expr(receiver, out),
                MirCallee::Dynamic(inner) => walk_expr(inner, out),
                _ => {}
            }
            for arg in args {
                walk_expr(&arg.expr, out);
            }
        }
        MirExprKind::Unary { operand, .. }
        | MirExprKind::Try(operand)
        | MirExprKind::Old { inner: operand, .. } => walk_expr(operand, out),
        MirExprKind::Binary { left, right, .. } => {
            walk_expr(left, out);
            walk_expr(right, out);
        }
        MirExprKind::Field { base, .. } => walk_expr(base, out),
        MirExprKind::Index { base, index } => {
            walk_expr(base, out);
            walk_expr(index, out);
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            walk_expr(condition, out);
            walk_block(then_branch, out);
            if let Some(eb) = else_branch {
                walk_expr(eb, out);
            }
        }
        MirExprKind::Block(b) | MirExprKind::AsyncBlock(b) => walk_block(b, out),
        MirExprKind::Match { scrutinee, arms } => {
            walk_expr(scrutinee, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    walk_expr(g, out);
                }
                walk_expr(&arm.body, out);
            }
        }
        MirExprKind::ListLit(es) | MirExprKind::TupleLit(es) => {
            for e in es {
                walk_expr(e, out);
            }
        }
        MirExprKind::StructLit { fields, .. } => {
            for f in fields {
                walk_expr(&f.value, out);
            }
        }
        MirExprKind::MapLit(entries) => {
            for entry in entries {
                walk_expr(&entry.key, out);
                walk_expr(&entry.value, out);
            }
        }
        MirExprKind::StringInterp(parts) => {
            for p in parts {
                if let avocet_mir::MirStringPart::Expr { expr, .. } = p {
                    walk_expr(expr, out);
                }
            }
        }
        _ => {}
    }
}

fn box_to_i64(builder: &mut FunctionBuilder<'_>, val: Value, ty: &Ty) -> Value {
    match clif_val_ty(ty) {
        types::F64 => builder.ins().bitcast(types::I64, MemFlags::new(), val),
        types::F32 => {
            let b32 = builder.ins().bitcast(types::I32, MemFlags::new(), val);
            builder.ins().uextend(types::I64, b32)
        }
        _ => val,
    }
}

fn unbox_from_i64(builder: &mut FunctionBuilder<'_>, val: Value, ty: &Ty) -> Value {
    match clif_val_ty(ty) {
        types::F64 => builder.ins().bitcast(types::F64, MemFlags::new(), val),
        types::F32 => {
            let b32 = builder.ins().ireduce(types::I32, val);
            builder.ins().bitcast(types::F32, MemFlags::new(), b32)
        }
        _ => sign_extend_narrow(builder, val, ty),
    }
}

fn begin_gpu_dispatch(
    builder: &mut FunctionBuilder<'_>,
    meta: &ProgramMeta<'_>,
    rt: &LocalRtRefs,
    ptr_ty: Type,
    span: ByteSpan,
    inputs: (Value, Option<Value>),
    read_outer: &mut dyn FnMut(&mut FunctionBuilder<'_>, usize) -> Result<Value, String>,
) -> Result<Option<Block>, String> {
    let Some(&(id, captures)) = meta.gpu_sites.get(&span) else {
        return Ok(None);
    };
    let Some(dispatch) = rt.gpu_dispatch else {
        return Ok(None);
    };
    let null = builder.ins().iconst(ptr_ty, 0);
    let ptr = if captures.is_empty() {
        null
    } else {
        let slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            (captures.len() * 8) as u32,
            3,
        ));
        for (idx, &local) in captures.iter().enumerate() {
            let value = read_outer(builder, local)?;
            let value = match builder.func.dfg.value_type(value) {
                types::F32 => {
                    let bits = builder.ins().bitcast(types::I32, MemFlags::new(), value);
                    builder.ins().uextend(types::I64, bits)
                }
                types::F64 => builder.ins().bitcast(types::I64, MemFlags::new(), value),
                _ => value,
            };
            builder.ins().stack_store(value, slot, (idx * 8) as i32);
        }
        builder.ins().stack_addr(ptr_ty, slot, 0)
    };
    let id = builder.ins().iconst(types::I64, id as i64);
    let (a, b) = inputs;
    let call = builder
        .ins()
        .call(dispatch, &[id, a, b.unwrap_or(null), ptr]);
    let result = builder.inst_results(call)[0];
    let gpu_succeeded = builder.ins().icmp_imm(IntCC::NotEqual, result, 0);
    let cpu = builder.create_block();
    let join = builder.create_block();
    builder.append_block_param(join, ptr_ty);
    builder.ins().brif(gpu_succeeded, join, &[result], cpu, &[]);
    builder.switch_to_block(cpu);
    Ok(Some(join))
}

fn finish_gpu_dispatch(
    builder: &mut FunctionBuilder<'_>,
    join: Option<Block>,
    result: Value,
) -> Value {
    if let Some(join) = join {
        builder.ins().jump(join, &[result]);
        builder.switch_to_block(join);
        builder.block_params(join)[0]
    } else {
        result
    }
}

/// Checks the `ensures` of `std.par.map` or `zip_map` for a list that the runtime made from
/// `input`. The loops generated here allocate the result with the length of the input instead.
fn check_result_length(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    (result, input): (Value, Value),
    (name, condition, span): (&str, &str, ByteSpan),
    ret_clif_ty: Type,
    traps: &mut TrapTable,
    is_aot: bool,
) -> Value {
    let id = traps.register_builtin_postcondition(name.into(), condition.into(), span);
    let trap = if is_aot {
        traps.aot_operand(id)
    } else {
        i64::from(id)
    };
    let [found, expected] =
        [result, input].map(|list| builder.ins().load(types::I64, MemFlags::new(), list, 0));
    let equal = builder.ins().icmp(IntCC::Equal, found, expected);
    emit_native_check(builder, rt.trap, ret_clif_ty, equal, trap);
    result
}

struct KernelEnv<'a> {
    meta: &'a ProgramMeta<'a>,
    source: &'a BodySource,
    locals: HashMap<usize, Value>,
    trap: cranelift_codegen::ir::FuncRef,
    record_shift_context: cranelift_codegen::ir::FuncRef,
    record_clamp_context: cranelift_codegen::ir::FuncRef,
    riscv64: bool,
    ret_clif_ty: Type,
    traps: &'a mut TrapTable,
    is_aot: bool,
    read_outer: &'a mut dyn FnMut(&mut FunctionBuilder<'_>, usize) -> Result<Value, String>,
}

impl KernelEnv<'_> {
    fn overflow_trap(&mut self, ty: &Ty, span: ByteSpan) -> i64 {
        let id = self.traps.register_integer_overflow(span, ty.to_string());
        if self.is_aot {
            self.traps.aot_operand(id)
        } else {
            i64::from(id)
        }
    }

    fn checked(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        op: BinaryOp,
        lhs: Value,
        rhs: Value,
        ty: &Ty,
        span: ByteSpan,
    ) -> Value {
        let overflow = self.overflow_trap(ty, span);
        let division = if matches!(op, BinaryOp::Div | BinaryOp::Mod) {
            let id = self.traps.register_division_by_zero(span);
            Some(if self.is_aot {
                self.traps.aot_operand(id)
            } else {
                i64::from(id)
            })
        } else {
            None
        };
        let value = emit_checked_integer_binop(
            builder,
            self.trap,
            self.riscv64,
            self.ret_clif_ty,
            op,
            lhs,
            rhs,
            *ty == Ty::U64,
            Some(overflow),
            division,
        );
        if let Some((min, max)) = ty.narrow_int_range() {
            emit_native_narrow_check(
                builder,
                self.trap,
                self.ret_clif_ty,
                value,
                (overflow, min, max),
            );
        }
        value
    }

    fn eval(&mut self, builder: &mut FunctionBuilder<'_>, expr: &MirExpr) -> Result<Value, String> {
        match &expr.kind {
            MirExprKind::IntLit(raw) => {
                Ok(builder.ins().iconst(types::I64, parse_int_literal(raw)?))
            }
            MirExprKind::FloatLit(raw) => {
                if expr.ty == Ty::F32 {
                    Ok(builder.ins().f32const(parse_float_literal::<f32>(raw)?))
                } else {
                    Ok(builder.ins().f64const(parse_float_literal::<f64>(raw)?))
                }
            }
            MirExprKind::BoolLit(b) => Ok(builder.ins().iconst(types::I64, i64::from(*b))),
            MirExprKind::Local(LocalId(id)) => {
                if let Some(&v) = self.locals.get(id) {
                    Ok(v)
                } else {
                    (self.read_outer)(builder, *id)
                }
            }
            MirExprKind::Field { base, field, .. } => {
                let base_val = self.eval(builder, base)?;
                if field == "len" && matches!(base.ty, Ty::List(_)) {
                    return Ok(builder.ins().load(types::I64, MemFlags::new(), base_val, 0));
                }
                let sname = target_type_name(&base.ty);
                let (offset, fty) = self
                    .meta
                    .record_slot(&base.ty, field)
                    .ok_or_else(|| format!("unknown field '{sname}.{field}' in std.par kernel"))?;
                Ok(load_layout_value(builder, base_val, offset as i32, &fty))
            }
            MirExprKind::Unary { op, operand } => {
                let v = self.eval(builder, operand)?;
                match op {
                    UnaryOp::Neg => {
                        if operand.ty.is_float() {
                            Ok(builder.ins().fneg(v))
                        } else {
                            let zero = builder.ins().iconst(types::I64, 0);
                            Ok(self.checked(
                                builder,
                                BinaryOp::Sub,
                                zero,
                                v,
                                &operand.ty,
                                expr.span,
                            ))
                        }
                    }
                    UnaryOp::Not => {
                        let c = builder.ins().icmp_imm(IntCC::Equal, v, 0);
                        Ok(builder.ins().uextend(types::I64, c))
                    }
                    UnaryOp::BitNot => Ok(emit_bit_not(builder, v, &operand.ty)),
                    UnaryOp::Await => Err("'await' is not allowed inside std.par kernels".into()),
                }
            }
            MirExprKind::Binary {
                op: op @ (BinaryOp::And | BinaryOp::Or),
                left,
                right,
                ..
            } => {
                let lhs = self.eval(builder, left)?;
                let rhs_bb = builder.create_block();
                let merge_bb = builder.create_block();
                builder.append_block_param(merge_bb, types::I64);
                match op {
                    BinaryOp::And => {
                        let zero = builder.ins().iconst(types::I64, 0);
                        builder.ins().brif(lhs, rhs_bb, &[], merge_bb, &[zero]);
                    }
                    BinaryOp::Or => {
                        let one = builder.ins().iconst(types::I64, 1);
                        builder.ins().brif(lhs, merge_bb, &[one], rhs_bb, &[]);
                    }
                    _ => unreachable!(),
                }
                builder.switch_to_block(rhs_bb);
                let rhs = self.eval(builder, right)?;
                let rhs_b = builder.ins().icmp_imm(IntCC::NotEqual, rhs, 0);
                let rhs_i64 = builder.ins().uextend(types::I64, rhs_b);
                builder.ins().jump(merge_bb, &[rhs_i64]);
                builder.switch_to_block(merge_bb);
                Ok(builder.block_params(merge_bb)[0])
            }
            MirExprKind::Binary {
                op, left, right, ..
            } => {
                let lv = self.eval(builder, left)?;
                let rv = self.eval(builder, right)?;
                if left.ty.is_float() {
                    Ok(match op {
                        BinaryOp::Add => builder.ins().fadd(lv, rv),
                        BinaryOp::Sub => builder.ins().fsub(lv, rv),
                        BinaryOp::Mul => builder.ins().fmul(lv, rv),
                        BinaryOp::Div => builder.ins().fdiv(lv, rv),
                        BinaryOp::Eq => {
                            let c = builder.ins().fcmp(FloatCC::Equal, lv, rv);
                            builder.ins().uextend(types::I64, c)
                        }
                        BinaryOp::Ne => {
                            let c = builder.ins().fcmp(FloatCC::NotEqual, lv, rv);
                            builder.ins().uextend(types::I64, c)
                        }
                        BinaryOp::Lt => {
                            let c = builder.ins().fcmp(FloatCC::LessThan, lv, rv);
                            builder.ins().uextend(types::I64, c)
                        }
                        BinaryOp::Le => {
                            let c = builder.ins().fcmp(FloatCC::LessThanOrEqual, lv, rv);
                            builder.ins().uextend(types::I64, c)
                        }
                        BinaryOp::Gt => {
                            let c = builder.ins().fcmp(FloatCC::GreaterThan, lv, rv);
                            builder.ins().uextend(types::I64, c)
                        }
                        BinaryOp::Ge => {
                            let c = builder.ins().fcmp(FloatCC::GreaterThanOrEqual, lv, rv);
                            builder.ins().uextend(types::I64, c)
                        }
                        _ => return Err(format!("unsupported float op {op:?} in std.par kernel")),
                    })
                } else {
                    Ok(match op {
                        BinaryOp::Add
                        | BinaryOp::Sub
                        | BinaryOp::Mul
                        | BinaryOp::Div
                        | BinaryOp::Mod => self.checked(
                            builder,
                            *op,
                            lv,
                            rv,
                            &left.ty,
                            self.source.numeric_trap_span(expr),
                        ),
                        BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => {
                            emit_cfg_bitop(builder, *op, lv, rv, &left.ty)
                        }
                        BinaryOp::Shl | BinaryOp::Shr => {
                            let width = integer_bit_width(&left.ty);
                            let id = self.traps.register_invalid_shift_count(
                                self.source.numeric_trap_span(expr),
                                left.ty.to_string(),
                                right.ty.to_string(),
                                width,
                            );
                            let trap_operand = if self.is_aot {
                                self.traps.aot_operand(id)
                            } else {
                                i64::from(id)
                            };
                            emit_checked_shift(
                                builder,
                                self.record_shift_context,
                                self.trap,
                                self.ret_clif_ty,
                                rv,
                                &left.ty,
                                &right.ty,
                                width,
                                trap_operand,
                            );
                            emit_cfg_bitop(builder, *op, lv, rv, &left.ty)
                        }
                        BinaryOp::Eq => {
                            let c = builder.ins().icmp(IntCC::Equal, lv, rv);
                            builder.ins().uextend(types::I64, c)
                        }
                        BinaryOp::Ne => {
                            let c = builder.ins().icmp(IntCC::NotEqual, lv, rv);
                            builder.ins().uextend(types::I64, c)
                        }
                        BinaryOp::Lt => {
                            let c = builder.ins().icmp(
                                if left.ty == Ty::U64 {
                                    unsigned_order(*op)
                                } else {
                                    IntCC::SignedLessThan
                                },
                                lv,
                                rv,
                            );
                            builder.ins().uextend(types::I64, c)
                        }
                        BinaryOp::Le => {
                            let c = builder.ins().icmp(
                                if left.ty == Ty::U64 {
                                    unsigned_order(*op)
                                } else {
                                    IntCC::SignedLessThanOrEqual
                                },
                                lv,
                                rv,
                            );
                            builder.ins().uextend(types::I64, c)
                        }
                        BinaryOp::Gt => {
                            let c = builder.ins().icmp(
                                if left.ty == Ty::U64 {
                                    unsigned_order(*op)
                                } else {
                                    IntCC::SignedGreaterThan
                                },
                                lv,
                                rv,
                            );
                            builder.ins().uextend(types::I64, c)
                        }
                        BinaryOp::Ge => {
                            let c = builder.ins().icmp(
                                if left.ty == Ty::U64 {
                                    unsigned_order(*op)
                                } else {
                                    IntCC::SignedGreaterThanOrEqual
                                },
                                lv,
                                rv,
                            );
                            builder.ins().uextend(types::I64, c)
                        }
                        _ => return Err(format!("unsupported int op {op:?} in std.par kernel")),
                    })
                }
            }
            MirExprKind::Call {
                callee: MirCallee::BuiltinFloatUnary(op, receiver),
                args,
            } if args.is_empty() => {
                let value = self.eval(builder, receiver)?;
                Ok(match op {
                    avocet_hir::FloatUnaryOp::Abs => builder.ins().fabs(value),
                    avocet_hir::FloatUnaryOp::Sqrt => builder.ins().sqrt(value),
                })
            }
            MirExprKind::Call {
                callee: MirCallee::BuiltinFloatMinMax { receiver, is_max },
                args,
            } if args.len() == 1 => {
                let lhs = self.eval(builder, receiver)?;
                let rhs = self.eval(builder, &args[0].expr)?;
                Ok(if *is_max {
                    builder.ins().fmax(lhs, rhs)
                } else {
                    builder.ins().fmin(lhs, rhs)
                })
            }
            MirExprKind::Call {
                callee:
                    MirCallee::Method {
                        receiver, method, ..
                    },
                args,
            } if method == "$numeric_clamp" && args.len() == 2 => {
                let val = self.eval(builder, receiver)?;
                let lo = self.eval(builder, &args[0].expr)?;
                let hi = self.eval(builder, &args[1].expr)?;
                let id = self
                    .traps
                    .register_invalid_clamp_bounds(expr.span, expr.ty.to_string());
                let trap_operand = if self.is_aot {
                    self.traps.aot_operand(id)
                } else {
                    i64::from(id)
                };
                Ok(emit_checked_clamp(
                    builder,
                    self.record_clamp_context,
                    self.trap,
                    self.ret_clif_ty,
                    val,
                    lo,
                    hi,
                    &expr.ty,
                    clamp_expr_bounds_proven_valid(&expr.ty, &args[0].expr, &args[1].expr),
                    trap_operand,
                ))
            }
            MirExprKind::Call {
                callee: MirCallee::BuiltinCast(target_ty),
                args,
            } => {
                let arg = args
                    .first()
                    .ok_or("cast in std.par kernel requires 1 arg")?;
                let v = self.eval(builder, &arg.expr)?;
                let overflow = target_ty
                    .is_int()
                    .then(|| self.overflow_trap(target_ty, expr.span));
                Ok(emit_native_numeric_cast(
                    builder,
                    self.trap,
                    self.ret_clif_ty,
                    v,
                    &arg.expr.ty,
                    target_ty,
                    overflow,
                ))
            }
            MirExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let cond = self.eval(builder, condition)?;
                let then_bb = builder.create_block();
                let else_bb = builder.create_block();
                let merge_bb = builder.create_block();
                let res_ty = clif_val_ty(&expr.ty);
                builder.append_block_param(merge_bb, res_ty);
                builder.ins().brif(cond, then_bb, &[], else_bb, &[]);

                builder.switch_to_block(then_bb);
                let tv = self.eval_block(builder, then_branch)?;
                builder.ins().jump(merge_bb, &[tv]);

                builder.switch_to_block(else_bb);
                let ev = match else_branch {
                    Some(eb) => self.eval(builder, eb)?,
                    None => builder.ins().iconst(types::I64, 0),
                };
                builder.ins().jump(merge_bb, &[ev]);

                builder.switch_to_block(merge_bb);
                Ok(builder.block_params(merge_bb)[0])
            }
            MirExprKind::Block(b) => self.eval_block(builder, b),
            other => Err(format!(
                "unsupported expression in std.par kernel: {other:?}"
            )),
        }
    }

    fn eval_block(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        block: &MirBlock,
    ) -> Result<Value, String> {
        for stmt in &block.stmts {
            match stmt {
                MirStmt::Let {
                    local_id, value, ..
                } => {
                    let v = self.eval(builder, value)?;
                    self.locals.insert(local_id.0, v);
                }
                MirStmt::Const(_) => {}
                MirStmt::Expr(e) => {
                    let _ = self.eval(builder, e)?;
                }
                other => {
                    return Err(format!(
                        "unsupported statement in std.par kernel: {other:?}"
                    ));
                }
            }
        }
        match &block.tail_expr {
            Some(tail) => self.eval(builder, tail),
            None => Ok(builder.ins().iconst(types::I64, 0)),
        }
    }
}

/// Emits a native `std.par.map`, `std.par.zip_map`, or `std.par.reduce` call on the CFG path.
#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_std_par_call(
    builder: &mut FunctionBuilder<'_>,
    meta: &ProgramMeta<'_>,
    source: &BodySource,
    rt: &LocalRtRefs,
    ptr_ty: Type,
    name: &str,
    args: &[(Value, Ty)],
    lambda: (&[HirLambdaParam], &MirExpr),
    ret_ty: &Ty,
    span: ByteSpan,
    ret_clif_ty: Type,
    traps: &mut TrapTable,
    is_aot: bool,
    read_outer: &mut dyn FnMut(&mut FunctionBuilder<'_>, usize) -> Result<Value, String>,
) -> Result<Value, String> {
    let (params, body) = lambda;
    match name {
        "zip_map" => {
            if args.len() != 3 || params.len() != 2 {
                return Err("std.par.zip_map expects 3 arguments and a 2-param lambda".into());
            }
            let (a_ptr, ref a_ty) = args[0];
            let (b_ptr, ref b_ty) = args[1];
            let x_id = params[0].local_id;
            let y_id = params[1].local_id;
            let a_elem = match a_ty {
                Ty::List(e) => e.as_ref().clone(),
                _ => Ty::I64,
            };
            let b_elem = match b_ty {
                Ty::List(e) => e.as_ref().clone(),
                _ => Ty::I64,
            };
            let out_elem = match ret_ty {
                Ty::List(e) => e.as_ref().clone(),
                _ => a_elem.clone(),
            };
            let gpu = begin_gpu_dispatch(
                builder,
                meta,
                rt,
                ptr_ty,
                span,
                (a_ptr, Some(b_ptr)),
                read_outer,
            )?;

            // SIMD Fast-Path 1: `scale_add` (`alpha * x + y` on `[f64]` or `[f32]`)
            if a_elem == b_elem
                && a_elem == out_elem
                && matches!(a_elem, Ty::F64 | Ty::F32)
                && let Some((alpha_expr, swapped)) = match_scale_add_expr(body, x_id, y_id)
                && float_kernel_without_traps(alpha_expr)
            {
                let mut env = KernelEnv {
                    meta,
                    source,
                    trap: rt.trap,
                    record_shift_context: rt.record_shift_context,
                    record_clamp_context: rt.record_clamp_context,
                    riscv64: rt.riscv64,
                    ret_clif_ty,
                    traps,
                    is_aot,
                    locals: HashMap::new(),
                    read_outer,
                };
                let alpha_val = env.eval(builder, alpha_expr)?;
                let (first, second) = if swapped {
                    (b_ptr, a_ptr)
                } else {
                    (a_ptr, b_ptr)
                };
                let func = match (a_elem, gpu.is_some()) {
                    (Ty::F64, true) => rt.gpu_scale_add_f64.expect("fat AOT"),
                    (Ty::F64, false) => rt.par_scale_add_f64,
                    (_, true) => rt.gpu_scale_add_f32.expect("fat AOT"),
                    (_, false) => rt.par_scale_add_f32,
                };
                let call = builder.ins().call(func, &[first, second, alpha_val]);
                let result = builder.inst_results(call)[0];
                let result = finish_gpu_dispatch(builder, gpu, result);
                return Ok(check_result_length(
                    builder,
                    rt,
                    (result, a_ptr),
                    ("std.par.zip_map", "result.len == a.len", span),
                    ret_clif_ty,
                    traps,
                    is_aot,
                ));
            }

            // SIMD Fast-Path 2: `zip_map(a, b, |x, y| x <op> y)` on `[f64]`
            if a_elem == Ty::F64
                && b_elem == Ty::F64
                && out_elem == Ty::F64
                && let Some(op_code) = match_zip_binop_expr(body, x_id, y_id)
            {
                let op_v = builder.ins().iconst(types::I64, op_code);
                let call = builder
                    .ins()
                    .call(rt.par_zip_binop_f64, &[a_ptr, b_ptr, op_v]);
                let result = builder.inst_results(call)[0];
                let result = finish_gpu_dispatch(builder, gpu, result);
                return Ok(check_result_length(
                    builder,
                    rt,
                    (result, a_ptr),
                    ("std.par.zip_map", "result.len == a.len", span),
                    ret_clif_ty,
                    traps,
                    is_aot,
                ));
            }

            // General inline loop fallback
            let len_a = builder.ins().load(types::I64, MemFlags::new(), a_ptr, 0);
            let len_b = builder.ins().load(types::I64, MemFlags::new(), b_ptr, 0);
            let a_lt_b = builder.ins().icmp(IntCC::SignedLessThan, len_a, len_b);
            let n = builder.ins().select(a_lt_b, len_a, len_b);
            let a_stride = list_element_stride(&a_elem, meta.structs);
            let b_stride = list_element_stride(&b_elem, meta.structs);
            let out_stride = list_element_stride(&out_elem, meta.structs);
            let out_stride_v = builder.ins().iconst(types::I64, out_stride as i64);
            let alloc = builder
                .ins()
                .call(rt.par_alloc_list_layout, &[n, out_stride_v]);
            let out_ptr = builder.inst_results(alloc)[0];
            let a_data = builder.ins().load(ptr_ty, MemFlags::new(), a_ptr, 16);
            let b_data = builder.ins().load(ptr_ty, MemFlags::new(), b_ptr, 16);
            let out_data = builder.ins().load(ptr_ty, MemFlags::new(), out_ptr, 16);

            let hdr_bb = builder.create_block();
            let body_bb = builder.create_block();
            let exit_bb = builder.create_block();
            builder.append_block_param(hdr_bb, types::I64);
            let zero = builder.ins().iconst(types::I64, 0);
            builder.ins().jump(hdr_bb, &[zero]);

            builder.switch_to_block(hdr_bb);
            let idx = builder.block_params(hdr_bb)[0];
            let cond = builder.ins().icmp(IntCC::SignedLessThan, idx, n);
            builder.ins().brif(cond, body_bb, &[], exit_bb, &[]);

            builder.switch_to_block(body_bb);
            let a_addr = elem_addr(builder, a_data, idx, a_stride);
            let b_addr = elem_addr(builder, b_data, idx, b_stride);
            let raw_x = load_elem_word(builder, a_addr, a_stride);
            let raw_y = load_elem_word(builder, b_addr, b_stride);
            let vx = unbox_from_i64(builder, raw_x, &a_elem);
            let vy = unbox_from_i64(builder, raw_y, &b_elem);
            let mut env = KernelEnv {
                meta,
                source,
                trap: rt.trap,
                record_shift_context: rt.record_shift_context,
                record_clamp_context: rt.record_clamp_context,
                riscv64: rt.riscv64,
                ret_clif_ty,
                traps,
                is_aot,
                locals: HashMap::from([(x_id.0, vx), (y_id.0, vy)]),
                read_outer,
            };
            let out_v = env.eval(builder, body)?;
            let boxed = box_to_i64(builder, out_v, &out_elem);
            let out_addr = elem_addr(builder, out_data, idx, out_stride);
            store_elem_word(builder, boxed, out_addr, out_stride);
            let next = builder.ins().iadd_imm(idx, 1);
            builder.ins().jump(hdr_bb, &[next]);

            builder.switch_to_block(exit_bb);
            Ok(finish_gpu_dispatch(builder, gpu, out_ptr))
        }
        "map" => {
            if args.len() != 2 || params.len() != 1 {
                return Err("std.par.map expects 2 arguments and a 1-param lambda".into());
            }
            let (xs_ptr, ref xs_ty) = args[0];
            let x_id = params[0].local_id;
            let in_elem = match xs_ty {
                Ty::List(e) => e.as_ref().clone(),
                _ => Ty::I64,
            };
            let out_elem = match ret_ty {
                Ty::List(e) => e.as_ref().clone(),
                _ => in_elem.clone(),
            };
            let gpu =
                begin_gpu_dispatch(builder, meta, rt, ptr_ty, span, (xs_ptr, None), read_outer)?;

            // SIMD Fast-Path: affine map `alpha * x + beta` on `[f64]`
            if in_elem == Ty::F64
                && out_elem == Ty::F64
                && let Some((alpha_opt, beta_opt)) = match_map_affine_expr(body, x_id)
                && alpha_opt
                    .into_iter()
                    .chain(beta_opt)
                    .all(float_kernel_without_traps)
                && (gpu.is_none() || (alpha_opt.is_some() && beta_opt.is_some()))
            {
                let mut env = KernelEnv {
                    meta,
                    source,
                    trap: rt.trap,
                    record_shift_context: rt.record_shift_context,
                    record_clamp_context: rt.record_clamp_context,
                    riscv64: rt.riscv64,
                    ret_clif_ty,
                    traps,
                    is_aot,
                    locals: HashMap::new(),
                    read_outer,
                };
                let alpha_v = match alpha_opt {
                    Some(ae) => env.eval(builder, ae)?,
                    None => builder.ins().f64const(1.0),
                };
                let beta_v = match beta_opt {
                    Some(be) => env.eval(builder, be)?,
                    None => builder.ins().f64const(0.0),
                };
                let func = if gpu.is_some() {
                    rt.gpu_map_affine_f64.expect("fat AOT")
                } else {
                    rt.par_map_affine_f64
                };
                let call = builder.ins().call(func, &[xs_ptr, alpha_v, beta_v]);
                let result = builder.inst_results(call)[0];
                let result = finish_gpu_dispatch(builder, gpu, result);
                return Ok(check_result_length(
                    builder,
                    rt,
                    (result, xs_ptr),
                    ("std.par.map", "result.len == items.len", span),
                    ret_clif_ty,
                    traps,
                    is_aot,
                ));
            }

            // General inline loop fallback
            let n = builder.ins().load(types::I64, MemFlags::new(), xs_ptr, 0);
            let in_stride = list_element_stride(&in_elem, meta.structs);
            let out_stride = list_element_stride(&out_elem, meta.structs);
            let out_stride_v = builder.ins().iconst(types::I64, out_stride as i64);
            let alloc = builder
                .ins()
                .call(rt.par_alloc_list_layout, &[n, out_stride_v]);
            let out_ptr = builder.inst_results(alloc)[0];
            let xs_data = builder.ins().load(ptr_ty, MemFlags::new(), xs_ptr, 16);
            let out_data = builder.ins().load(ptr_ty, MemFlags::new(), out_ptr, 16);

            let hdr_bb = builder.create_block();
            let body_bb = builder.create_block();
            let exit_bb = builder.create_block();
            builder.append_block_param(hdr_bb, types::I64);
            let zero = builder.ins().iconst(types::I64, 0);
            builder.ins().jump(hdr_bb, &[zero]);

            builder.switch_to_block(hdr_bb);
            let idx = builder.block_params(hdr_bb)[0];
            let cond = builder.ins().icmp(IntCC::SignedLessThan, idx, n);
            builder.ins().brif(cond, body_bb, &[], exit_bb, &[]);

            builder.switch_to_block(body_bb);
            let in_addr = elem_addr(builder, xs_data, idx, in_stride);
            let raw_x = load_elem_word(builder, in_addr, in_stride);
            let vx = unbox_from_i64(builder, raw_x, &in_elem);
            let mut env = KernelEnv {
                meta,
                source,
                trap: rt.trap,
                record_shift_context: rt.record_shift_context,
                record_clamp_context: rt.record_clamp_context,
                riscv64: rt.riscv64,
                ret_clif_ty,
                traps,
                is_aot,
                locals: HashMap::from([(x_id.0, vx)]),
                read_outer,
            };
            let out_v = env.eval(builder, body)?;
            let boxed = box_to_i64(builder, out_v, &out_elem);
            let out_addr = elem_addr(builder, out_data, idx, out_stride);
            store_elem_word(builder, boxed, out_addr, out_stride);
            let next = builder.ins().iadd_imm(idx, 1);
            builder.ins().jump(hdr_bb, &[next]);

            builder.switch_to_block(exit_bb);
            Ok(finish_gpu_dispatch(builder, gpu, out_ptr))
        }
        "reduce" => {
            if args.len() != 3 || params.len() != 2 {
                return Err("std.par.reduce expects 3 arguments and a 2-param lambda".into());
            }
            let (xs_ptr, ref xs_ty) = args[0];
            let (init_v, _) = args[1];
            let acc_id = params[0].local_id;
            let x_id = params[1].local_id;
            let elem_ty = match xs_ty {
                Ty::List(e) => e.as_ref().clone(),
                _ => ret_ty.clone(),
            };
            let is_add = match_reduce_add_expr(body, acc_id, x_id);

            // Integer reduction must check each intermediate result; only floats use SIMD.
            if is_add && elem_ty == *ret_ty {
                let rt_fn = match ret_ty {
                    Ty::F64 => Some(rt.par_reduce_sum_f64),
                    Ty::F32 => Some(rt.par_reduce_sum_f32),
                    _ => None,
                };
                if let Some(func) = rt_fn {
                    let call = builder.ins().call(func, &[xs_ptr, init_v]);
                    return Ok(builder.inst_results(call)[0]);
                }
            }

            // General inline reduction loop fallback
            let n = builder.ins().load(types::I64, MemFlags::new(), xs_ptr, 0);
            let xs_data = builder.ins().load(ptr_ty, MemFlags::new(), xs_ptr, 16);
            let x_stride = list_element_stride(&elem_ty, meta.structs);
            let acc_clif_ty = clif_val_ty(ret_ty);

            let hdr_bb = builder.create_block();
            let body_bb = builder.create_block();
            let exit_bb = builder.create_block();
            builder.append_block_param(hdr_bb, types::I64);
            builder.append_block_param(hdr_bb, acc_clif_ty);

            let zero = builder.ins().iconst(types::I64, 0);
            builder.ins().jump(hdr_bb, &[zero, init_v]);

            builder.switch_to_block(hdr_bb);
            let idx = builder.block_params(hdr_bb)[0];
            let cur_acc = builder.block_params(hdr_bb)[1];
            let cond = builder.ins().icmp(IntCC::SignedLessThan, idx, n);
            builder.ins().brif(cond, body_bb, &[], exit_bb, &[]);

            builder.switch_to_block(body_bb);
            let x_addr = elem_addr(builder, xs_data, idx, x_stride);
            let raw_x = load_elem_word(builder, x_addr, x_stride);
            let vx = unbox_from_i64(builder, raw_x, &elem_ty);
            let mut env = KernelEnv {
                meta,
                source,
                trap: rt.trap,
                record_shift_context: rt.record_shift_context,
                record_clamp_context: rt.record_clamp_context,
                riscv64: rt.riscv64,
                ret_clif_ty,
                traps,
                is_aot,
                locals: HashMap::from([(acc_id.0, cur_acc), (x_id.0, vx)]),
                read_outer,
            };
            let next_acc = env.eval(builder, body)?;
            let next_idx = builder.ins().iadd_imm(idx, 1);
            builder.ins().jump(hdr_bb, &[next_idx, next_acc]);

            builder.switch_to_block(exit_bb);
            Ok(cur_acc)
        }
        other => Err(format!("unknown std.par function '{other}'")),
    }
}
