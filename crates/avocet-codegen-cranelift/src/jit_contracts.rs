//! Native Cranelift contract wrapper (`requires`, `old(...)`, `ensures`) around a compiled CFG
//! function body, independent of the legacy tree emitter.

use std::collections::HashMap;

use avocet_diag::ByteSpan;
use avocet_hir::{HirCallee, HirExpr, HirExprKind, Ty};
use avocet_mir::MirFn;
use avocet_parser::{BinaryOp, ContractKind, UnaryOp};
use cranelift_codegen::ir::{
    AbiParam, Block, FuncRef, InstBuilder, MemFlags, Type, Value,
    condcodes::{FloatCC, IntCC},
    types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Module};

use super::{
    ConstVal, LocalRtRefs, LocalStringSource, MapDescriptorCache, NativeTrapExit, ProgramMeta,
    RtFuncs, StringSource, TrapTable, clif_val_ty, emit_checked_integer_binop, emit_native_check,
    emit_native_narrow_check, load_layout_value, parse_float_literal, parse_int_literal,
    target_type_name, zero_value,
};

struct ContractEmitter<'a, 'b> {
    builder: FunctionBuilder<'a>,
    meta: &'b ProgramMeta<'b>,
    rt: LocalRtRefs,
    /// Generated equality functions the contract clauses call, by name.
    eq_fns: HashMap<String, cranelift_codegen::ir::FuncRef>,
    const_values: &'b HashMap<String, ConstVal>,
    traps: &'b mut TrapTable,
    strings: LocalStringSource<'b>,
    ptr_ty: Type,
    ret_clif_ty: Type,
    is_aot: bool,
    /// Parameter index (by `LocalId.0`) -> `(incoming value, is_mut, clif_ty)`.
    params: HashMap<usize, (Value, bool, Type)>,
    snapshots: HashMap<ByteSpan, Value>,
    releases: HashMap<Ty, FuncRef>,
    owned: Vec<(Value, FuncRef)>,
    result_val: Option<Value>,
    result_release: Option<FuncRef>,
    is_capturing: bool,
    cleanup_blocks: Vec<(Block, Vec<(Value, FuncRef)>)>,
}

impl<'a, 'b> ContractEmitter<'a, 'b> {
    fn trap_operand(&self, trap_id: u32) -> i64 {
        if self.is_aot {
            self.traps.aot_operand(trap_id)
        } else {
            i64::from(trap_id)
        }
    }

    fn trap_exit(&mut self) -> NativeTrapExit {
        if self.is_aot
            || self.owned.is_empty() && self.result_val.zip(self.result_release).is_none()
        {
            return NativeTrapExit::Return(self.ret_clif_ty);
        }
        let cleanup = self.builder.create_block();
        self.builder.set_cold_block(cleanup);
        let releases = self
            .owned
            .iter()
            .copied()
            .chain(self.result_val.zip(self.result_release));
        self.cleanup_blocks.push((cleanup, releases.collect()));
        NativeTrapExit::Cleanup(cleanup)
    }

    fn emit_abort(&mut self) {
        if let Some((value, release)) = self.result_val.zip(self.result_release) {
            self.builder.ins().call(release, &[value]);
        }
        for &(value, release) in self.owned.iter().rev() {
            self.builder.ins().call(release, &[value]);
        }
        let zero = zero_value(&mut self.builder, self.ret_clif_ty);
        self.builder.ins().return_(&[zero]);
    }

    fn release_since(&mut self, mark: usize) {
        for (value, release) in self.owned.drain(mark..).rev() {
            self.builder.ins().call(release, &[value]);
        }
    }

    fn emit_check_or_trap(&mut self, cond: Value, trap_id: u32) {
        let exit = self.trap_exit();
        let operand = self.trap_operand(trap_id);
        emit_native_check(&mut self.builder, self.rt.trap, exit, cond, operand);
    }

