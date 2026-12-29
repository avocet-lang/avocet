//! Native synchronous runtime, task, JSON, and time call lowering for MIR → `avocet` MLIR lowering.

use avocet_hir::Ty;
use avocet_mir::MirOperand;
use avocet_parser::BinaryOp;

use super::FnLowerer;
use super::descriptors::release_layout;
use crate::dialect::{ArithFloatBinOp, ArithIntBinOp, MlirAttr, MlirOp, MlirType, MlirValue};

impl FnLowerer<'_> {
    pub(super) fn emit_rt_call_op(
        &mut self,
        symbol: &str,
        operands: Vec<(MlirValue, MlirType)>,
        ret_ty: Option<MlirType>,
        dup_elements: bool,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let mut attrs = vec![("symbol".to_string(), MlirAttr::Str(symbol.to_string()))];
        if dup_elements {
            attrs.push(("dup_elements".to_string(), MlirAttr::Bool(true)));
        }
        if let Some(ty) = ret_ty {
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.rt_call".to_string(),
                result: Some((res.clone(), ty.clone())),
                operands,
                attrs,
            });
            (res, ty)
        } else {
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.rt_call".to_string(),
                result: None,
                operands,
                attrs,
            });
            let zero = self.emit_default_value(&MlirType::I64, ops);
            (zero, MlirType::I64)
        }
    }

    fn json_type_layout(
        &self,
        ty: &Ty,
        active: &mut Vec<String>,
    ) -> Option<avocet_rt::json::JsonType> {
        use avocet_rt::json::JsonType;
        let map_val_ok = |v: &Ty| {
            matches!(
                v,
                Ty::Str | Ty::I64 | Ty::U64 | Ty::Bool | Ty::F64 | Ty::F32 | Ty::Unit
            ) || matches!(v, Ty::List(elem) if **elem == Ty::Str || !avocet_mir::needs_rc(elem))
                || matches!(v, Ty::Map { key, .. } if avocet_mir::map_value::is_supported_map_key(key))
        };
        Some(match ty {
            Ty::Unit => JsonType::Unit,
            Ty::Bool => JsonType::Bool,
            Ty::I8 => JsonType::Signed(8),
            Ty::I16 => JsonType::Signed(16),
            Ty::I32 => JsonType::Signed(32),
            Ty::I64 => JsonType::Signed(64),
            Ty::U8 => JsonType::Unsigned(8),
            Ty::U16 => JsonType::Unsigned(16),
            Ty::U32 => JsonType::Unsigned(32),
            Ty::U64 => JsonType::Unsigned(64),
            Ty::F32 => JsonType::F32,
            Ty::F64 => JsonType::F64,
            Ty::Str => JsonType::String,
            Ty::List(elem) => JsonType::List(Box::new(self.json_type_layout(elem, active)?)),
            Ty::Optional(elem) if !matches!(**elem, Ty::Optional(_) | Ty::Unit) => {
                JsonType::Optional(Box::new(self.json_type_layout(elem, active)?))
            }
            Ty::Tuple(elems) if elems.is_empty() => JsonType::Unit,
            Ty::Tuple(elems) => JsonType::Tuple(
                elems
                    .iter()
                    .map(|elem| self.json_type_layout(elem, active))
                    .collect::<Option<Vec<_>>>()?,
            ),
            Ty::Map { key, value } if **key == Ty::Str && map_val_ok(value) => {
                JsonType::Map(Box::new(self.json_type_layout(value, active)?))
            }
            Ty::Named { name, args } if args.is_empty() && !active.contains(name) => {
                let fields_def = self.struct_fields.get(name)?;
                active.push(name.clone());
                let fields = fields_def
                    .iter()
                    .map(|(fname, fty)| Some((fname.clone(), self.json_type_layout(fty, active)?)))
                    .collect::<Option<Vec<_>>>()?;
                active.pop();
                JsonType::Record(fields)
            }
            _ => return None,
        })
    }

    pub(super) fn lower_native_sync_call(
        &mut self,
        callee: &str,
        args: &[avocet_mir::MirCfgArg],
        expected_ty: Option<&MlirType>,
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        const NANOS_PER_SEC: i64 = 1_000_000_000;
        const DURATION: &str = "std.time.Duration";
        const INSTANT: &str = "std.time.Instant";

        // 0. Structured concurrency & async task runtime calls (`0.1.7-w9`, ADR-0026).
        if callee == "task.is_cancelled" && args.is_empty() {
            return Some(self.emit_rt_call_op(
                "avocet_task_current_cancelled",
                Vec::new(),
                Some(MlirType::I1),
                false,
                ops,
            ));
        }
        if callee == "task.__cancel"
            && let [scope] = args
            && !scope.pass_by_mut
        {
            let scope = self.lower_operand(&scope.operand, ops);
            return Some(self.emit_rt_call_op(
                "avocet_task_scope_cancel",
                vec![scope],
                None,
                false,
                ops,
            ));
        }
        if callee == "task.__await"
            && let [handle] = args
            && !handle.pass_by_mut
        {
            let handle = self.lower_operand(&handle.operand, ops);
            let res_ty = expected_ty.cloned().unwrap_or(MlirType::I64);
            let dup_result = expected_avo_ty.is_some_and(avocet_mir::needs_rc);
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.task_await".to_string(),
                result: Some((res.clone(), res_ty.clone())),
                operands: vec![handle],
                attrs: vec![("dup_result".to_string(), MlirAttr::Bool(dup_result))],
            });
            return Some((res, res_ty));
        }
        if let Some((kind, target)) = callee
            .strip_prefix("task.__")
            .and_then(|rest| rest.split_once('$'))
            && !args.iter().any(|a| a.pass_by_mut)
            && self.fn_ret_tys.contains_key(target)
        {
            if kind == "scope" {
                let scope = self.emit_rt_call_op(
                    "avocet_task_scope_enter",
                    Vec::new(),
                    Some(MlirType::AvocetObj),
                    false,
                    ops,
                );
                let mut call_args = Vec::with_capacity(args.len() + 1);
                call_args.push(scope.clone());
                call_args.extend(args.iter().map(|a| self.lower_operand(&a.operand, ops)));
                let target_ret = self.fn_ret_tys.get(target).cloned().flatten();
                let res = target_ret.as_ref().map(|ty| (self.fresh_val(), ty.clone()));
                ops.push(MlirOp::FuncCall {
                    result: res.clone(),
                    callee: target.to_string(),
                    args: call_args,
                });
                let trap = self.emit_rt_call_op(
                    "avocet_task_scope_close",
                    vec![scope],
                    Some(MlirType::I64),
                    false,
                    ops,
                );
                let _ =
                    self.emit_rt_call_op("avocet_task_restore_trap", vec![trap], None, false, ops);
                return Some(match res {
                    Some(pair) => pair,
                    None => (self.emit_default_value(&MlirType::I64, ops), MlirType::I64),
                });
            }
            if matches!(kind, "spawn" | "timeout")
                && let Some((first, captures)) = args.split_first()
            {
                let first_val = self.lower_operand(&first.operand, ops);
                let mut operands = Vec::with_capacity(args.len());
                operands.push(first_val);
                let mut capture_releases = Vec::with_capacity(captures.len());
                for cap in captures {
                    let (v, mty) = self.lower_operand(&cap.operand, ops);
                    let cap_ty = match &cap.operand {
                        MirOperand::Place(p) => self.place_avo_ty(p),
                        MirOperand::ConstInt(_) => Some(Ty::I64),
                        MirOperand::ConstU64(_) => Some(Ty::U64),
                        MirOperand::ConstFloat(_) => Some(Ty::F64),
                        MirOperand::ConstFloat32(_) => Some(Ty::F32),
                        MirOperand::ConstBool(_) => Some(Ty::Bool),
                        MirOperand::ConstStr(_) => Some(Ty::Str),
                        MirOperand::ConstUnit => Some(Ty::Unit),
                        _ => None,
                    };
                    if let Some(ref ty) = cap_ty
                        && avocet_mir::needs_rc(ty)
                    {
                        ops.push(MlirOp::AvocetDup {
                            value: v.clone(),
                            ty: mty.clone(),
                            avocet_ty: ty.to_string(),
                        });
                    }
                    let rel = cap_ty
                        .as_ref()
                        .and_then(|ty| release_layout(self.value_layouts, self.enum_defs, ty))
                        .unwrap_or_else(|| "w".to_string());
                    capture_releases.push(rel);
                    operands.push((v, mty));
                }
                let target_ret_ty = self.fn_ret_avo_tys.get(target).cloned().unwrap_or(Ty::Unit);
                let result_release =
                    release_layout(self.value_layouts, self.enum_defs, &target_ret_ty)
                        .unwrap_or_else(|| "w".to_string());
                let result_is_result = matches!(target_ret_ty, Ty::Result { .. });
                let dup_result = avocet_mir::needs_rc(&target_ret_ty);
                let timeout_variant = if kind == "timeout" {
                    match &target_ret_ty {
                        Ty::Result { err, .. } if **err != Ty::Str => {
                            let name = err.named_type_name()?;
                            let def = self.enum_defs.get(name)?;
                            def.variants.iter().enumerate().find_map(|(tag, variant)| {
                                (variant.name == "Timeout"
                                    && matches!(
                                        &variant.kind,
                                        avocet_hir::HirEnumVariantKind::Tuple(tys)
                                            if tys == &[Ty::Str]
                                    ))
                                .then_some(tag as i64)
                            })?
                        }
                        _ => -1,
                    }
                } else {
                    -1
                };
                let res_ty = if kind == "spawn" {
                    MlirType::AvocetTaskHandle
                } else {
                    expected_ty.cloned().unwrap_or(MlirType::AvocetObj)
                };
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: if kind == "spawn" {
                        "avocet.task_spawn".to_string()
                    } else {
                        "avocet.task_timeout".to_string()
                    },
                    result: Some((res.clone(), res_ty.clone())),
                    operands,
                    attrs: vec![
                        ("target".to_string(), MlirAttr::Str(target.to_string())),
                        ("result_release".to_string(), MlirAttr::Str(result_release)),
                        (
                            "capture_releases".to_string(),
                            MlirAttr::StrArray(capture_releases),
                        ),
                        (
                            "result_is_result".to_string(),
                            MlirAttr::Bool(result_is_result),
                        ),
                        ("dup_result".to_string(), MlirAttr::Bool(dup_result)),
                        (
                            "timeout_variant".to_string(),
                            MlirAttr::Int(timeout_variant),
                        ),
                    ],
                });
                return Some((res, res_ty));
            }
        }

        // 1. Typed JSON codec calls (`std.json.encode$...`, `std.json.decode$...`,
        //    `std.http.get_json$...`), matching Cranelift's `jit_json`.
        if let Some((base, encoded_ty)) = callee.split_once('$')
            && let Some((symbol, is_encode)) = match base {
                "std.json.encode" => Some(("avocet_json_encode", true)),
                "std.json.decode" => Some(("avocet_json_decode", false)),
                "std.http.get_json" => Some(("avocet_http_get_json", false)),
                _ => None,
            }
            && let [arg] = args
            && !arg.pass_by_mut
            && let Ok(ty) = serde_json::from_str::<Ty>(encoded_ty)
            && let Some(layout) = self.json_type_layout(&ty, &mut Vec::new())
        {
            let schema = layout.descriptor();
            let (mut val, mut val_ty) = self.lower_operand(&arg.operand, ops);
            if is_encode {
                if ty == Ty::F32 && val_ty == MlirType::F64 {
                    val = self.coerce_type(val, &val_ty, &MlirType::F32, ops);
                    val_ty = MlirType::F32;
                } else if ty == Ty::F64 && val_ty == MlirType::F32 {
                    val = self.coerce_type(val, &val_ty, &MlirType::F64, ops);
                    val_ty = MlirType::F64;
                }
            }
            let schema_val = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.const_str".to_string(),
                result: Some((schema_val.clone(), MlirType::AvocetStr)),
                operands: Vec::new(),
                attrs: vec![("value".to_string(), MlirAttr::Str(schema))],
            });
            let ret_ty = if is_encode {
                MlirType::AvocetStr
            } else {
                expected_ty.cloned().unwrap_or(MlirType::AvocetObj)
            };
            return Some(self.emit_rt_call_op(
                symbol,
                vec![(val, val_ty), (schema_val, MlirType::AvocetStr)],
                Some(ret_ty),
                false,
                ops,
            ));
        }

        // 2. `std.time.*` constructors, clock, and sleep (matching `jit_sys`).
        if let Some(op) = callee.strip_prefix("std.time.") {
            if args.iter().any(|a| a.pass_by_mut) {
                return None;
            }
            match (op, args) {
                ("now", []) => {
                    return Some(self.emit_rt_call_op(
                        "avocet_time_now_ns",
                        Vec::new(),
                        Some(MlirType::I64),
                        false,
                        ops,
                    ));
                }
                ("unix_ms", []) => {
                    return Some(self.emit_rt_call_op(
                        "avocet_time_unix_ms",
                        Vec::new(),
                        Some(MlirType::I64),
                        false,
                        ops,
                    ));
                }
                ("sleep", [dur]) => {
                    let d = self.lower_operand(&dur.operand, ops);
                    return Some(self.emit_rt_call_op(
                        "avocet_time_sleep_ns",
                        vec![d],
                        None,
                        false,
                        ops,
                    ));
                }
                ("sec" | "ms" | "us" | "ns", [n]) => {
                    let (v, ty) = self.lower_operand(&n.operand, ops);
                    let v = self.coerce_type(v, &ty, &MlirType::I64, ops);
                    let scale = match op {
                        "sec" => NANOS_PER_SEC,
                        "ms" => 1_000_000,
                        "us" => 1_000,
                        _ => 1,
                    };
                    if scale == 1 {
                        return Some((v, MlirType::I64));
                    }
                    let c = self.fresh_val();
                    ops.push(MlirOp::ConstInt {
                        result: c.clone(),
                        value: scale,
                        ty: MlirType::I64,
                    });
                    let res = self.fresh_val();
                    ops.push(MlirOp::ArithIntBin {
                        result: res.clone(),
                        op: ArithIntBinOp::MulI,
                        lhs: v,
                        rhs: c,
                        ty: MlirType::I64,
                    });
                    return Some((res, MlirType::I64));
                }
                ("secs_f64", [f]) => {
                    let (v, ty) = self.lower_operand(&f.operand, ops);
                    let v = self.coerce_type(v, &ty, &MlirType::F64, ops);
                    let scale = self.fresh_val();
                    ops.push(MlirOp::ConstFloat {
                        result: scale.clone(),
                        raw: "1000000000.0".to_string(),
                        ty: MlirType::F64,
                    });
                    let ns = self.fresh_val();
                    ops.push(MlirOp::ArithFloatBin {
                        result: ns.clone(),
                        op: ArithFloatBinOp::MulF,
                        lhs: v,
                        rhs: scale,
                        ty: MlirType::F64,
                    });
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.numeric_convert".to_string(),
                        result: Some((res.clone(), MlirType::I64)),
                        operands: vec![(ns, MlirType::F64)],
                        attrs: vec![
                            ("target".into(), MlirAttr::Type(MlirType::I64)),
                            ("saturating".into(), MlirAttr::Bool(true)),
                        ],
                    });
                    return Some((res, MlirType::I64));
                }
                _ => {}
            }
        }

        // 3. Synchronous `std.*` runtime module calls backed by `avocet_rt::CORE_FNS`.
        for (module, prefix) in [
            ("std.fs.", "avocet_fs_"),
            ("std.url.", "avocet_url_"),
            ("std.mime.", "avocet_mime_"),
            ("std.path.", "avocet_path_"),
            ("std.env.", "avocet_env_"),
            ("std.io.", "avocet_io_"),
            ("std.process.", "avocet_process_"),
            ("std.net.", "avocet_net_"),
            ("std.http.", "avocet_http_"),
            ("std.db.", "avocet_db_"),
            ("std.tensor.", "avocet_tensor_"),
        ] {
            if let Some(name) = callee.strip_prefix(module)
                && !args.iter().any(|a| a.pass_by_mut)
                && let Some(idx) = avocet_rt::core_fn_index(&format!("{prefix}{name}"))
            {
                let desc = &avocet_rt::CORE_FNS[idx];
                if args.len() != desc.params.len() {
                    return None;
                }
                let lowered: Vec<(MlirValue, MlirType)> = args
                    .iter()
                    .map(|a| self.lower_operand(&a.operand, ops))
                    .collect();
                let ret_ty = desc.ret.map(|abi| {
                    expected_ty.cloned().unwrap_or(match abi {
                        avocet_rt::CoreAbi::I64 => MlirType::I64,
                        avocet_rt::CoreAbi::I32 => MlirType::I32,
                        avocet_rt::CoreAbi::F64 => MlirType::F64,
                    })
                });
                return Some(self.emit_rt_call_op(desc.name, lowered, ret_ty, false, ops));
            }
        }

        // 4. Built-in methods on locals, temps, and projected places:
        //    - Value formatting (`__fmt`, `__to_fixed`)
        //    - List runtime methods (`__reversed`, `__concat`, `__sorted_*`)
        //    - `std.time.Duration` and `std.time.Instant` methods
        if let Some((receiver, method, method_args)) =
            Self::wasm_method(&self.wasm_named_receivers, callee, args)
            && !method_args.iter().any(|a| a.pass_by_mut)
            && let Some(recv_ty) = self.place_avo_ty(&receiver)
        {
            // Formatting & float formatting methods.
            match (&recv_ty, method, method_args) {
                (Ty::I64 | Ty::I32 | Ty::I16 | Ty::I8, "__fmt", [spec]) => {
                    let recv = self.lower_place_read(&receiver, ops);
                    let spec = self.lower_operand(&spec.operand, ops);
                    return Some(self.emit_rt_call_op(
                        "avocet_fmt_i64",
                        vec![recv, spec],
                        Some(MlirType::AvocetStr),
                        false,
                        ops,
                    ));
                }
                (Ty::U64 | Ty::U32 | Ty::U16 | Ty::U8, "__fmt", [spec]) => {
                    let recv = self.lower_place_read(&receiver, ops);
                    let spec = self.lower_operand(&spec.operand, ops);
                    return Some(self.emit_rt_call_op(
                        "avocet_fmt_u64",
                        vec![recv, spec],
                        Some(MlirType::AvocetStr),
                        false,
                        ops,
                    ));
                }
                (Ty::F64 | Ty::F32, "__fmt", [spec]) => {
                    let recv = self.lower_place_read(&receiver, ops);
                    let spec = self.lower_operand(&spec.operand, ops);
                    return Some(self.emit_rt_call_op(
                        "avocet_fmt_f64",
                        vec![recv, spec],
                        Some(MlirType::AvocetStr),
                        false,
                        ops,
                    ));
                }
                (Ty::F64 | Ty::F32, "__to_fixed", [digits]) => {
                    let recv = self.lower_place_read(&receiver, ops);
                    let digits = self.lower_operand(&digits.operand, ops);
                    return Some(self.emit_rt_call_op(
                        "avocet_f64_to_fixed",
                        vec![recv, digits],
                        Some(MlirType::AvocetStr),
                        false,
                        ops,
                    ));
                }
                _ => {}
            }

            // List runtime methods (`__reversed`, `__concat`, `__sorted_*`).
            if let Ty::List(elem) = &recv_ty {
                let dup_elements = avocet_mir::needs_rc(elem);
                let matched = match (method, method_args, elem.as_ref()) {
                    ("__reversed", [], _) => Some(("avocet_list_reversed", dup_elements)),
                    ("__concat", [_], _) => Some(("avocet_list_concat", dup_elements)),
                    ("__sorted_i64", [], Ty::I64) => Some(("avocet_list_sorted_i64", false)),
                    ("__sorted_u64", [], Ty::U64) => Some(("avocet_list_sorted_u64", false)),
                    ("__sorted_f64", [], Ty::F64) => Some(("avocet_list_sorted_f64", false)),
                    ("__sorted_str", [], Ty::Str) => Some(("avocet_list_sorted_str", true)),
                    _ => None,
                };
                if let Some((symbol, dup)) = matched {
                    let (list_v, list_ty) = self.lower_place_read(&receiver, ops);
                    let mut operands = vec![(list_v, list_ty.clone())];
                    operands.extend(
                        method_args
                            .iter()
                            .map(|a| self.lower_operand(&a.operand, ops)),
                    );
                    let ret_ty = expected_ty.cloned().unwrap_or(list_ty);
                    return Some(self.emit_rt_call_op(symbol, operands, Some(ret_ty), dup, ops));
                }
            }

            // `std.time.Duration` and `std.time.Instant` methods.
            if let Ty::Named {
                name,
                args: type_args,
            } = &recv_ty
                && type_args.is_empty()
                && (name == DURATION || name == INSTANT)
            {
                let is_duration = name == DURATION;
                let (recv_v, recv_mlir_ty) = self.lower_place_read(&receiver, ops);
                let d = self.coerce_type(recv_v, &recv_mlir_ty, &MlirType::I64, ops);
                match (is_duration, method, method_args) {
                    (true, "as_nanos", []) => return Some((d, MlirType::I64)),
                    (true, "as_micros" | "as_millis" | "as_secs", []) => {
                        let unit = match method {
                            "as_micros" => 1_000,
                            "as_millis" => 1_000_000,
                            _ => NANOS_PER_SEC,
                        };
                        let c = self.fresh_val();
                        ops.push(MlirOp::ConstInt {
                            result: c.clone(),
                            value: unit,
                            ty: MlirType::I64,
                        });
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::DivSI,
                            lhs: d,
                            rhs: c,
                            ty: MlirType::I64,
                        });
                        return Some((res, MlirType::I64));
                    }
                    (true, "as_secs_f64", []) => {
                        let f = self.fresh_val();
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.numeric_convert".to_string(),
                            result: Some((f.clone(), MlirType::F64)),
                            operands: vec![(d, MlirType::I64)],
                            attrs: vec![("target".into(), MlirAttr::Type(MlirType::F64))],
                        });
                        let scale = self.fresh_val();
                        ops.push(MlirOp::ConstFloat {
                            result: scale.clone(),
                            raw: "1000000000.0".to_string(),
                            ty: MlirType::F64,
                        });
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithFloatBin {
                            result: res.clone(),
                            op: ArithFloatBinOp::DivF,
                            lhs: f,
                            rhs: scale,
                            ty: MlirType::F64,
                        });
                        return Some((res, MlirType::F64));
                    }
                    (true, "mul", [rhs]) => {
                        let (r, rty) = self.lower_operand(&rhs.operand, ops);
                        let r = self.coerce_type(r, &rty, &MlirType::I64, ops);
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::MulI,
                            lhs: d,
                            rhs: r,
                            ty: MlirType::I64,
                        });
                        return Some((res, MlirType::I64));
                    }
                    (true, "div", [rhs]) => {
                        let (r, rty) = self.lower_operand(&rhs.operand, ops);
                        let r = self.coerce_type(r, &rty, &MlirType::I64, ops);
                        return Some(self.lower_binop(
                            BinaryOp::Div,
                            (d, MlirType::I64),
                            (r, MlirType::I64),
                            [Some(true), Some(true)],
                            ops,
                        ));
                    }
                    (true, "abs", []) => {
                        let shift = self.fresh_val();
                        ops.push(MlirOp::ConstInt {
                            result: shift.clone(),
                            value: 63,
                            ty: MlirType::I64,
                        });
                        let mask = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: mask.clone(),
                            op: ArithIntBinOp::ShRSI,
                            lhs: d.clone(),
                            rhs: shift,
                            ty: MlirType::I64,
                        });
                        let flipped = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: flipped.clone(),
                            op: ArithIntBinOp::XorI,
                            lhs: d,
                            rhs: mask.clone(),
                            ty: MlirType::I64,
                        });
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::SubI,
                            lhs: flipped,
                            rhs: mask,
                            ty: MlirType::I64,
                        });
                        return Some((res, MlirType::I64));
                    }
                    (true, "to_str", []) => {
                        return Some(self.emit_rt_call_op(
                            "avocet_duration_fmt",
                            vec![(d, MlirType::I64)],
                            Some(MlirType::AvocetStr),
                            false,
                            ops,
                        ));
                    }
                    (false, "elapsed", []) => {
                        let (now, _) = self.emit_rt_call_op(
                            "avocet_time_now_ns",
                            Vec::new(),
                            Some(MlirType::I64),
                            false,
                            ops,
                        );
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::SubI,
                            lhs: now,
                            rhs: d,
                            ty: MlirType::I64,
                        });
                        return Some((res, MlirType::I64));
                    }
                    (false, "since", [other]) => {
                        let (u, uty) = self.lower_operand(&other.operand, ops);
                        let u = self.coerce_type(u, &uty, &MlirType::I64, ops);
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::SubI,
                            lhs: d,
                            rhs: u,
                            ty: MlirType::I64,
                        });
                        return Some((res, MlirType::I64));
                    }
                    (false, "plus", [dur]) => {
                        let (u, uty) = self.lower_operand(&dur.operand, ops);
                        let u = self.coerce_type(u, &uty, &MlirType::I64, ops);
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::AddI,
                            lhs: d,
                            rhs: u,
                            ty: MlirType::I64,
                        });
                        return Some((res, MlirType::I64));
                    }
                    _ => {}
                }
            }
        }

        None
    }
}
