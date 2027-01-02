//! Executable host lowering for inline std.par kernels. The inspection and GPU dialect
//! pipelines still use ParKernelRegion, which does not model checked scalar control flow.

use crate::dialect::CmpIPred;
use crate::trap_site::set_trap_sites;
use avocet_hir::LocalId;
use avocet_mir::MirCfgArg;
use avocet_mir::par_kernel::{
    captured_locals, clamp_expr_bounds_proven_valid, float_kernel_without_traps, is_kernel_scalar,
    match_map_affine_expr, match_reduce_add_expr, match_scale_add_expr, match_zip_binop_expr,
};
use avocet_parser::{BinaryOp, UnaryOp};

use super::par_kernel::kernel_expr_kind;
use super::*;

type Value = (MlirValue, MlirType);
type Locals = HashMap<LocalId, Value>;

#[derive(Default)]
pub(super) struct NativePar {
    lambdas: HashSet<usize>,
    producers: HashMap<usize, Fusion>,
    fused_values: HashMap<usize, Value>,
    pub(super) allocas: Vec<MlirOp>,
}

enum Fusion {
    Dot(MirOperand),
    Pair {
        consumer: ByteSpan,
        init: Option<MirOperand>,
    },
}

#[derive(Clone, Copy)]
struct Kernel<'a> {
    params: &'a [HirLambdaParam],
    body: &'a MirExpr,
}

impl Kernel<'_> {
    fn result_ty(self, reducing: bool) -> MlirType {
        let elem = ty_to_mlir(&self.body.ty);
        if reducing {
            elem
        } else {
            MlirType::TensorDyn(Box::new(elem))
        }
    }
}

impl NativePar {
    pub(super) fn new(
        cfg: &MirCfgBody,
        lambdas: &HashMap<ByteSpan, (Vec<HirLambdaParam>, MirExpr)>,
    ) -> Self {
        let mut plan = Self::default();
        for block in &cfg.blocks {
            for inst in &block.insts {
                let (MirInst::Assign { rvalue, span, .. } | MirInst::Eval { rvalue, span }) = inst
                else {
                    continue;
                };
                if let MirRvalue::Call { callee, args } = rvalue
                    && matches!(
                        callee.as_str(),
                        "std.par.map" | "std.par.zip_map" | "std.par.reduce"
                    )
                    && lambdas.contains_key(span)
                    && let Some(MirOperand::Place(MirPlace::Temp(t))) =
                        args.last().map(|a| &a.operand)
                {
                    plan.lambdas.insert(t.0);
                }
            }
        }
        // A non-trapping pair with no intervening writes can run at the producer. This
        // keeps the original drop positions even for short-lived list temporaries.
        if !plan.lambdas.is_empty() {
            plan.find_fusions(cfg, lambdas);
        }
        plan
    }

