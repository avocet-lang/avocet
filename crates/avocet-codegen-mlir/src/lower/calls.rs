//! Call rvalue dispatch and lowering for MIR → `avocet` MLIR lowering.

use avocet_diag::ByteSpan;
use avocet_hir::Ty;
use avocet_mir::{MirCfgArg, MirOperand, clamp_bounds_are_proven_valid};
use avocet_parser::BinaryOp;

use super::descriptors::fn_value_words;
use super::layout::{int_signed, layout_attrs};
use super::{FnLowerer, ty_to_mlir};
use crate::dialect::{MlirAttr, MlirOp, MlirType, MlirValue};

impl FnLowerer<'_> {
    pub(super) fn lower_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        expected_ty: Option<&MlirType>,
        expected_avo_ty: Option<&Ty>,
        span: ByteSpan,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        if let Some(value) = self.try_lower_map_for_call(callee, args, ops) {
            return value;
        }

        if self.native_release
            && matches!(callee, "std.par.map" | "std.par.zip_map" | "std.par.reduce")
            && self.par_lambdas.contains_key(&span)
        {
            return self.lower_native_par(callee, args, span, ops);
        }
        // A component has no tasks, so the check after `await` never cancels.
        if self.wasm && callee == "task.is_cancelled" && args.is_empty() {
            return self.lower_operand(&MirOperand::ConstBool(false), ops);
        }
        if let Some(value) = self.try_lower_numeric_clamp_call(callee, args, expected_ty, ops) {
            return value;
        }
        if let Some(value) = self.try_lower_native_slice_call(callee, args, ops) {
            return value;
        }
        if let Some(value) = self.try_lower_map_call(callee, args, expected_ty, ops) {
            return value;
        }
        if let Some(value) = self.try_lower_closure_call(callee, args, expected_ty, ops) {
            return value;
        }
        if let Some(value) = self.try_lower_niche_some_call(callee, args, expected_avo_ty, ops) {
            return value;
        }
        // C calls and the callback built-ins (Week 95).
        if self.native_release
            && let Some(value) = self.lower_native_ffi_call(callee, args, expected_ty, ops)
        {
            return value;
        }
        // Python FFI dynamic bridge (`use py`, `py.*`, `py.Object`, `PyError`).
        if self.native_release
            && let Some(value) = self.lower_native_py_call(callee, args, expected_avo_ty, ops)
        {
            return value;
        }
        if let Some(value) = self.try_lower_native_enum_call(callee, args, expected_avo_ty, ops) {
            return value;
        }
        if let Some(value) = self.try_lower_list_mutation_call(callee, args, expected_ty, ops) {
            return value;
        }
        if let Some(value) = self.try_lower_len_or_str_call(callee, args, ops) {
            return value;
        }
        // Remaining native synchronous built-in methods, `std.time`, `std.json`, and
        // `CORE_FNS` system module calls (0.1.7-w8, LLVM-1 Stage 1).
        if self.native_release
            && !self.fn_ret_tys.contains_key(callee)
            && let Some(lowered) =
                self.lower_native_sync_call(callee, args, expected_ty, expected_avo_ty, ops)
        {
            return lowered;
        }
        if let Some(value) =
            self.try_lower_native_pool_call(callee, args, expected_ty, expected_avo_ty, ops)
        {
            return value;
        }
        if let Some(value) = self.try_lower_wasm_system_method_call(callee, args, expected_ty, ops)
        {
            return value;
        }
        if let Some(value) = self.try_lower_wasm_collection_call(callee, args, expected_ty, ops) {
            return value;
        }
        // Resolve the method target; the steps below compare the resolved name.
        let method_target = self.resolve_method_target(callee, args);
        let callee = method_target.as_deref().unwrap_or(callee);
        let lowered_args = self.lower_call_args(callee, args, ops);

        // Dedicated `avocet` dialect calls (RFC-0003 §2 & §5.2):
        if callee == "std.par.map" || callee == "std.par.zip_map" {
            return self.lower_inspect_par_map(callee, lowered_args, expected_ty, span, ops);
        }
        if callee == "std.par.reduce" {
            return self.lower_inspect_par_reduce(callee, lowered_args, expected_ty, span, ops);
        }
        if callee == "task.scope" {
            return self.lower_task_scope(lowered_args, expected_ty, ops);
        }
        if callee == ".spawn" || callee.ends_with(".spawn") {
            return self.lower_task_spawn(lowered_args, ops);
        }
        // Known user function in this module -> standard `func.call @callee(...)`
        if let Some(known_ret) = self.fn_ret_tys.get(callee) {
            return self.lower_func_call(callee, known_ret.as_ref(), lowered_args, ops);
        }
        self.lower_builtin_call(
            callee,
            args,
            lowered_args,
            expected_ty,
            expected_avo_ty,
            ops,
        )
    }

    /// Dispatch step 16 (first part): WASM number formatting, and `str`, `Duration`, and
    /// `Instant` system methods.
    ///
    /// Returns `Some(value)` if handled, or `None` if this branch did not handle the call.
    /// `None` does not guarantee that `ops` or `next_ssa` are unchanged; callers must not
    /// roll them back.
    fn try_lower_wasm_system_method_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        expected_ty: Option<&MlirType>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        if self.wasm
            && let Some((receiver, method, method_args)) =
                Self::wasm_method(&self.wasm_named_receivers, callee, args)
            && let Some(ty) = self.place_avo_ty(&receiver)
        {
            // `u64.to_str()` is `__fmt` with an empty spec; other specs are not lowered yet.
            let format = match (&ty, method, method_args) {
                (Ty::F32 | Ty::F64, "__to_fixed", [_]) => Some("avocet.float_to_fixed"),
                (Ty::U64, "__fmt", [spec]) if matches!(&spec.operand, MirOperand::ConstStr(spec) if spec.is_empty()) => {
                    Some("avocet.u64_to_str")
                }
                _ => None,
            };
            if let Some(op_name) = format {
                let mut operands = vec![self.lower_place_read(&receiver, ops)];
                if op_name == "avocet.float_to_fixed" {
                    operands.push(self.lower_operand(&method_args[0].operand, ops));
                }
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: op_name.into(),
                    result: Some((res.clone(), MlirType::AvocetStr)),
                    operands,
                    attrs: vec![],
                });
                return Some((res, MlirType::AvocetStr));
            }
            let system = match (&ty, method) {
                (Ty::Str, "starts_with" | "contains") => Some(format!("std.core.string.{method}")),
                (Ty::Named { name, .. }, _)
                    if name == "std.time.Duration" || name == "std.time.Instant" =>
                {
                    Some(format!("{name}.{method}"))
                }
                _ => None,
            };
            if let Some(system) = system {
                let mut operands = vec![self.lower_place_read(&receiver, ops)];
                operands.extend(
                    method_args
                        .iter()
                        .map(|arg| self.lower_operand(&arg.operand, ops)),
                );
                // The checked `i64` division, as in the native backends.
                if system == "std.time.Duration.div"
                    && let [value, divisor] = operands.as_slice()
                {
                    return Some(self.lower_binop(
                        BinaryOp::Div,
                        value.clone(),
                        divisor.clone(),
                        [Some(true), Some(true)],
                        ops,
                    ));
                }
                let res = self.fresh_val();
                let ty = expected_ty.cloned().unwrap_or(MlirType::I64);
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.call_builtin".into(),
                    result: Some((res.clone(), ty.clone())),
                    operands,
                    attrs: vec![("callee".into(), MlirAttr::Str(system))],
                });
                return Some((res, ty));
            }
        }
        None
    }

    /// Dispatch step 4: `$numeric_clamp:<type>`.
    ///
    /// Returns `Some(value)` if handled, or `None` if this branch did not handle the call.
    /// `None` does not guarantee that `ops` or `next_ssa` are unchanged; callers must not
    /// roll them back.
    fn try_lower_numeric_clamp_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        expected_ty: Option<&MlirType>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        if (self.native_release || self.wasm)
            && let Some(type_name) = callee.strip_prefix("$numeric_clamp:")
            && let Some(ty) = Ty::from_primitive_name(type_name)
            && let [x, lo, hi] = args
        {
            let mut operands = vec![
                self.lower_operand(&x.operand, ops),
                self.lower_operand(&lo.operand, ops),
                self.lower_operand(&hi.operand, ops),
            ];
            let result_ty = expected_ty.cloned().unwrap_or_else(|| ty_to_mlir(&ty));
            // WASM compares integers as 64-bit words widened with their signedness.
            let mut clamp_ty = result_ty.clone();
            if self.wasm && matches!(result_ty, MlirType::I8 | MlirType::I16 | MlirType::I32) {
                for (value, value_ty) in &mut operands {
                    *value = self.coerce_int(
                        value.clone(),
                        value_ty,
                        &MlirType::I64,
                        int_signed(&ty),
                        ops,
                    );
                    *value_ty = MlirType::I64;
                }
                clamp_ty = MlirType::I64;
            }
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.checked_clamp".into(),
                result: Some((res.clone(), clamp_ty.clone())),
                operands,
                attrs: vec![
                    ("value_type".into(), MlirAttr::Str(ty.to_string())),
                    (
                        "bounds_proven_valid".into(),
                        MlirAttr::Bool(clamp_bounds_are_proven_valid(
                            &ty,
                            &lo.operand,
                            &hi.operand,
                        )),
                    ),
                ],
            });
            if clamp_ty != result_ty {
                let narrow = self.coerce_type(res, &clamp_ty, &result_ty, ops);
                return Some((narrow, result_ty));
            }
            return Some((res, result_ty));
        }
        None
    }

    /// Dispatch step 7: `value.__closure$<target>` and `value.__invoke`.
    ///
    /// Returns `Some(value)` if handled, or `None` if this branch did not handle the call.
    /// `None` does not guarantee that `ops` or `next_ssa` are unchanged; callers must not
    /// roll them back.
    fn try_lower_closure_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        expected_ty: Option<&MlirType>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        // Build a closure whose entry adapts the target to its indirect call ABI.
        if (self.native_release || self.wasm)
            && let Some(target) = callee.strip_prefix("value.__closure$")
            && let Some((captures, env)) = self.closure_env_attrs(args)
        {
            let mut operands = Vec::with_capacity(args.len());
            for (arg, ty) in args.iter().zip(&captures) {
                let value = self.lower_operand(&arg.operand, ops);
                if avocet_mir::needs_rc(ty) {
                    ops.push(MlirOp::AvocetDup {
                        value: value.0.clone(),
                        ty: value.1.clone(),
                        avocet_ty: ty.to_string(),
                    });
                }
                operands.push(value);
            }
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.closure_new".into(),
                result: Some((res.clone(), MlirType::AvocetObj)),
                operands,
                attrs: [
                    vec![("target".into(), MlirAttr::Str(target.to_string()))],
                    env,
                ]
                .concat(),
            });
            return Some((res, MlirType::AvocetObj));
        }
        if (self.native_release || self.wasm)
            && callee == "value.__invoke"
            && let Some(MirOperand::Place(closure)) = args.first().map(|a| &a.operand)
            && let Some(Ty::Fn { params, ret }) = self.place_avo_ty(closure)
            && fn_value_words(&params, &ret)
            && params.len() + 1 == args.len()
        {
            let mut operands = vec![self.lower_place_read(closure, ops)];
            for (arg, ty) in args[1..].iter().zip(&params) {
                if arg.pass_by_mut {
                    operands.push(self.lower_wasm_mut_arg(arg, ops));
                    continue;
                }
                let value = self.lower_operand(&arg.operand, ops);
                let expected = ty_to_mlir(ty);
                let value = self.coerce_type(value.0, &value.1, &expected, ops);
                operands.push((value, expected));
            }
            let exts = params
                .iter()
                .map(|ty| {
                    if matches!(ty, Ty::I8 | Ty::I16 | Ty::I32) {
                        "s".to_string()
                    } else {
                        "z".to_string()
                    }
                })
                .collect();
            let res_ty = expected_ty.cloned().unwrap_or_else(|| ty_to_mlir(&ret));
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.invoke".into(),
                result: Some((res.clone(), res_ty.clone())),
                operands,
                attrs: vec![("exts".into(), MlirAttr::StrArray(exts))],
            });
            return Some((res, res_ty));
        }
        None
    }

    /// Dispatch step 8: native `Some` of a zero-niche optional.
    ///
    /// Returns `Some(value)` if handled, or `None` if this branch did not handle the call.
    /// `None` does not guarantee that `ops` or `next_ssa` are unchanged; callers must not
    /// roll them back.
    fn try_lower_niche_some_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        // `Some(x)` of a zero-niche optional (`Id<T>?`, `ffi.Ptr<T>?`) is `x` itself, as
        // in Cranelift (Week 97).
        if self.native_release
            && callee == "Some"
            && let [arg] = args
            && matches!(expected_avo_ty, Some(Ty::Optional(inner))
                if matches!(inner.named_type_name(), Some(avocet_ffi::FFI_PTR | "std.arena.Id")))
        {
            return Some(self.lower_operand(&arg.operand, ops));
        }
        None
    }

    /// Dispatch step 11: native enum tuple variant constructors.
    ///
    /// Returns `Some(value)` if handled, or `None` if this branch did not handle the call.
    /// `None` does not guarantee that `ops` or `next_ssa` are unchanged; callers must not
    /// roll them back.
    fn try_lower_native_enum_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        // A tuple variant constructor allocates the enum box Cranelift's native path
        // allocates: the tag, then one word per payload; it dups heap payloads (Week 94).
        if self.native_release
            && let Some((tag, payload_tys)) =
                self.native_enum_variant(callee, args.len(), expected_avo_ty)
        {
            let mut operands = Vec::with_capacity(args.len());
            for (arg, ty) in args.iter().zip(payload_tys.iter()) {
                let (value, value_ty) = self.lower_operand(&arg.operand, ops);
                let value = self.coerce_none(&ty_to_mlir(ty), value, value_ty, ops);
                if avocet_mir::needs_rc(ty) {
                    ops.push(MlirOp::AvocetDup {
                        value: value.0.clone(),
                        ty: value.1.clone(),
                        avocet_ty: ty.to_string(),
                    });
                }
                operands.push(value);
            }
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.enum_new".into(),
                result: Some((res.clone(), MlirType::AvocetObj)),
                operands,
                attrs: self.enum_box_attrs(callee, tag, &payload_tys),
            });
            return Some((res, MlirType::AvocetObj));
        }
        None
    }

    /// Dispatch step 17: the function a `.method` call names. `None` keeps the callee as is.
    fn resolve_method_target(&self, callee: &str, args: &[MirCfgArg]) -> Option<String> {
        // This module's implementation for another module's type (`lib.Item::label`).
        if let Some((ty, method)) = callee.split_once("::") {
            let own = format!("{ty}.{method}");
            return self.fn_ret_tys.contains_key(&own).then_some(own);
        }
        callee.strip_prefix('.').and_then(|name| {
            let MirOperand::Place(receiver) = &args.first()?.operand else {
                return None;
            };
            let ty = self.place_avo_ty(receiver)?;
            // Monomorphized method bodies include the concrete receiver type;
            // linked bodies use the receiver's spelling in the entry module.
            if matches!(&ty, Ty::Named { name, args } if !args.is_empty() || name.contains('<')) {
                let linked = format!("{ty}.{name}");
                if self.fn_ret_tys.contains_key(&linked) {
                    return Some(linked);
                }
                if self.fn_ret_tys.contains_key(name) {
                    return Some(name.to_string());
                }
            }
            Some(format!("{}.{name}", ty.named_type_name()?))
        })
    }

    /// Dispatch step 17: lowers the arguments of a call to the resolved `callee`.
    fn lower_call_args(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        ops: &mut Vec<MlirOp>,
    ) -> Vec<(MlirValue, MlirType)> {
        let local_call = self.fn_ret_tys.contains_key(callee);
        args.iter()
            .enumerate()
            .map(|(i, a)| {
                let by_slot = self.wasm
                    || self.native_release
                        && matches!(a.operand, MirOperand::Place(_))
                        && !self.direct_lists.contains(&(callee.to_string(), i));
                if by_slot && local_call && a.pass_by_mut {
                    self.lower_wasm_mut_arg(a, ops)
                } else {
                    self.lower_operand(&a.operand, ops)
                }
            })
            .collect()
    }

    /// Dispatch step 18: `std.par.map` and `std.par.zip_map` with an inspection kernel.
    fn lower_inspect_par_map(
        &mut self,
        callee: &str,
        lowered_args: Vec<(MlirValue, MlirType)>,
        expected_ty: Option<&MlirType>,
        span: ByteSpan,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let res_ty = expected_ty
            .cloned()
            .unwrap_or_else(|| MlirType::TensorDyn(Box::new(MlirType::F32)));
        let kernel_body = self
            .par_lambdas
            .get(&span)
            .cloned()
            .map(|(lparams, lbody)| self.lower_par_kernel_lambda(&lparams, &lbody, span, ops));
        let res = self.fresh_val();
        ops.push(MlirOp::AvocetParMap {
            result: res.clone(),
            inputs: lowered_args,
            result_ty: res_ty.clone(),
            kernel_desc: callee.to_string(),
            kernel_body,
        });
        (res, res_ty)
    }

    /// Dispatch step 18: `std.par.reduce` with an inspection kernel.
    fn lower_inspect_par_reduce(
        &mut self,
        callee: &str,
        lowered_args: Vec<(MlirValue, MlirType)>,
        expected_ty: Option<&MlirType>,
        span: ByteSpan,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let res_ty = expected_ty.cloned().unwrap_or(MlirType::F32);
        let input = lowered_args.first().cloned().unwrap_or_else(|| {
            let z = self.emit_default_value(&MlirType::AvocetList, ops);
            (z, MlirType::AvocetList)
        });
        let init = lowered_args.get(1).cloned().unwrap_or_else(|| {
            let z = self.emit_default_value(&res_ty, ops);
            (z, res_ty.clone())
        });
        let kernel_body = self
            .par_lambdas
            .get(&span)
            .cloned()
            .map(|(lparams, lbody)| self.lower_par_kernel_lambda(&lparams, &lbody, span, ops));
        let res = self.fresh_val();
        ops.push(MlirOp::AvocetParReduce {
            result: res.clone(),
            input,
            init,
            result_ty: res_ty.clone(),
            op_desc: callee.to_string(),
            kernel_body,
        });
        (res, res_ty)
    }

    /// Dispatch step 18: `task.scope`.
    fn lower_task_scope(
        &mut self,
        lowered_args: Vec<(MlirValue, MlirType)>,
        expected_ty: Option<&MlirType>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let res_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetObj);
        let res = self.fresh_val();
        ops.push(MlirOp::AvocetTaskScope {
            result: Some((res.clone(), res_ty.clone())),
            args: lowered_args,
        });
        (res, res_ty)
    }

    /// Dispatch step 18: `.spawn`.
    fn lower_task_spawn(
        &mut self,
        lowered_args: Vec<(MlirValue, MlirType)>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let res = self.fresh_val();
        ops.push(MlirOp::AvocetTaskSpawn {
            result: res.clone(),
            args: lowered_args,
        });
        (res, MlirType::AvocetTaskHandle)
    }

    /// Dispatch step 19: `func.call` to a function of this module.
    fn lower_func_call(
        &mut self,
        callee: &str,
        known_ret: Option<&MlirType>,
        lowered_args: Vec<(MlirValue, MlirType)>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        match known_ret {
            Some(rty) => {
                let res = self.fresh_val();
                ops.push(MlirOp::FuncCall {
                    result: Some((res.clone(), rty.clone())),
                    callee: callee.to_string(),
                    args: lowered_args,
                });
                (res, rty.clone())
            }
            None => {
                ops.push(MlirOp::FuncCall {
                    result: None,
                    callee: callee.to_string(),
                    args: lowered_args,
                });
                let unit_v = self.emit_default_value(&MlirType::I64, ops);
                (unit_v, MlirType::I64)
            }
        }
    }

    /// Dispatch step 20: external and built-in calls (`Ok`, `Err`, `Some`, `print`, `std.*`).
    fn lower_builtin_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        mut lowered_args: Vec<(MlirValue, MlirType)>,
        expected_ty: Option<&MlirType>,
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let box_attrs =
            self.extend_wasm_builtin_args(callee, args, &mut lowered_args, expected_avo_ty, ops);
        let res_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetObj);
        let res = self.fresh_val();
        let mut attrs = vec![("callee".to_string(), MlirAttr::Str(callee.to_string()))];
        attrs.extend(box_attrs);
        if self.native_release
            && matches!(callee, "Some" | "Ok" | "Err")
            && let Some(dest_ty) = expected_avo_ty
            && let Ok(box_size) = self.value_layouts.tagged_box_size(dest_ty)
            && box_size != 16
        {
            attrs.push(("box_size".to_string(), MlirAttr::Int(box_size as i64)));
        }
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.call_builtin".to_string(),
            result: Some((res.clone(), res_ty.clone())),
            operands: lowered_args,
            attrs,
        });
        (res, res_ty)
    }

    /// Coerces and widens the arguments of a WASM built-in call in place, and returns the box
    /// layout attributes of a tagged value or enum constructor.
    fn extend_wasm_builtin_args(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        lowered_args: &mut [(MlirValue, MlirType)],
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> Vec<(String, MlirAttr)> {
        // WASM formats an integer from its 64-bit word, and an `i32` word does not say
        // whether it holds a `u32`: widen narrow integers with their signedness first.
        let mut box_attrs = Vec::new();
        if self.wasm {
            let tagged = |payload: &Ty| (vec![payload.clone()], expected_avo_ty);
            // `Some`/`Ok`/`Err` own their argument; an enum constructor borrows its
            // arguments, so it dups the heap payloads it stores, as on native targets.
            let mut borrows_payloads = false;
            let (payload_tys, tagged_ty) = match (callee, expected_avo_ty) {
                ("Some", Some(Ty::Optional(inner))) => tagged(inner),
                ("Ok", Some(Ty::Result { ok, .. })) => tagged(ok),
                ("Err", Some(Ty::Result { err, .. })) => tagged(err),
                _ => self
                    .enum_variant_payloads(callee, args.len(), expected_avo_ty)
                    .map_or_else(Default::default, |(_, tys, _)| {
                        borrows_payloads = true;
                        (tys, None)
                    }),
            };
            // One payload is at the same offset in a tagged box and in an enum box; the
            // tagged box has the size of its widest payload.
            if let Ok(mut layout) = self.value_layouts.enum_box_layout(&payload_tys) {
                if let Some(Ok(size)) = tagged_ty.map(|ty| self.value_layouts.tagged_box_size(ty)) {
                    layout.size = size;
                }
                box_attrs = layout_attrs(&layout);
            }
            for (lowered, ty) in lowered_args.iter_mut().zip(&payload_tys) {
                let (value, value_ty) = lowered.clone();
                *lowered = self.coerce_none(&ty_to_mlir(ty), value, value_ty, ops);
                if borrows_payloads && avocet_mir::needs_rc(ty) {
                    ops.push(MlirOp::AvocetDup {
                        value: lowered.0.clone(),
                        ty: lowered.1.clone(),
                        avocet_ty: ty.to_string(),
                    });
                }
            }
        }
        if self.wasm && matches!(callee, "$print" | "$println") {
            for (arg, lowered) in args.iter().zip(lowered_args.iter_mut()) {
                let (value, ty) = lowered.clone();
                if matches!(ty, MlirType::I8 | MlirType::I16 | MlirType::I32)
                    && let Some(signed) = self.operand_signed(&arg.operand)
                {
                    let wide = self.coerce_int(value, &ty, &MlirType::I64, Some(signed), ops);
                    *lowered = (wide, MlirType::I64);
                }
            }
        }
        box_attrs
    }
}
