//! Native Cranelift contract wrapper (`requires`, `old(...)`, `ensures`) around a compiled CFG
//! function body, independent of the legacy tree emitter.

use std::collections::HashMap;

use avocet_diag::ByteSpan;
use avocet_hir::{HirCallee, HirExpr, HirExprKind, Ty, ValueEqKind, ValueEqPlan};
use avocet_mir::MirFn;
use avocet_parser::{BinaryOp, ContractKind, UnaryOp};
use cranelift_codegen::ir::{
    AbiParam, InstBuilder, MemFlags, Type, Value,
    condcodes::{FloatCC, IntCC},
    types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{FuncId, Module};

use super::{
    ConstVal, LocalRtRefs, LocalStringSource, ProgramMeta, RtFuncs, StringSource, TrapTable,
    clif_val_ty, collect_old_exprs, emit_boxed_eq, emit_checked_integer_binop,
    emit_native_narrow_check, emit_scalar_aggregate_eq, load_layout_value, needs_structural_eq,
    parse_float_literal, parse_int_literal, target_type_name, zero_value,
};

struct ContractEmitter<'a, 'b> {
    builder: FunctionBuilder<'a>,
    meta: &'b ProgramMeta<'b>,
    rt: LocalRtRefs,
    list_eq: cranelift_codegen::ir::FuncRef,
    const_values: &'b HashMap<String, ConstVal>,
    traps: &'b mut TrapTable,
    strings: LocalStringSource<'b>,
    ptr_ty: Type,
    ret_clif_ty: Type,
    is_aot: bool,
    /// Parameter index (by `LocalId.0`) -> `(incoming value, is_mut, clif_ty)`.
    params: HashMap<usize, (Value, bool, Type)>,
    old_vars: Vec<Variable>,
    old_cursor: usize,
    result_val: Option<Value>,
}

impl<'a, 'b> ContractEmitter<'a, 'b> {
    fn trap_operand(&self, trap_id: u32) -> i64 {
        if self.is_aot {
            self.traps.aot_operand(trap_id)
        } else {
            i64::from(trap_id)
        }
    }

    fn emit_check_or_trap(&mut self, cond: Value, trap_id: u32) {
        let pass_bb = self.builder.create_block();
        let fail_bb = self.builder.create_block();
        self.builder.set_cold_block(fail_bb);
        self.builder.ins().brif(cond, pass_bb, &[], fail_bb, &[]);

        self.builder.switch_to_block(fail_bb);
        let operand = self.trap_operand(trap_id);
        let id_val = self.builder.ins().iconst(types::I64, operand);
        self.builder.ins().call(self.rt.trap, &[id_val]);
        let zero = zero_value(&mut self.builder, self.ret_clif_ty);
        self.builder.ins().return_(&[zero]);

        self.builder.switch_to_block(pass_bb);
    }

    fn emit_trap_unwind_check(&mut self) {
        let call = self.builder.ins().call(self.rt.has_trap, &[]);
        let trapped = self.builder.inst_results(call)[0];
        let abort_bb = self.builder.create_block();
        self.builder.set_cold_block(abort_bb);
        let cont_bb = self.builder.create_block();
        self.builder
            .ins()
            .brif(trapped, abort_bb, &[], cont_bb, &[]);

        self.builder.switch_to_block(abort_bb);
        let zero = zero_value(&mut self.builder, self.ret_clif_ty);
        self.builder.ins().return_(&[zero]);

        self.builder.switch_to_block(cont_bb);
    }

    fn load_param(&mut self, local_id: usize) -> Result<Value, String> {
        let &(val, is_mut, ct) = self
            .params
            .get(&local_id)
            .ok_or_else(|| format!("unknown parameter #{local_id} in contract"))?;
        if is_mut {
            Ok(self.builder.ins().load(ct, MemFlags::new(), val, 0))
        } else {
            Ok(val)
        }
    }

    fn eval_expr(&mut self, expr: &HirExpr) -> Result<Value, String> {
        match &expr.kind {
            HirExprKind::IntLit(raw) => {
                let n = parse_int_literal(raw)?;
                Ok(self.builder.ins().iconst(types::I64, n))
            }
            HirExprKind::FloatLit(raw) => {
                if expr.ty == Ty::F32 {
                    Ok(self
                        .builder
                        .ins()
                        .f32const(parse_float_literal::<f32>(raw)?))
                } else {
                    Ok(self
                        .builder
                        .ins()
                        .f64const(parse_float_literal::<f64>(raw)?))
                }
            }
            HirExprKind::BoolLit(b) => Ok(self.builder.ins().iconst(types::I64, i64::from(*b))),
            HirExprKind::StringLit(s) => {
                self.strings
                    .emit_static_string(&mut self.builder, self.ptr_ty, s)
            }
            HirExprKind::NoneLit => Ok(self.builder.ins().iconst(types::I64, 0)),
            HirExprKind::Local(id) => self.load_param(id.0),
            HirExprKind::ConstRef { name, .. } => {
                let val = self
                    .const_values
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("unresolved constant '{name}' in contract"))?;
                Ok(match val {
                    ConstVal::Int(n) => self.builder.ins().iconst(types::I64, n),
                    ConstVal::F32(f) => self.builder.ins().f32const(f),
                    ConstVal::F64(f) => self.builder.ins().f64const(f),
                    ConstVal::Str(s) => {
                        self.strings
                            .emit_static_string(&mut self.builder, self.ptr_ty, &s)?
                    }
                })
            }
            HirExprKind::ResultRef => self
                .result_val
                .ok_or_else(|| "'result' is only valid inside 'ensures' clauses".to_string()),
            HirExprKind::Field { base, field, .. } => {
                if field == "len" {
                    if matches!(base.ty, Ty::List(_)) {
                        let base_val = self.eval_expr(base)?;
                        return Ok(self.builder.ins().load(
                            types::I64,
                            MemFlags::new(),
                            base_val,
                            0,
                        ));
                    }
                    if base.ty == Ty::Str {
                        let base_val = self.eval_expr(base)?;
                        let c = self.builder.ins().call(self.rt.str_len, &[base_val]);
                        return Ok(self.builder.inst_results(c)[0]);
                    }
                }
                let base_val = self.eval_expr(base)?;
                let sname = target_type_name(&base.ty);
                let (fidx, fty) = self
                    .meta
                    .struct_field_index(&sname, field)
                    .ok_or_else(|| format!("unknown field '{sname}.{field}' in contract"))?;
                let offset = self
                    .meta
                    .record_slot(&base.ty, field)
                    .map_or((fidx * 8) as i32, |(offset, _)| offset as i32);
                Ok(load_layout_value(&mut self.builder, base_val, offset, fty))
            }
            HirExprKind::Old { .. } => {
                let var = self
                    .old_vars
                    .get(self.old_cursor)
                    .copied()
                    .ok_or_else(|| "missing pre-evaluated 'old(...)' snapshot".to_string())?;
                self.old_cursor += 1;
                Ok(self.builder.use_var(var))
            }
            HirExprKind::Unary { op, operand } => {
                let val = self.eval_expr(operand)?;
                match op {
                    UnaryOp::Neg => {
                        if operand.ty.is_float() {
                            Ok(self.builder.ins().fneg(val))
                        } else {
                            let id = self
                                .traps
                                .register_integer_overflow(expr.span, operand.ty.to_string());
                            let check = self.trap_operand(id);
                            let zero = self.builder.ins().iconst(types::I64, 0);
                            let result = emit_checked_integer_binop(
                                &mut self.builder,
                                self.rt.trap,
                                self.rt.riscv64,
                                self.ret_clif_ty,
                                BinaryOp::Sub,
                                zero,
                                val,
                                operand.ty == Ty::U64,
                                Some(check),
                                None,
                            );
                            if let Some((min, max)) = operand.ty.narrow_int_range() {
                                emit_native_narrow_check(
                                    &mut self.builder,
                                    self.rt.trap,
                                    self.ret_clif_ty,
                                    result,
                                    (check, min, max),
                                );
                            }
                            Ok(result)
                        }
                    }
                    UnaryOp::Not => {
                        let zero = self.builder.ins().iconst(types::I64, 0);
                        let cmp = self.builder.ins().icmp(IntCC::Equal, val, zero);
                        Ok(self.builder.ins().uextend(types::I64, cmp))
                    }
                    UnaryOp::BitNot => {
                        let result = self.builder.ins().bnot(val);
                        let width = match &operand.ty {
                            Ty::U8 => 8,
                            Ty::U16 => 16,
                            Ty::U32 => 32,
                            _ => return Ok(result),
                        };
                        Ok(self.builder.ins().band_imm(result, (1_i64 << width) - 1))
                    }
                    UnaryOp::Await => Err("'await' is not allowed inside contracts".to_string()),
                }
            }
            HirExprKind::Binary { op, left, right } => self.eval_binary(*op, left, right),
            HirExprKind::Call {
                callee: HirCallee::BuiltinCast(target_ty),
                args,
            } => {
                let arg = args
                    .first()
                    .ok_or_else(|| "cast in contract requires 1 argument".to_string())?;
                let val = self.eval_expr(arg)?;
                Ok(self.emit_numeric_cast(val, &arg.ty, target_ty, arg.span))
            }
            other => Err(format!(
                "unsupported expression in contract clause: {other:?}"
            )),
        }
    }

    fn emit_numeric_cast(&mut self, val: Value, from_ty: &Ty, to_ty: &Ty, span: ByteSpan) -> Value {
        let converted = match (from_ty.is_float(), to_ty) {
            (false, Ty::F64) => self.builder.ins().fcvt_from_sint(types::F64, val),
            (false, Ty::F32) => self.builder.ins().fcvt_from_sint(types::F32, val),
            (true, Ty::F64) if *from_ty == Ty::F32 => self.builder.ins().fpromote(types::F64, val),
            (true, Ty::F32) if *from_ty == Ty::F64 => self.builder.ins().fdemote(types::F32, val),
            (true, t) if t.is_int() => self.builder.ins().fcvt_to_sint_sat(types::I64, val),
            _ => val,
        };
        if let Some((min, max)) = to_ty.narrow_int_range() {
            let id = self
                .traps
                .register_integer_overflow(span, to_ty.to_string());
            let operand = self.trap_operand(id);
            emit_native_narrow_check(
                &mut self.builder,
                self.rt.trap,
                self.ret_clif_ty,
                converted,
                (operand, min, max),
            );
        }
        converted
    }

    fn eval_binary(
        &mut self,
        op: BinaryOp,
        left: &HirExpr,
        right: &HirExpr,
    ) -> Result<Value, String> {
        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            let lhs = self.eval_expr(left)?;
            let rhs_bb = self.builder.create_block();
            let merge_bb = self.builder.create_block();
            self.builder.append_block_param(merge_bb, types::I64);
            match op {
                BinaryOp::And => {
                    let zero = self.builder.ins().iconst(types::I64, 0);
                    self.builder.ins().brif(lhs, rhs_bb, &[], merge_bb, &[zero]);
                }
                BinaryOp::Or => {
                    let one = self.builder.ins().iconst(types::I64, 1);
                    self.builder.ins().brif(lhs, merge_bb, &[one], rhs_bb, &[]);
                }
                _ => unreachable!(),
            }
            self.builder.switch_to_block(rhs_bb);
            let rhs = self.eval_expr(right)?;
            let zero = self.builder.ins().iconst(types::I64, 0);
            let rhs_b = self.builder.ins().icmp(IntCC::NotEqual, rhs, zero);
            let rhs_i64 = self.builder.ins().uextend(types::I64, rhs_b);
            self.builder.ins().jump(merge_bb, &[rhs_i64]);
            self.builder.switch_to_block(merge_bb);
            return Ok(self.builder.block_params(merge_bb)[0]);
        }

        let lhs = self.eval_expr(left)?;
        let rhs = self.eval_expr(right)?;
        let left_ty = &left.ty;
        if *left_ty == Ty::Str {
            return match op {
                BinaryOp::Eq => {
                    let c = self.builder.ins().call(self.rt.str_eq, &[lhs, rhs]);
                    Ok(self.builder.inst_results(c)[0])
                }
                BinaryOp::Ne => {
                    let c = self.builder.ins().call(self.rt.str_eq, &[lhs, rhs]);
                    let eq = self.builder.inst_results(c)[0];
                    let ne = self.builder.ins().icmp_imm(IntCC::Equal, eq, 0);
                    Ok(self.builder.ins().uextend(types::I64, ne))
                }
                BinaryOp::Add => {
                    let c = self.builder.ins().call(self.rt.str_concat, &[lhs, rhs]);
                    Ok(self.builder.inst_results(c)[0])
                }
                _ => Err(format!("unsupported string binary op {op:?} in contract")),
            };
        }
        if matches!(op, BinaryOp::Eq | BinaryOp::Ne) && needs_structural_eq(left_ty) {
            let eq = emit_boxed_eq(
                &mut self.builder,
                self.rt.str_eq,
                self.list_eq,
                lhs,
                rhs,
                left_ty,
            );
            if op == BinaryOp::Eq {
                return Ok(eq);
            }
            let ne = self.builder.ins().icmp_imm(IntCC::Equal, eq, 0);
            return Ok(self.builder.ins().uextend(types::I64, ne));
        }
        if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
            && matches!(left_ty, Ty::Tuple(_) | Ty::Named { .. })
            && let Ok(plan) = ValueEqPlan::build(left_ty, self.meta.structs, self.meta.enums)
            && plan.validate_current_lowering().is_ok()
            && matches!(
                plan.node(plan.root).kind,
                ValueEqKind::RecordEq { .. } | ValueEqKind::TupleEq { .. }
            )
        {
            let eq = emit_scalar_aggregate_eq(
                &mut self.builder,
                self.rt.str_eq,
                lhs,
                rhs,
                &plan,
                plan.root,
                self.meta.structs,
            )?;
            if op == BinaryOp::Eq {
                return Ok(eq);
            }
            let ne = self.builder.ins().icmp_imm(IntCC::Equal, eq, 0);
            return Ok(self.builder.ins().uextend(types::I64, ne));
        }

        let val = if left_ty.is_float() {
            match op {
                BinaryOp::Add => self.builder.ins().fadd(lhs, rhs),
                BinaryOp::Sub => self.builder.ins().fsub(lhs, rhs),
                BinaryOp::Mul => self.builder.ins().fmul(lhs, rhs),
                BinaryOp::Div => self.builder.ins().fdiv(lhs, rhs),
                BinaryOp::Eq => {
                    let c = self.builder.ins().fcmp(FloatCC::Equal, lhs, rhs);
                    self.builder.ins().uextend(types::I64, c)
                }
                BinaryOp::Ne => {
                    let c = self.builder.ins().fcmp(FloatCC::NotEqual, lhs, rhs);
                    self.builder.ins().uextend(types::I64, c)
                }
                BinaryOp::Lt => {
                    let c = self.builder.ins().fcmp(FloatCC::LessThan, lhs, rhs);
                    self.builder.ins().uextend(types::I64, c)
                }
                BinaryOp::Le => {
                    let c = self.builder.ins().fcmp(FloatCC::LessThanOrEqual, lhs, rhs);
                    self.builder.ins().uextend(types::I64, c)
                }
                BinaryOp::Gt => {
                    let c = self.builder.ins().fcmp(FloatCC::GreaterThan, lhs, rhs);
                    self.builder.ins().uextend(types::I64, c)
                }
                BinaryOp::Ge => {
                    let c = self
                        .builder
                        .ins()
                        .fcmp(FloatCC::GreaterThanOrEqual, lhs, rhs);
                    self.builder.ins().uextend(types::I64, c)
                }
                _ => return Err(format!("unsupported float binary op {op:?} in contract")),
            }
        } else {
            match op {
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                    let id = self.traps.register_integer_overflow(
                        left.span.merge(right.span),
                        left_ty.to_string(),
                    );
                    let overflow = self.trap_operand(id);
                    let division = if matches!(op, BinaryOp::Div | BinaryOp::Mod) {
                        let id = self.traps.register_division_by_zero(right.span);
                        Some(self.trap_operand(id))
                    } else {
                        None
                    };
                    emit_checked_integer_binop(
                        &mut self.builder,
                        self.rt.trap,
                        self.rt.riscv64,
                        self.ret_clif_ty,
                        op,
                        lhs,
                        rhs,
                        *left_ty == Ty::U64,
                        Some(overflow),
                        division,
                    )
                }
                BinaryOp::Eq => {
                    let c = self.builder.ins().icmp(IntCC::Equal, lhs, rhs);
                    self.builder.ins().uextend(types::I64, c)
                }
                BinaryOp::Ne => {
                    let c = self.builder.ins().icmp(IntCC::NotEqual, lhs, rhs);
                    self.builder.ins().uextend(types::I64, c)
                }
                BinaryOp::Lt => {
                    let c = self.builder.ins().icmp(
                        if *left_ty == Ty::U64 {
                            super::unsigned_order(op)
                        } else {
                            IntCC::SignedLessThan
                        },
                        lhs,
                        rhs,
                    );
                    self.builder.ins().uextend(types::I64, c)
                }
                BinaryOp::Le => {
                    let c = self.builder.ins().icmp(
                        if *left_ty == Ty::U64 {
                            super::unsigned_order(op)
                        } else {
                            IntCC::SignedLessThanOrEqual
                        },
                        lhs,
                        rhs,
                    );
                    self.builder.ins().uextend(types::I64, c)
                }
                BinaryOp::Gt => {
                    let c = self.builder.ins().icmp(
                        if *left_ty == Ty::U64 {
                            super::unsigned_order(op)
                        } else {
                            IntCC::SignedGreaterThan
                        },
                        lhs,
                        rhs,
                    );
                    self.builder.ins().uextend(types::I64, c)
                }
                BinaryOp::Ge => {
                    let c = self.builder.ins().icmp(
                        if *left_ty == Ty::U64 {
                            super::unsigned_order(op)
                        } else {
                            IntCC::SignedGreaterThanOrEqual
                        },
                        lhs,
                        rhs,
                    );
                    self.builder.ins().uextend(types::I64, c)
                }
                _ => return Err(format!("unsupported integer binary op {op:?} in contract")),
            }
        };

        if matches!(
            op,
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div
        ) && let Some((min, max)) = left_ty.narrow_int_range()
        {
            let id = self
                .traps
                .register_integer_overflow(left.span.merge(right.span), left_ty.to_string());
            let operand = self.trap_operand(id);
            emit_native_narrow_check(
                &mut self.builder,
                self.rt.trap,
                self.ret_clif_ty,
                val,
                (operand, min, max),
            );
        }
        Ok(val)
    }
}