    fn find_fusions(
        &mut self,
        cfg: &MirCfgBody,
        lambdas: &HashMap<ByteSpan, (Vec<HirLambdaParam>, MirExpr)>,
    ) {
        let mut candidates = Vec::new();
        for block in &cfg.blocks {
            let mut previous: Option<&MirInst> = None;
            for inst in &block.insts {
                if matches!(
                    inst,
                    MirInst::StorageLive { .. }
                        | MirInst::StorageDead { .. }
                        | MirInst::Drop { .. }
                        | MirInst::Assign {
                            rvalue: MirRvalue::Lambda { .. },
                            ..
                        }
                ) {
                    continue;
                }
                if let Some(MirInst::Assign {
                    place: MirPlace::Temp(product),
                    rvalue:
                        MirRvalue::Call {
                            callee: producer, ..
                        },
                    span: producer_span,
                }) = previous
                    && let MirInst::Assign {
                        place: result,
                        rvalue:
                            MirRvalue::Call {
                                callee: consumer,
                                args,
                            },
                        span: consumer_span,
                    } = inst
                    && matches!(producer.as_str(), "std.par.map" | "std.par.zip_map")
                    && args.first().is_some_and(|arg| {
                        arg.operand == MirOperand::Place(MirPlace::Temp(*product))
                    })
                    && let Some((params, body)) = lambdas.get(producer_span)
                    && let Some((next_params, next_body)) = lambdas.get(consumer_span)
                    && let Some(fusion) = plan_pair(
                        Kernel { params, body },
                        Kernel {
                            params: next_params,
                            body: next_body,
                        },
                        consumer,
                        *consumer_span,
                        args,
                    )
                {
                    candidates.push((product.0, place_root_slot(result), fusion));
                }
                previous = Some(inst);
            }
        }
        if candidates.is_empty() {
            return;
        }
        let mut uses: HashMap<usize, usize> = candidates.iter().map(|(id, ..)| (*id, 0)).collect();
        let mut count = |place: &MirPlace| {
            if let Some(SlotKey::Temp(id)) = place_root_slot(place)
                && let Some(uses) = uses.get_mut(&id)
            {
                *uses += 1;
            }
        };
        for inst in cfg.blocks.iter().flat_map(|block| &block.insts) {
            match inst {
                MirInst::Assign { place, .. }
                | MirInst::CompoundAssign { place, .. }
                | MirInst::Dup { place, .. }
                | MirInst::MakeUnique { place, .. }
                | MirInst::PromoteAtomic { place, .. }
                | MirInst::FfiPin { place, .. }
                | MirInst::FfiUnpin { place, .. } => count(place),
                MirInst::ListMove { src, dst, .. } => {
                    count(src);
                    count(dst);
                }
                MirInst::Drop { place, .. } if !matches!(place, MirPlace::Temp(_)) => count(place),
                _ => {}
            }
        }
        avocet_mir::for_each_operand_mut(&mut cfg.clone(), &mut |operand| {
            if let MirOperand::Place(place) = operand {
                count(place);
            }
        });
        let mut fused_results = HashSet::new();
        for (id, result, fusion) in candidates {
            // One definition and one use, plus MIR drops of the eliminated list.
            if uses[&id] == 2 && !fused_results.contains(&SlotKey::Temp(id)) {
                if let Some(result) = result {
                    fused_results.insert(result);
                }
                self.producers.insert(id, fusion);
            }
        }
    }

    pub(super) fn is_lambda(&self, place: &MirPlace) -> bool {
        matches!(place, MirPlace::Temp(t) if self.lambdas.contains(&t.0))
    }

    pub(super) fn omit_drop(&self, place: &MirPlace) -> bool {
        self.is_lambda(place)
            || matches!(place, MirPlace::Temp(t) if self.producers.contains_key(&t.0) || self.fused_values.contains_key(&t.0))
    }
}

fn plan_pair(
    first: Kernel<'_>,
    last: Kernel<'_>,
    callee: &str,
    consumer: ByteSpan,
    args: &[MirCfgArg],
) -> Option<Fusion> {
    let init = match (callee, args) {
        ("std.par.map", [_, _]) => None,
        ("std.par.reduce", [_, init, _])
            if matches!(
                init.operand,
                MirOperand::ConstFloat(_) | MirOperand::ConstFloat32(_)
            ) =>
        {
            Some(init.operand.clone())
        }
        _ => return None,
    };
    // Keep the same rounded multiply-and-sum kernel as the native Cranelift backend.
    if let [x, y] = first.params
        && let [acc, value] = last.params
        && let Some(init @ MirOperand::ConstFloat(_)) = init.as_ref()
        && [x, y, acc, value].into_iter().all(|p| p.ty == Ty::F64)
        && match_zip_binop_expr(first.body, x.local_id, y.local_id) == Some(2)
        && match_reduce_add_expr(last.body, acc.local_id, value.local_id)
    {
        return Some(Fusion::Dot(init.clone()));
    }
    // Both kernels execute in element order within the fused loop. Restrict this to
    // scalar floating-point expressions that cannot report an Avocet trap.
    (float_kernel_without_traps(first.body)
        && float_kernel_without_traps(last.body)
        && !uses_affine_zero_add(first)
        && (init.is_some() || !uses_affine_zero_add(last)))
    .then_some(Fusion::Pair { consumer, init })
}

// The existing affine SIMD ABI adds beta even for a multiply-only map. Preserve its
// rounding of negative zero by keeping that runtime call when it would be selected.
fn uses_affine_zero_add(kernel: Kernel<'_>) -> bool {
    matches!(kernel.params, [x] if x.ty == Ty::F64 && kernel.body.ty == Ty::F64
        && matches!(match_map_affine_expr(kernel.body, x.local_id),
            Some((Some(alpha), None)) if float_kernel_without_traps(alpha)))
}

