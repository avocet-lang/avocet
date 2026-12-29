//! Python FFI dynamic bridge call lowering for MIR → `avocet` MLIR lowering.

use avocet_hir::Ty;
use avocet_mir::MirOperand;

use super::FnLowerer;
use super::consts::find_const;
use crate::dialect::{MlirAttr, MlirOp, MlirType, MlirValue};

fn py_kind(ty: &Ty) -> i64 {
    match ty {
        Ty::I64 => avocet_rt::PY_KIND_I64,
        Ty::F64 => avocet_rt::PY_KIND_F64,
        Ty::F32 => avocet_rt::PY_KIND_F32,
        Ty::Bool => avocet_rt::PY_KIND_BOOL,
        Ty::Str => avocet_rt::PY_KIND_STR,
        Ty::Unit => avocet_rt::PY_KIND_UNIT,
        Ty::I32 => avocet_rt::PY_KIND_I32,
        Ty::I16 => avocet_rt::PY_KIND_I16,
        Ty::I8 => avocet_rt::PY_KIND_I8,
        Ty::U8 => avocet_rt::PY_KIND_U8,
        Ty::U16 => avocet_rt::PY_KIND_U16,
        Ty::U32 => avocet_rt::PY_KIND_U32,
        Ty::U64 => avocet_rt::PY_KIND_U64,
        Ty::List(inner) => avocet_rt::PY_KIND_LIST | (py_kind(inner) & 0xFF),
        _ => avocet_rt::PY_KIND_OBJECT,
    }
}

fn py_arg_supported(ty: &Ty) -> bool {
    match ty {
        Ty::List(elem) => !matches!(elem.as_ref(), Ty::List(_)) && py_arg_supported(elem),
        Ty::Named { name, .. } => name == avocet_ffi::PY_OBJECT,
        _ => matches!(
            ty,
            Ty::I8
                | Ty::I16
                | Ty::I32
                | Ty::I64
                | Ty::U8
                | Ty::U16
                | Ty::U32
                | Ty::U64
                | Ty::F32
                | Ty::F64
                | Ty::Str
                | Ty::Bool
                | Ty::Unit
        ),
    }
}