/// Compiles a thin native wrapper for `mir_fn` that checks `requires`, snapshots `old(...)`,
/// calls `body_id`, and checks `ensures`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_contract_wrapper<M: Module>(
    module: &mut M,
    ctx: &mut cranelift_codegen::Context,
    builder_ctx: &mut FunctionBuilderContext,
    func_id: FuncId,
    mir_fn: &MirFn,
    body_id: FuncId,
    meta: &ProgramMeta<'_>,
    rt_funcs: &RtFuncs,
    const_values: &HashMap<String, ConstVal>,
    traps: &mut TrapTable,
    string_src: StringSource<'_>,
    ptr_ty: Type,
) -> Result<(), String> {
    let ret_clif_ty = clif_val_ty(&mir_fn.sig.return_type);
    ctx.clear();
    ctx.func.signature = module.make_signature();
    for p in &mir_fn.sig.params {
        let param_ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
        ctx.func.signature.params.push(AbiParam::new(param_ty));
    }
    ctx.func.signature.returns.push(AbiParam::new(ret_clif_ty));

    let is_aot = matches!(string_src, StringSource::Aot(_));
    let rt = rt_funcs.import_into(module, &mut ctx.func);
    let list_eq = {
        let idx = avocet_rt::core_fn_index("avocet_list_eq")
            .ok_or("runtime symbol 'avocet_list_eq' is not in CORE_FNS")?;
        module.declare_func_in_func(rt_funcs.core[idx], &mut ctx.func)
    };
    let strings = string_src.bind_in_func(module, &mut ctx.func);
    let body_ref = module.declare_func_in_func(body_id, &mut ctx.func);

    {
        let mut builder = FunctionBuilder::new(&mut ctx.func, builder_ctx);
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        let entry_params: Vec<Value> = builder.block_params(entry).to_vec();

        let mut params = HashMap::new();
        for (idx, p) in mir_fn.sig.params.iter().enumerate() {
            params.insert(
                p.local_id.0,
                (entry_params[idx], p.is_mut, clif_val_ty(&p.ty)),
            );
        }

        let mut em = ContractEmitter {
            builder,
            meta,
            rt,
            list_eq,
            const_values,
            traps,
            strings,
            ptr_ty,
            ret_clif_ty,
            is_aot,
            params,
            old_vars: Vec::new(),
            old_cursor: 0,
            result_val: None,
        };

        let ctx_sym = mir_fn.sig.to_context_symbol();

        // 1. Check `requires` preconditions at entry.
        for clause in &mir_fn.contracts {
            if clause.kind != ContractKind::Requires {
                continue;
            }
            let trap_id = em.traps.register_precondition(
                mir_fn.sig.name.clone(),
                clause.raw_text.clone(),
                clause.span,
                ctx_sym.clone(),
            );
            let cond = em.eval_expr(&clause.condition)?;
            em.emit_check_or_trap(cond, trap_id);
        }

        // 2. Snapshot `old(...)` subexpressions in `ensures` clauses before calling body.
        let mut old_exprs: Vec<&HirExpr> = Vec::new();
        for clause in &mir_fn.contracts {
            if clause.kind == ContractKind::Ensures {
                collect_old_exprs(&clause.condition, &mut old_exprs);
            }
        }
        for (i, old_inner) in old_exprs.into_iter().enumerate() {
            let val = em.eval_expr(old_inner)?;
            let var = Variable::from_u32(i as u32);
            em.builder.declare_var(var, clif_val_ty(&old_inner.ty));
            em.builder.def_var(var, val);
            em.old_vars.push(var);
        }

        // 3. Call the compiled native body.
        let call = em.builder.ins().call(body_ref, &entry_params);
        let ret_val = em.builder.inst_results(call)[0];
        if !em.is_aot {
            em.emit_trap_unwind_check();
        }

        // 4. Verify `ensures` postconditions with `result` and `old(...)` snapshots.
        em.result_val = Some(ret_val);
        em.old_cursor = 0;
        for clause in &mir_fn.contracts {
            if clause.kind != ContractKind::Ensures {
                continue;
            }
            let trap_id = em.traps.register_postcondition(
                mir_fn.sig.name.clone(),
                clause.raw_text.clone(),
                clause.span,
                mir_fn.sig.span,
                ctx_sym.clone(),
            );
            let cond = em.eval_expr(&clause.condition)?;
            em.emit_check_or_trap(cond, trap_id);
        }

        em.builder.ins().return_(&[ret_val]);
        em.builder.seal_all_blocks();
        em.builder.finalize();
    }

    module.define_function(func_id, ctx).map_err(|e| {
        format!(
            "failed to compile contract wrapper for '{}': {e}",
            mir_fn.sig.name
        )
    })
}