impl FnLowerer<'_> {
    pub(super) fn lower_native_par_producer(
        &mut self,
        place: &MirPlace,
        rvalue: &MirRvalue,
        span: ByteSpan,
        ops: &mut Vec<MlirOp>,
    ) -> bool {
        let MirPlace::Temp(product) = place else {
            return false;
        };
        let Some(fusion) = self.native_par.producers.remove(&product.0) else {
            return false;
        };
        let MirRvalue::Call { args, .. } = rvalue else {
            unreachable!("a fused temporary has exactly one definition from map or zip_map");
        };
        let mut inputs: Vec<_> = args[..args.len() - 1]
            .iter()
            .map(|arg| self.lower_operand(&arg.operand, ops))
            .collect();
        let value = match fusion {
            Fusion::Dot(init) => {
                inputs.push(self.lower_operand(&init, ops));
                self.emit_par_runtime("avocet_par_dot_f64", inputs, MlirType::F64, ops)
            }
            Fusion::Pair { consumer, init } => {
                let (params, body) = self.par_lambdas[&span].clone();
                let (next_params, next_body) = self.par_lambdas[&consumer].clone();
                let init = init.as_ref().map(|init| self.lower_operand(init, ops));
                self.emit_par_loop(
                    Kernel {
                        params: &params,
                        body: &body,
                    },
                    &inputs,
                    init,
                    Some(Kernel {
                        params: &next_params,
                        body: &next_body,
                    }),
                    ops,
                )
                .expect("fusion only admits expressions supported by the scalar kernel lowerer")
            }
        };
        self.native_par.fused_values.insert(product.0, value);
        true
    }

    pub(super) fn lower_native_par(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        span: ByteSpan,
        ops: &mut Vec<MlirOp>,
    ) -> Value {
        if matches!(callee, "std.par.map" | "std.par.reduce")
            && let MirOperand::Place(MirPlace::Temp(product)) = &args[0].operand
            && let Some(value) = self.native_par.fused_values.get(&product.0)
        {
            return value.clone();
        }
        let (params, body) = self.par_lambdas[&span].clone();
        let input_count = if callee == "std.par.zip_map" { 2 } else { 1 };
        let reducing = callee == "std.par.reduce";
        let kernel = Kernel {
            params: &params,
            body: &body,
        };
        let result_ty = kernel.result_ty(reducing);
        let mut kernel_ops = Vec::new();
        let allocas = self.native_par.allocas.len();
        let result = self.try_native_par(
            &params,
            &body,
            args,
            input_count,
            reducing,
            &result_ty,
            &mut kernel_ops,
        );
        match result {
            Ok((value, ty)) => {
                ops.extend(kernel_ops);
                if reducing && body.ty.narrow_int_range().is_some() {
                    let word =
                        self.coerce_int(value, &ty, &MlirType::I64, int_signed(&body.ty), ops);
                    (word, MlirType::I64)
                } else {
                    (value, ty)
                }
            }
            Err(reason) => {
                self.native_par.allocas.truncate(allocas);
                let result = self.fresh_val();
                // The planner reports this operation as unsupported and rejects the function.
                ops.push(MlirOp::AvocetGeneric {
                    op_name: format!("{callee} kernel: {reason}"),
                    result: Some((result.clone(), result_ty.clone())),
                    operands: Vec::new(),
                    attrs: Vec::new(),
                });
                (result, result_ty)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn try_native_par(
        &mut self,
        params: &[HirLambdaParam],
        body: &MirExpr,
        args: &[MirCfgArg],
        input_count: usize,
        reducing: bool,
        result_ty: &MlirType,
        ops: &mut Vec<MlirOp>,
    ) -> Result<Value, &'static str> {
        if args.len() != input_count + usize::from(reducing) + 1
            || params.len() != input_count + usize::from(reducing)
            || !is_scalar(&body.ty)
            || params.iter().any(|param| !is_scalar(&param.ty))
        {
            return Err("expected an inline scalar kernel");
        }
        let inputs: Vec<_> = args[..input_count]
            .iter()
            .map(|arg| self.lower_operand(&arg.operand, ops))
            .collect();
        let init = reducing.then(|| self.lower_operand(&args[1].operand, ops));
        if let Some(value) = self.try_par_simd(params, body, &inputs, init.as_ref(), result_ty, ops)
        {
            return Ok(value);
        }
        self.emit_par_loop(Kernel { params, body }, &inputs, init, None, ops)
    }

    fn emit_par_loop(
        &mut self,
        kernel: Kernel<'_>,
        inputs: &[Value],
        init: Option<Value>,
        consumer: Option<Kernel<'_>>,
        ops: &mut Vec<MlirOp>,
    ) -> Result<Value, &'static str> {
        let reducing = init.is_some();
        let last = consumer.unwrap_or(kernel);
        let result_ty = last.result_ty(reducing);
        let zero = self.fresh_val();
        let one = self.fresh_val();
        let iv = self.fresh_val();
        let len = self.fresh_val();
        ops.push(MlirOp::ConstIndex {
            result: zero.clone(),
            value: 0,
        });
        ops.push(MlirOp::ConstIndex {
            result: one.clone(),
            value: 1,
        });
        // MIR has already enforced zip_map's equal-length precondition, or proved it.
        // Each indexed access below is inside 0..len, including the second zip input.
        ops.push(MlirOp::MemRefDim {
            result: len.clone(),
            memref: inputs[0].0.clone(),
            memref_ty: inputs[0].1.clone(),
            dim_idx: zero.clone(),
        });
        let mut locals = self.read_kernel_captures(kernel, ops);
        let mut iter_args = Vec::new();
        let mut results = Vec::new();
        let mut consumer_locals = consumer
            .map(|kernel| self.read_kernel_captures(kernel, ops))
            .unwrap_or_default();
        if let Some((value, ty)) = init {
            let initial = self.coerce_int(value, &ty, &result_ty, int_signed(&last.body.ty), ops);
            let acc = self.fresh_val();
            iter_args.push((acc.clone(), initial, result_ty.clone()));
            if consumer.is_some() {
                consumer_locals.insert(last.params[0].local_id, (acc, result_ty.clone()));
            } else {
                locals.insert(kernel.params[0].local_id, (acc, result_ty.clone()));
            }
            results.push((self.fresh_val(), result_ty.clone()));
        }
        let mut body_ops = Vec::new();
        let first_is_reduce = reducing && consumer.is_none();
        for ((list, list_ty), param) in inputs
            .iter()
            .zip(&kernel.params[usize::from(first_is_reduce)..])
        {
            let element = self.fresh_val();
            let elem_ty = ty_to_mlir(&param.ty);
            body_ops.push(MlirOp::MemRefLoad {
                result: element.clone(),
                memref: list.clone(),
                memref_ty: list_ty.clone(),
                elem_ty: elem_ty.clone(),
                indices: vec![iv.clone()],
            });
            locals.insert(param.local_id, (element, elem_ty));
        }
        let first = self.lower_native_kernel(kernel.body, &locals, &mut body_ops)?;
        let (value, value_ty) = if let Some(consumer) = consumer {
            consumer_locals.insert(consumer.params[usize::from(reducing)].local_id, first);
            self.lower_native_kernel(consumer.body, &consumer_locals, &mut body_ops)?
        } else {
            first
        };
        let elem_ty = ty_to_mlir(&last.body.ty);
        let value = self.coerce_int(
            value,
            &value_ty,
            &elem_ty,
            int_signed(&last.body.ty),
            &mut body_ops,
        );
        let mut yields = Vec::new();
        let output = if reducing {
            yields.push((value, elem_ty));
            results[0].clone()
        } else {
            let stride = self
                .value_layouts
                .memory_layout(&last.body.ty)
                .map_err(|_| "scalar list element layout")?
                .stride;
            let stride = self.par_integer(stride as i64, MlirType::I64, ops);
            let list = self.emit_par_runtime(
                "avocet_par_alloc_list_layout",
                vec![(len.clone(), MlirType::Index), stride],
                result_ty.clone(),
                ops,
            );
            body_ops.push(MlirOp::MemRefStore {
                value,
                memref: list.0.clone(),
                memref_ty: list.1.clone(),
                elem_ty,
                indices: vec![iv.clone()],
            });
            list
        };
        ops.push(MlirOp::ScfFor {
            results,
            iv,
            lower: zero,
            upper: len,
            step: one,
            iter_args,
            body_ops,
            yield_vals: yields,
        });
        Ok(output)
    }

    fn try_par_simd(
        &mut self,
        params: &[HirLambdaParam],
        body: &MirExpr,
        inputs: &[Value],
        init: Option<&Value>,
        result_ty: &MlirType,
        ops: &mut Vec<MlirOp>,
    ) -> Option<Value> {
        let mut operands = inputs.to_vec();
        let symbol = match (params, init, &body.ty) {
            ([acc, x], Some(init), Ty::F32 | Ty::F64)
                if x.ty == body.ty && match_reduce_add_expr(body, acc.local_id, x.local_id) =>
            {
                operands.push(init.clone());
                if body.ty == Ty::F32 {
                    "avocet_par_reduce_sum_f32"
                } else {
                    "avocet_par_reduce_sum_f64"
                }
            }
            ([x, y], None, Ty::F32 | Ty::F64) if x.ty == body.ty && y.ty == body.ty => {
                if let Some((alpha, swapped)) = match_scale_add_expr(body, x.local_id, y.local_id)
                    && float_kernel_without_traps(alpha)
                {
                    if swapped {
                        operands.swap(0, 1);
                    }
                    operands.push(self.lower_par_coefficient(alpha, ops)?);
                    if body.ty == Ty::F32 {
                        "avocet_par_scale_add_f32"
                    } else {
                        "avocet_par_scale_add_f64"
                    }
                } else if body.ty == Ty::F64 {
                    let op = match_zip_binop_expr(body, x.local_id, y.local_id)?;
                    operands.push(self.par_integer(op, MlirType::I64, ops));
                    "avocet_par_zip_binop_f64"
                } else {
                    return None;
                }
            }
            ([x], None, Ty::F64) if x.ty == Ty::F64 => {
                let (alpha, beta) = match_map_affine_expr(body, x.local_id)?;
                if !alpha
                    .into_iter()
                    .chain(beta)
                    .all(float_kernel_without_traps)
                {
                    return None;
                }
                for (expr, default) in [(alpha, "1.0"), (beta, "0.0")] {
                    operands.push(match expr {
                        Some(expr) => self.lower_par_coefficient(expr, ops)?,
                        None => self.lower_operand(&MirOperand::ConstFloat(default.into()), ops),
                    });
                }
                "avocet_par_map_affine_f64"
            }
            _ => return None,
        };
        let result = self.emit_par_runtime(symbol, operands, result_ty.clone(), ops);
        if init.is_none() {
            self.check_result_length(&result, &inputs[0], ops);
        }
        Some(result)
    }

    /// Checks `ensures result.len == items.len` of `map`, or the same of `zip_map`, for a list
    /// that the runtime made. A generated loop allocates its result with that length instead.
    fn check_result_length(&mut self, result: &Value, input: &Value, ops: &mut Vec<MlirOp>) {
        let zero = self.fresh_val();
        ops.push(MlirOp::ConstIndex {
            result: zero.clone(),
            value: 0,
        });
        let [found, expected] = [result, input].map(|(list, ty)| {
            let len = self.fresh_val();
            ops.push(MlirOp::MemRefDim {
                result: len.clone(),
                memref: list.clone(),
                memref_ty: ty.clone(),
                dim_idx: zero.clone(),
            });
            len
        });
        let equal = self.fresh_val();
        ops.push(MlirOp::CmpI {
            result: equal.clone(),
            pred: CmpIPred::Eq,
            lhs: found,
            rhs: expected,
            ty: MlirType::Index,
        });
        ops.push(MlirOp::AvocetAssert {
            cond: equal,
            contract_kind: "ensures".to_string(),
            expr_text: "result.len == items.len".to_string(),
            site: None,
        });
    }

    fn emit_par_runtime(
        &mut self,
        symbol: &str,
        operands: Vec<Value>,
        ty: MlirType,
        ops: &mut Vec<MlirOp>,
    ) -> Value {
        self.par_op(
            "avocet.par_runtime",
            operands,
            ty,
            vec![("symbol".into(), MlirAttr::Str(symbol.into()))],
            ops,
        )
    }

    fn read_kernel_captures(&mut self, kernel: Kernel<'_>, ops: &mut Vec<MlirOp>) -> Locals {
        captured_locals(kernel.params, kernel.body)
            .into_iter()
            .map(|id| (LocalId(id), self.read_slot_key(SlotKey::Local(id), ops)))
            .collect()
    }

    fn lower_par_coefficient(&mut self, body: &MirExpr, ops: &mut Vec<MlirOp>) -> Option<Value> {
        let locals = self.read_kernel_captures(Kernel { params: &[], body }, ops);
        self.lower_native_kernel(body, &locals, ops).ok()
    }

    fn lower_native_kernel(
        &mut self,
        expr: &MirExpr,
        locals: &Locals,
        ops: &mut Vec<MlirOp>,
    ) -> Result<Value, &'static str> {
        let first = ops.len();
        let value = self.lower_native_kernel_ops(expr, locals, ops)?;
        let source = self.source;
        set_trap_sites(&mut ops[first..], || {
            source.site(source.numeric_trap_span(expr))
        });
        Ok(value)
    }

    fn lower_native_kernel_ops(
        &mut self,
        expr: &MirExpr,
        locals: &Locals,
        ops: &mut Vec<MlirOp>,
    ) -> Result<Value, &'static str> {
        let target = ty_to_mlir(&expr.ty);
        Ok(match &expr.kind {
            MirExprKind::Local(id) => locals.get(id).cloned().ok_or("missing scalar binding")?,
            MirExprKind::IntLit(raw) => self.par_integer(literal_word(raw), target, ops),
            MirExprKind::FloatLit(raw) => {
                let operand = if expr.ty == Ty::F32 {
                    MirOperand::ConstFloat32(raw.clone())
                } else {
                    MirOperand::ConstFloat(raw.clone())
                };
                self.lower_operand(&operand, ops)
            }
            MirExprKind::BoolLit(value) => self.lower_operand(&MirOperand::ConstBool(*value), ops),
            MirExprKind::ConstRef { name, decl_span } => self.lower_operand(
                &MirOperand::ConstRef {
                    name: name.clone(),
                    decl_span: *decl_span,
                },
                ops,
            ),
            MirExprKind::Unary { op, operand } => {
                let value = self.lower_native_kernel(operand, locals, ops)?;
                match op {
                    UnaryOp::Neg if operand.ty.is_float() => {
                        self.par_op("avocet.float_neg", vec![value], target, Vec::new(), ops)
                    }
                    UnaryOp::Neg => {
                        let zero = self.par_integer(0, value.1.clone(), ops);
                        self.lower_kernel_binop(
                            BinaryOp::Sub,
                            zero,
                            value,
                            [&operand.ty; 2],
                            &expr.ty,
                            ops,
                        )
                    }
                    UnaryOp::Not => (self.not_i1(&value.0, ops), MlirType::I1),
                    UnaryOp::BitNot => {
                        let value = (
                            self.coerce_int(
                                value.0,
                                &value.1,
                                &target,
                                int_signed(&operand.ty),
                                ops,
                            ),
                            target.clone(),
                        );
                        let mask = self.par_integer(-1, target, ops);
                        self.lower_binop(
                            BinaryOp::BitXor,
                            value,
                            mask,
                            [int_signed(&operand.ty); 2],
                            ops,
                        )
                    }
                    UnaryOp::Await => return Err("await"),
                }
            }
            MirExprKind::Binary {
                op, left, right, ..
            } => {
                let lhs = self.lower_native_kernel(left, locals, ops)?;
                if matches!(op, BinaryOp::And | BinaryOp::Or) {
                    let mut rhs_ops = Vec::new();
                    let rhs = self.lower_native_kernel(right, locals, &mut rhs_ops)?;
                    let skipped = (Vec::new(), lhs.clone());
                    let evaluated = (rhs_ops, rhs);
                    let (yes, no) = if *op == BinaryOp::And {
                        (evaluated, skipped)
                    } else {
                        (skipped, evaluated)
                    };
                    self.emit_kernel_if(lhs.0, yes, no, &Ty::Bool, ops)
                } else {
                    let rhs = self.lower_native_kernel(right, locals, ops)?;
                    self.lower_kernel_binop(*op, lhs, rhs, [&left.ty, &right.ty], &expr.ty, ops)
                }
            }
            MirExprKind::Call {
                callee: MirCallee::BuiltinCast(ty),
                args,
            } if let [arg] = args.as_slice() => {
                let value = self.lower_native_kernel(&arg.expr, locals, ops)?;
                let from = &arg.expr.ty;
                let widened = if from.is_int() {
                    (
                        self.coerce_int(value.0, &value.1, &MlirType::I64, int_signed(from), ops),
                        MlirType::I64,
                    )
                } else {
                    value
                };
                self.lower_native_numeric_convert(widened, ty, *from == Ty::U64, ops)
            }
            MirExprKind::Call {
                callee: MirCallee::BuiltinFloatUnary(op, receiver),
                args,
            } if args.is_empty() => {
                let value = self.lower_native_kernel(receiver, locals, ops)?;
                self.par_op(
                    &format!("avocet.float_{}", op.name()),
                    vec![value],
                    target,
                    Vec::new(),
                    ops,
                )
            }
            MirExprKind::Call {
                callee: MirCallee::BuiltinFloatMinMax { receiver, is_max },
                args,
            } if args.len() == 1 => {
                let lhs = self.lower_native_kernel(receiver, locals, ops)?;
                let rhs = self.lower_native_kernel(&args[0].expr, locals, ops)?;
                self.par_op(
                    "avocet.float_minmax",
                    vec![lhs, rhs],
                    target,
                    vec![("is_max".into(), MlirAttr::Bool(*is_max))],
                    ops,
                )
            }
            MirExprKind::Call {
                callee:
                    MirCallee::Method {
                        receiver, method, ..
                    },
                args,
            } if method == "$numeric_clamp" && args.len() == 2 => {
                let value = self.lower_native_kernel(receiver, locals, ops)?;
                let lo = self.lower_native_kernel(&args[0].expr, locals, ops)?;
                let hi = self.lower_native_kernel(&args[1].expr, locals, ops)?;
                let (operands, clamp_ty) = if expr.ty.is_float() {
                    (vec![value, lo, hi], target.clone())
                } else {
                    let signed = int_signed(&expr.ty);
                    let value = (
                        self.coerce_int(value.0, &value.1, &MlirType::I64, signed, ops),
                        MlirType::I64,
                    );
                    let lo = (
                        self.coerce_int(lo.0, &lo.1, &MlirType::I64, signed, ops),
                        MlirType::I64,
                    );
                    let hi = (
                        self.coerce_int(hi.0, &hi.1, &MlirType::I64, signed, ops),
                        MlirType::I64,
                    );
                    (vec![value, lo, hi], MlirType::I64)
                };
                let clamped = self.par_op(
                    "avocet.checked_clamp",
                    operands,
                    clamp_ty.clone(),
                    vec![
                        ("value_type".into(), MlirAttr::Str(expr.ty.to_string())),
                        (
                            "bounds_proven_valid".into(),
                            MlirAttr::Bool(clamp_expr_bounds_proven_valid(
                                &expr.ty,
                                &args[0].expr,
                                &args[1].expr,
                            )),
                        ),
                    ],
                    ops,
                );
                if clamp_ty != target {
                    (self.coerce_type(clamped.0, &clamp_ty, &target, ops), target)
                } else {
                    clamped
                }
            }
            MirExprKind::If {
                condition,
                then_branch,
                else_branch: Some(other),
            } => {
                let (cond, _) = self.lower_native_kernel(condition, locals, ops)?;
                let mut yes_ops = Vec::new();
                let yes = self.lower_native_kernel_block(then_branch, locals, &mut yes_ops)?;
                let mut no_ops = Vec::new();
                let no = self.lower_native_kernel(other, locals, &mut no_ops)?;
                if expr.ty == Ty::Unit {
                    ops.push(MlirOp::ScfIf {
                        cond,
                        then_ops: yes_ops,
                        else_ops: no_ops,
                    });
                    self.par_integer(0, MlirType::I64, ops)
                } else {
                    self.emit_kernel_if(cond, (yes_ops, yes), (no_ops, no), &expr.ty, ops)
                }
            }
            MirExprKind::If {
                condition,
                then_branch,
                else_branch: None,
            } if expr.ty == Ty::Unit => {
                let (cond, _) = self.lower_native_kernel(condition, locals, ops)?;
                let mut yes_ops = Vec::new();
                self.lower_native_kernel_block(then_branch, locals, &mut yes_ops)?;
                ops.push(MlirOp::ScfIf {
                    cond,
                    then_ops: yes_ops,
                    else_ops: Vec::new(),
                });
                self.par_integer(0, MlirType::I64, ops)
            }
            MirExprKind::Block(block) => self.lower_native_kernel_block(block, locals, ops)?,
            _ => return Err(kernel_expr_kind(&expr.kind)),
        })
    }

    fn lower_native_kernel_block(
        &mut self,
        block: &MirBlock,
        locals: &Locals,
        ops: &mut Vec<MlirOp>,
    ) -> Result<Value, &'static str> {
        let mut locals = locals.clone();
        for stmt in &block.stmts {
            match stmt {
                MirStmt::Let {
                    local_id, value, ..
                } => {
                    let value = self.lower_native_kernel(value, &locals, ops)?;
                    locals.insert(*local_id, value);
                }
                MirStmt::Const(_) => {}
                MirStmt::Expr(expr) => {
                    self.lower_native_kernel(expr, &locals, ops)?;
                }
                _ => return Err("statement in a scalar kernel block"),
            }
        }
        match block.tail_expr.as_deref() {
            Some(tail) => self.lower_native_kernel(tail, &locals, ops),
            None if block.ty == Ty::Unit => Ok(self.par_integer(0, MlirType::I64, ops)),
            None => Err("kernel block without a value"),
        }
    }

    fn lower_kernel_binop(
        &mut self,
        op: BinaryOp,
        lhs: Value,
        rhs: Value,
        operands: [&Ty; 2],
        result: &Ty,
        ops: &mut Vec<MlirOp>,
    ) -> Value {
        if matches!(
            op,
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
        ) && result.narrow_int_range().is_some()
        {
            return self.lower_wasm_narrow_binop(op, lhs, rhs, result, ops);
        }
        if matches!(op, BinaryOp::Shl | BinaryOp::Shr) {
            let lhs = (
                self.coerce_int(lhs.0, &lhs.1, &MlirType::I64, int_signed(operands[0]), ops),
                MlirType::I64,
            );
            let rhs = (
                self.coerce_int(rhs.0, &rhs.1, &MlirType::I64, int_signed(operands[1]), ops),
                MlirType::I64,
            );
            let shifted = self.par_op(
                "avocet.checked_shift",
                vec![lhs, rhs],
                MlirType::I64,
                vec![
                    (
                        "operation".into(),
                        MlirAttr::Str(if op == BinaryOp::Shl { "shl" } else { "shr" }.into()),
                    ),
                    ("value_type".into(), MlirAttr::Str(operands[0].to_string())),
                    ("count_type".into(), MlirAttr::Str(operands[1].to_string())),
                    (
                        "width".into(),
                        MlirAttr::Int(i64::from(int_width(operands[0]))),
                    ),
                ],
                ops,
            );
            let out_ty = ty_to_mlir(result);
            if out_ty != MlirType::I64 {
                return (
                    self.coerce_type(shifted.0, &MlirType::I64, &out_ty, ops),
                    out_ty,
                );
            }
            return shifted;
        }
        let normalize =
            |this: &mut Self, (value, ty): Value, operand: &Ty, ops: &mut Vec<MlirOp>| {
                if operand.is_int() {
                    (
                        this.coerce_int(value, &ty, &MlirType::I64, int_signed(operand), ops),
                        MlirType::I64,
                    )
                } else {
                    (value, ty)
                }
            };
        let lhs = normalize(self, lhs, operands[0], ops);
        let rhs = normalize(self, rhs, operands[1], ops);
        self.lower_binop(op, lhs, rhs, operands.map(int_signed), ops)
    }

    fn emit_kernel_if(
        &mut self,
        cond: MlirValue,
        (mut yes, yes_value): (Vec<MlirOp>, Value),
        (mut no, no_value): (Vec<MlirOp>, Value),
        ty: &Ty,
        ops: &mut Vec<MlirOp>,
    ) -> Value {
        let elem_ty = ty_to_mlir(ty);
        let slot = self.fresh_val();
        let memref_ty = MlirType::MemRef0D(Box::new(elem_ty.clone()));
        self.native_par.allocas.push(MlirOp::MemRefAlloca {
            result: slot.clone(),
            elem_ty: elem_ty.clone(),
        });
        for (arm, (value, value_ty)) in [(&mut yes, yes_value), (&mut no, no_value)] {
            let value = self.coerce_int(value, &value_ty, &elem_ty, int_signed(ty), arm);
            arm.push(MlirOp::MemRefStore {
                value,
                memref: slot.clone(),
                memref_ty: memref_ty.clone(),
                elem_ty: elem_ty.clone(),
                indices: Vec::new(),
            });
        }
        ops.push(MlirOp::ScfIf {
            cond,
            then_ops: yes,
            else_ops: no,
        });
        let result = self.fresh_val();
        ops.push(MlirOp::MemRefLoad {
            result: result.clone(),
            memref: slot,
            memref_ty,
            elem_ty: elem_ty.clone(),
            indices: Vec::new(),
        });
        (result, elem_ty)
    }

    fn par_integer(&mut self, value: i64, ty: MlirType, ops: &mut Vec<MlirOp>) -> Value {
        let result = self.fresh_val();
        ops.push(MlirOp::ConstInt {
            result: result.clone(),
            value,
            ty: ty.clone(),
        });
        (result, ty)
    }

    fn par_op(
        &mut self,
        op_name: &str,
        operands: Vec<Value>,
        ty: MlirType,
        attrs: Vec<(String, MlirAttr)>,
        ops: &mut Vec<MlirOp>,
    ) -> Value {
        let result = self.fresh_val();
        ops.push(MlirOp::AvocetGeneric {
            op_name: op_name.into(),
            result: Some((result.clone(), ty.clone())),
            operands,
            attrs,
        });
        (result, ty)
    }
}

fn is_scalar(ty: &Ty) -> bool {
    is_kernel_scalar(ty)
}