impl FnLowerer<'_> {
    /// Python FFI dynamic bridge calls (`use py`, `py.*`, `py.Object`, `PyError`), matching
    /// Cranelift's `jit_py` and `avocet-rt`'s runtime CPython glue.
    pub(super) fn lower_native_py_call(
        &mut self,
        callee: &str,
        args: &[avocet_mir::MirCfgArg],
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        if args.iter().any(|arg| arg.pass_by_mut) {
            return None;
        }
        let operand_ty = |this: &Self, operand: &MirOperand| -> Option<Ty> {
            match operand {
                MirOperand::Place(place) => this.place_avo_ty(place),
                MirOperand::ConstInt(_) => Some(Ty::I64),
                MirOperand::ConstU64(_) => Some(Ty::U64),
                MirOperand::ConstFloat(_) => Some(Ty::F64),
                MirOperand::ConstFloat32(_) => Some(Ty::F32),
                MirOperand::ConstBool(_) => Some(Ty::Bool),
                MirOperand::ConstStr(_) => Some(Ty::Str),
                MirOperand::ConstUnit => Some(Ty::Unit),
                MirOperand::ConstRef { name, decl_span } => {
                    match find_const(this.const_literals, name, *decl_span)? {
                        MirOperand::ConstInt(_) => Some(Ty::I64),
                        MirOperand::ConstU64(_) => Some(Ty::U64),
                        MirOperand::ConstFloat(_) => Some(Ty::F64),
                        MirOperand::ConstFloat32(_) => Some(Ty::F32),
                        MirOperand::ConstBool(_) => Some(Ty::Bool),
                        MirOperand::ConstStr(_) => Some(Ty::Str),
                        MirOperand::ConstUnit => Some(Ty::Unit),
                        _ => None,
                    }
                }
                _ => None,
            }
        };
        let py_local = self.wasm_named_receivers.contains_key("py");
        let py_runtime = |this: &mut Self,
                          symbol: &str,
                          operands: Vec<(MlirValue, MlirType)>,
                          kind: Option<i64>,
                          res_ty: MlirType,
                          ops: &mut Vec<MlirOp>| {
            let res = this.fresh_val();
            let mut attrs = vec![("symbol".to_string(), MlirAttr::Str(symbol.to_string()))];
            if let Some(kind) = kind {
                attrs.push(("kind".to_string(), MlirAttr::Int(kind)));
            }
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.py_runtime".into(),
                result: Some((res.clone(), res_ty.clone())),
                operands,
                attrs,
            });
            (res, res_ty)
        };

        // 1. Module calls (`py.__call$<module>$<path>`), attribute reads (leading `.` in path),
        //    and `py.eval(src)` (which calls `builtins.eval`). `prepare_native_mir` may prefix
        //    narrow-integer returns with `py.__ret$<kind>$` before widening CFG integers.
        let (inner_callee, ret_kind_override) = if let Some(rest) = callee.strip_prefix("py.__ret$")
            && let Some((kind_str, inner)) = rest.split_once('$')
            && let Ok(kind) = kind_str.parse::<i64>()
        {
            (inner, Some(kind))
        } else {
            (callee, None)
        };
        let module_call = if inner_callee == "py.eval" && !py_local {
            Some(("builtins", "eval"))
        } else {
            inner_callee
                .strip_prefix("py.__call$")
                .and_then(|rest| rest.split_once('$'))
        };
        if let Some((module, path)) = module_call {
            let attr = path.strip_prefix('.');
            if attr.is_some() && !args.is_empty() {
                return None;
            }
            let mut arg_kinds = Vec::with_capacity(args.len());
            for arg in args {
                let ty = operand_ty(self, &arg.operand)?;
                if !py_arg_supported(&ty) {
                    return None;
                }
                arg_kinds.push(py_kind(&ty).to_string());
            }
            let operands: Vec<_> = args
                .iter()
                .map(|arg| self.lower_operand(&arg.operand, ops))
                .collect();
            let ret_ok = match expected_avo_ty {
                Some(Ty::Result { ok, .. }) => Some(ok.as_ref()),
                other => other,
            };
            let ret_kind = ret_kind_override
                .unwrap_or_else(|| ret_ok.map_or(avocet_rt::PY_KIND_OBJECT, py_kind));
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.py_call".into(),
                result: Some((res.clone(), MlirType::AvocetObj)),
                operands,
                attrs: vec![
                    ("module".into(), MlirAttr::Str(module.to_string())),
                    (
                        "path".into(),
                        MlirAttr::Str(attr.unwrap_or(path).to_string()),
                    ),
                    ("attr".into(), MlirAttr::Bool(attr.is_some())),
                    ("arg_kinds".into(), MlirAttr::StrArray(arg_kinds)),
                    ("ret_kind".into(), MlirAttr::Int(ret_kind)),
                ],
            });
            return Some((res, MlirType::AvocetObj));
        }

        // 2. Built-in `py.*` namespace (only when no local named `py` shadows it).
        if !py_local {
            match (callee, args) {
                ("py.available", []) => {
                    return Some(py_runtime(
                        self,
                        "avocet_py_available",
                        Vec::new(),
                        None,
                        MlirType::I1,
                        ops,
                    ));
                }
                ("py.free_threaded", []) => {
                    return Some(py_runtime(
                        self,
                        "avocet_py_free_threaded",
                        Vec::new(),
                        None,
                        MlirType::I1,
                        ops,
                    ));
                }
                ("py.version", []) => {
                    return Some(py_runtime(
                        self,
                        "avocet_py_version",
                        Vec::new(),
                        None,
                        MlirType::AvocetStr,
                        ops,
                    ));
                }
                ("py.as_buffer" | "py.as_writable_buffer", [list_arg]) => {
                    let Some(Ty::List(elem)) = operand_ty(self, &list_arg.operand) else {
                        return None;
                    };
                    if !(elem.is_numeric() || *elem == Ty::Bool) {
                        return None;
                    }
                    let list = self.lower_operand(&list_arg.operand, ops);
                    let symbol = if callee == "py.as_buffer" {
                        "avocet_py_as_buffer"
                    } else {
                        "avocet_py_as_writable_buffer"
                    };
                    return Some(py_runtime(
                        self,
                        symbol,
                        vec![list],
                        Some(py_kind(&elem)),
                        MlirType::AvocetObj,
                        ops,
                    ));
                }
                ("py.as_buffer" | "py.as_writable_buffer", [list_arg, kind_arg]) => {
                    let MirOperand::ConstInt(raw_kind) = &kind_arg.operand else {
                        return None;
                    };
                    let kind = raw_kind.parse::<i64>().ok()?;
                    if !matches!(operand_ty(self, &list_arg.operand), Some(Ty::List(_))) {
                        return None;
                    }
                    let list = self.lower_operand(&list_arg.operand, ops);
                    let symbol = if callee == "py.as_buffer" {
                        "avocet_py_as_buffer"
                    } else {
                        "avocet_py_as_writable_buffer"
                    };
                    return Some(py_runtime(
                        self,
                        symbol,
                        vec![list],
                        Some(kind),
                        MlirType::AvocetObj,
                        ops,
                    ));
                }
                ("py.to_dlpack", [list_arg]) => {
                    let Some(Ty::List(elem)) = operand_ty(self, &list_arg.operand) else {
                        return None;
                    };
                    if !matches!(elem.as_ref(), Ty::F32 | Ty::F64 | Ty::I32 | Ty::I64) {
                        return None;
                    }
                    let list = self.lower_operand(&list_arg.operand, ops);
                    return Some(py_runtime(
                        self,
                        "avocet_py_to_dlpack",
                        vec![list],
                        Some(py_kind(&elem)),
                        MlirType::AvocetObj,
                        ops,
                    ));
                }
                ("py.from_dlpack", [obj_arg]) => {
                    if operand_ty(self, &obj_arg.operand)
                        .as_ref()
                        .and_then(Ty::named_type_name)
                        != Some(avocet_ffi::PY_OBJECT)
                    {
                        return None;
                    }
                    let obj = self.lower_operand(&obj_arg.operand, ops);
                    return Some(py_runtime(
                        self,
                        "avocet_py_from_dlpack",
                        vec![obj],
                        None,
                        MlirType::AvocetObj,
                        ops,
                    ));
                }
                ("py.dlpack_to_list", [obj_arg]) => {
                    if operand_ty(self, &obj_arg.operand)
                        .as_ref()
                        .and_then(Ty::named_type_name)
                        != Some(avocet_ffi::PY_OBJECT)
                    {
                        return None;
                    }
                    let ret_ok = match expected_avo_ty {
                        Some(Ty::Result { ok, .. }) => Some(ok.as_ref()),
                        other => other,
                    };
                    let kind = match ret_ok {
                        Some(Ty::List(inner)) => py_kind(inner),
                        _ => avocet_rt::PY_KIND_OBJECT,
                    };
                    let obj = self.lower_operand(&obj_arg.operand, ops);
                    return Some(py_runtime(
                        self,
                        "avocet_py_dlpack_to_list",
                        vec![obj],
                        Some(kind),
                        MlirType::AvocetObj,
                        ops,
                    ));
                }
                _ => {}
            }
        }

        // 3. `PyError` and `py.Object` methods.
        if let Some((receiver_arg, rest)) = args.split_first()
            && let Some(recv_ty) = operand_ty(self, &receiver_arg.operand)
        {
            match recv_ty.named_type_name() {
                Some(name) if name == avocet_ffi::PY_ERROR && rest.is_empty() => {
                    let symbol = match callee {
                        ".type_name" => "avocet_py_err_type",
                        ".message" => "avocet_py_err_message",
                        _ => return None,
                    };
                    let recv = self.lower_operand(&receiver_arg.operand, ops);
                    return Some(py_runtime(
                        self,
                        symbol,
                        vec![recv],
                        None,
                        MlirType::AvocetStr,
                        ops,
                    ));
                }
                Some(name) if name == avocet_ffi::PY_OBJECT => match (callee, rest) {
                    (".attr", [name_arg])
                        if operand_ty(self, &name_arg.operand) == Some(Ty::Str) =>
                    {
                        let recv = self.lower_operand(&receiver_arg.operand, ops);
                        let attr_name = self.lower_operand(&name_arg.operand, ops);
                        return Some(py_runtime(
                            self,
                            "avocet_py_getattr",
                            vec![recv, attr_name],
                            None,
                            MlirType::AvocetObj,
                            ops,
                        ));
                    }
                    (".len", []) => {
                        let recv = self.lower_operand(&receiver_arg.operand, ops);
                        return Some(py_runtime(
                            self,
                            "avocet_py_len",
                            vec![recv],
                            None,
                            MlirType::AvocetObj,
                            ops,
                        ));
                    }
                    (method, []) => {
                        let kind = match method {
                            ".to_f64" => avocet_rt::PY_KIND_F64,
                            ".to_f32" => avocet_rt::PY_KIND_F32,
                            ".to_i64" => avocet_rt::PY_KIND_I64,
                            ".to_bool" => avocet_rt::PY_KIND_BOOL,
                            ".to_str" => avocet_rt::PY_KIND_STRINGIFY,
                            ".to_f64_list" => avocet_rt::PY_KIND_LIST | avocet_rt::PY_KIND_F64,
                            ".to_i64_list" => avocet_rt::PY_KIND_LIST | avocet_rt::PY_KIND_I64,
                            _ => return None,
                        };
                        let recv = self.lower_operand(&receiver_arg.operand, ops);
                        return Some(py_runtime(
                            self,
                            "avocet_py_convert",
                            vec![recv],
                            Some(kind),
                            MlirType::AvocetObj,
                            ops,
                        ));
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        None
    }
}