    fn abort_if(&mut self, abort: Value) {
        let abort_bb = self.builder.create_block();
        self.builder.set_cold_block(abort_bb);
        let cont_bb = self.builder.create_block();
        self.builder.ins().brif(abort, abort_bb, &[], cont_bb, &[]);

        self.builder.switch_to_block(abort_bb);
        self.emit_abort();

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
                    if matches!(base.ty, Ty::Map { .. }) {
                        let base_val = self.eval_expr(base)?;
                        let c = self.builder.ins().call(self.rt.map_len, &[base_val]);
                        return Ok(self.builder.inst_results(c)[0]);
                    }
                }
                let base_val = self.eval_expr(base)?;
                let sname = target_type_name(&base.ty);
                let (offset, fty) = self
                    .meta
                    .record_slot(&base.ty, field)
                    .ok_or_else(|| format!("unknown field '{sname}.{field}' in contract"))?;
                Ok(load_layout_value(
                    &mut self.builder,
                    base_val,
                    offset as i32,
                    &fty,
                ))
            }
            HirExprKind::Old { .. } if !self.is_capturing => self
                .snapshots
                .get(&expr.span)
                .copied()
                .ok_or_else(|| "missing pre-evaluated 'old(...)' snapshot".to_string()),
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
                            let exit = self.trap_exit();
                            let result = emit_checked_integer_binop(
                                &mut self.builder,
                                self.rt.trap,
                                self.rt.riscv64,
                                exit,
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
                                    exit,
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
        let overflow_trap = if to_ty.is_int() {
            let id = self
                .traps
                .register_integer_overflow(span, to_ty.to_string());
            Some(self.trap_operand(id))
        } else {
            None
        };
        let exit = self.trap_exit();
        super::emit_native_numeric_cast(
            &mut self.builder,
            self.rt.trap,
            exit,
            val,
            from_ty,
            to_ty,
            overflow_trap,
        )
    }

    fn eval_binary(
        &mut self,
        op: BinaryOp,
        left: &HirExpr,
        right: &HirExpr,
    ) -> Result<Value, String> {
        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            let mark = self.owned.len();
            let lhs = self.eval_expr(left)?;
            self.release_since(mark);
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
            self.release_since(mark);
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
                    let value = self.builder.inst_results(c)[0];
                    self.owned.push((value, self.rt.str_drop));
                    Ok(value)
                }
                _ => Err(format!("unsupported string binary op {op:?} in contract")),
            };
        }
        let compares_none =
            matches!(left.kind, HirExprKind::NoneLit) || matches!(right.kind, HirExprKind::NoneLit);
        if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
            && !compares_none
            && !avocet_hir::has_primitive_equality(left_ty)
        {
            // DESIGN-FE-003: the same generated equality function the body calls.
            let name = avocet_mir::value_eq_glue::eq_function_name(left_ty);
            let callee = *self.eq_fns.get(&name).ok_or_else(|| {
                format!("contract equality of '{left_ty}' has no generated equality function")
            })?;
            let call = self.builder.ins().call(callee, &[lhs, rhs]);
            let eq = self.builder.inst_results(call)[0];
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
                    let exit = self.trap_exit();
                    emit_checked_integer_binop(
                        &mut self.builder,
                        self.rt.trap,
                        self.rt.riscv64,
                        exit,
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
            let exit = self.trap_exit();
            emit_native_narrow_check(
                &mut self.builder,
                self.rt.trap,
                exit,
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
    map_descriptors: &mut MapDescriptorCache,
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
    let mut old_exprs = Vec::new();
    let ensures = mir_fn
        .contracts
        .iter()
        .filter(|c| c.kind == ContractKind::Ensures);
    for clause in ensures.clone() {
        avocet_mir::visit_old_snapshots(&clause.condition, &mut |expr| old_exprs.push(expr));
    }
    let result_ty = ensures.clone().next().map(|_| &mir_fn.sig.return_type);
    let mut releases = HashMap::new();
    for ty in old_exprs.iter().map(|expr| &expr.ty).chain(result_ty) {
        if avocet_mir::needs_rc(ty) && !releases.contains_key(ty) {
            let id = map_descriptors.get_or_define_release(module, rt_funcs, meta, ty, ptr_ty)?;
            releases.insert(ty.clone(), module.declare_func_in_func(id, &mut ctx.func));
        }
    }
    let result_release = releases.get(&mir_fn.sig.return_type).copied();
    let async_checks = mir_fn.sig.is_async.then(|| {
        [
            "avocet_task_current_cancelled",
            "avocet_task_last_run_completed",
        ]
        .map(|symbol| {
            let index = avocet_rt::core_fn_index(symbol).expect("task runtime symbol");
            module.declare_func_in_func(rt_funcs.core[index], &mut ctx.func)
        })
    });
    let mut eq_fns = HashMap::new();
    for clause in &mir_fn.contracts {
        let mut names = Vec::new();
        avocet_mir::value_eq_glue::visit_contract_equalities(&clause.condition, &mut |ty, _| {
            names.push(avocet_mir::value_eq_glue::eq_function_name(ty));
        });
        for name in names {
            if let Some(&(id, _)) = meta.cfg_callees.get(&name) {
                let callee = module.declare_func_in_func(id, &mut ctx.func);
                eq_fns.entry(name).or_insert(callee);
            }
        }
    }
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
            eq_fns,
            const_values,
            traps,
            strings,
            ptr_ty,
            ret_clif_ty,
            is_aot,
            params,
            snapshots: HashMap::new(),
            releases,
            owned: Vec::new(),
            result_val: None,
            result_release,
            is_capturing: false,
            cleanup_blocks: Vec::new(),
        };

        let ctx_sym = mir_fn.sig.to_context_symbol();
        if let Some([cancelled, _]) = async_checks {
            let call = em.builder.ins().call(cancelled, &[]);
            em.abort_if(em.builder.inst_results(call)[0]);
        }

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
            em.release_since(0);
            em.emit_check_or_trap(cond, trap_id);
        }

        // 2. Snapshot `old(...)` subexpressions in `ensures` clauses before calling body.
        em.is_capturing = true;
        for expr in old_exprs {
            let HirExprKind::Old { inner, .. } = &expr.kind else {
                unreachable!()
            };
            let mark = em.owned.len();
            let value = em.eval_expr(inner)?;
            let release = em.releases.get(&expr.ty).copied();
            if release.is_some() {
                em.builder.ins().call(em.rt.dup, &[value]);
            }
            em.release_since(mark);
            if let Some(release) = release {
                em.owned.push((value, release));
            }
            em.snapshots.insert(expr.span, value);
        }
        em.is_capturing = false;

        // 3. Call the compiled native body.
        let call = em.builder.ins().call(body_ref, &entry_params);
        let ret_val = em.builder.inst_results(call)[0];
        if !em.is_aot {
            let call = em.builder.ins().call(em.rt.has_trap, &[]);
            em.abort_if(em.builder.inst_results(call)[0]);
        }
        if let Some([_, completed]) = async_checks {
            let call = em.builder.ins().call(completed, &[]);
            let completed = em.builder.inst_results(call)[0];
            let cancelled = em.builder.ins().icmp_imm(IntCC::Equal, completed, 0);
            em.abort_if(cancelled);
        }

        // 4. Verify `ensures` postconditions with `result` and `old(...)` snapshots.
        em.result_val = Some(ret_val);
        let mark = em.owned.len();
        for clause in ensures {
            let trap_id = em.traps.register_postcondition(
                mir_fn.sig.name.clone(),
                clause.raw_text.clone(),
                clause.span,
                mir_fn.sig.span,
                ctx_sym.clone(),
            );
            let cond = em.eval_expr(&clause.condition)?;
            em.release_since(mark);
            em.emit_check_or_trap(cond, trap_id);
        }

        em.release_since(0);
        em.builder.ins().return_(&[ret_val]);
        for (block, releases) in em.cleanup_blocks {
            em.builder.switch_to_block(block);
            for (value, release) in releases.into_iter().rev() {
                em.builder.ins().call(release, &[value]);
            }
            let zero = zero_value(&mut em.builder, ret_clif_ty);
            em.builder.ins().return_(&[zero]);
        }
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
