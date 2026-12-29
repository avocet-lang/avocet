//! Collection, string, and Pool method call lowering for MIR → `avocet` MLIR lowering.

use avocet_hir::Ty;
use avocet_mir::{MirCfgArg, MirOperand, MirPlace};

use super::descriptors::{map_descriptor_attrs, pool_elem, pool_elem_attrs};
use super::{FnLowerer, ty_to_mlir};
use crate::dialect::{ArithIntBinOp, CmpIPred, MlirAttr, MlirOp, MlirType, MlirValue};

impl FnLowerer<'_> {
    /// Dispatch step 1: `$map_for_next`, `$map_for_advance`, `$map_for_end`.
    ///
    /// Returns `Some(value)` if handled, or `None` if this branch did not handle the call.
    /// `None` does not guarantee that `ops` or `next_ssa` are unchanged; callers must not
    /// roll them back.
    pub(super) fn try_lower_map_for_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        match (callee, args) {
            ("$map_for_next", [keys, index, len]) => {
                let result = self.fresh_val();
                if let Some(cursor) = self.map_cursor_arg(keys) {
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_iter_next".into(),
                        result: Some((result.clone(), MlirType::I1)),
                        operands: vec![(cursor, MlirType::AvocetPtr)],
                        attrs: Vec::new(),
                    });
                } else {
                    let (lhs, ty) = self.lower_operand(&index.operand, ops);
                    let (rhs, _) = self.lower_operand(&len.operand, ops);
                    ops.push(MlirOp::CmpI {
                        result: result.clone(),
                        pred: CmpIPred::Slt,
                        lhs,
                        rhs,
                        ty,
                    });
                }
                Some((result, MlirType::I1))
            }
            ("$map_for_advance", [keys, index]) => {
                if self.map_cursor_arg(keys).is_some() {
                    return Some(self.lower_operand(&MirOperand::ConstInt("0".into()), ops));
                }
                let (lhs, ty) = self.lower_operand(&index.operand, ops);
                let (rhs, _) = self.lower_operand(&MirOperand::ConstInt("1".into()), ops);
                let result = self.fresh_val();
                ops.push(MlirOp::ArithIntBin {
                    result: result.clone(),
                    op: ArithIntBinOp::AddI,
                    lhs,
                    rhs,
                    ty: ty.clone(),
                });
                Some((result, ty))
            }
            ("$map_for_end", [_, keys]) => {
                if let Some(cursor) = self.map_cursor_arg(keys) {
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_iter_end".into(),
                        result: None,
                        operands: vec![(cursor, MlirType::AvocetPtr)],
                        attrs: Vec::new(),
                    });
                }
                Some(self.lower_operand(&MirOperand::ConstUnit, ops))
            }
            _ => None,
        }
    }

    /// Dispatch step 6: Map `.get`, `value.__map_get`, `.remove`, `.contains`, `.keys`/`.__map_for_keys`.
    ///
    /// Returns `Some(value)` if handled, or `None` if this branch did not handle the call.
    /// `None` does not guarantee that `ops` or `next_ssa` are unchanged; callers must not
    /// roll them back.
    pub(super) fn try_lower_map_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        expected_ty: Option<&MlirType>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        if (self.native_release || self.wasm)
            && callee == ".get"
            && let [map, key] = args
            && let MirOperand::Place(place) = &map.operand
            && let Some(ty @ Ty::Map { .. }) = self.place_avo_ty(place)
            && let Ty::Map { value, .. } = &ty
            && let Some(mut attrs) = self.map_value_attrs(value)
        {
            let result = self.fresh_val();
            let result_ty = Ty::Optional(value.clone());
            let result_mlir_ty = ty_to_mlir(&result_ty);
            let operands = vec![
                self.lower_operand(&map.operand, ops),
                self.lower_operand(&key.operand, ops),
            ];
            attrs.push((
                "value_signed".into(),
                MlirAttr::Bool(matches!(value.as_ref(), Ty::I8 | Ty::I16 | Ty::I32)),
            ));
            attrs.push((
                "niche_optional".into(),
                MlirAttr::Bool(avocet_hir::is_niche_optional(&result_ty)),
            ));
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.map_try_get".into(),
                result: Some((result.clone(), result_mlir_ty.clone())),
                operands,
                attrs,
            });
            return Some((result, result_mlir_ty));
        }
        if (self.native_release || self.wasm)
            && callee == "value.__map_get"
            && let [map, key] = args
            && let MirOperand::Place(place) = &map.operand
            && let Some(ty @ Ty::Map { .. }) = self.place_avo_ty(place)
            && let Ty::Map { value, .. } = &ty
            && let Some(attrs) = self.map_value_attrs(value)
        {
            let result = self.fresh_val();
            let ty = ty_to_mlir(value);
            if let Some(cursor) = self.map_cursor_index(&key.operand) {
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.map_iter_value".into(),
                    result: Some((result.clone(), ty.clone())),
                    operands: vec![(cursor, MlirType::AvocetPtr)],
                    attrs,
                });
                // The MIR Map read returns an owned value. Retain its heap object
                // directly without cloning the slot or performing a keyed lookup.
                if avocet_mir::needs_rc(value) {
                    ops.push(MlirOp::AvocetDup {
                        value: result.clone(),
                        ty: ty.clone(),
                        avocet_ty: value.to_string(),
                    });
                }
                return Some(self.read_map_value(result, ty, value, ops));
            }
            let operands = vec![
                self.lower_operand(&map.operand, ops),
                self.lower_operand(&key.operand, ops),
            ];
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.map_get".into(),
                result: Some((result.clone(), ty.clone())),
                operands,
                attrs,
            });
            return Some(self.read_map_value(result, ty, value, ops));
        }
        if (self.native_release || self.wasm)
            && callee == ".remove"
            && let [map, key] = args
            && let MirOperand::Place(place) = &map.operand
            && let Some(ty @ Ty::Map { .. }) = self.place_avo_ty(place)
            && let Ty::Map { value, .. } = &ty
            && let Some(mut attrs) = self.map_value_attrs(value)
        {
            let result = self.fresh_val();
            let opt_ty = Ty::Optional(value.clone());
            let result_ty = expected_ty.cloned().unwrap_or_else(|| ty_to_mlir(&opt_ty));
            let (unique_map, unique_map_ty) = self.lower_wasm_make_unique(place, &ty, ops);
            let operands = vec![
                (unique_map, unique_map_ty),
                self.lower_operand(&key.operand, ops),
            ];
            attrs.push((
                "value_signed".into(),
                MlirAttr::Bool(matches!(value.as_ref(), Ty::I8 | Ty::I16 | Ty::I32)),
            ));
            attrs.push((
                "niche_optional".into(),
                MlirAttr::Bool(avocet_hir::is_niche_optional(&opt_ty)),
            ));
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.map_remove".into(),
                result: Some((result.clone(), result_ty.clone())),
                operands,
                attrs,
            });
            return Some((result, result_ty));
        }
        if (self.native_release || self.wasm)
            && callee == ".contains"
            && let [map, key] = args
            && let MirOperand::Place(place) = &map.operand
            && matches!(self.place_avo_ty(place), Some(Ty::Map { .. }))
        {
            let result = self.fresh_val();
            let result_ty = MlirType::I1;
            let operands = vec![
                self.lower_operand(&map.operand, ops),
                self.lower_operand(&key.operand, ops),
            ];
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.map_contains".into(),
                result: Some((result.clone(), result_ty.clone())),
                operands,
                attrs: Vec::new(),
            });
            return Some((result, result_ty));
        }
        // `map.keys()`: the runtime copies the keys into a new list at the stride
        // Cranelift uses (one byte for `bool`, a word otherwise).
        if (self.native_release || self.wasm || callee == ".__map_for_keys")
            && matches!(callee, ".keys" | ".__map_for_keys")
            && let [map] = args
            && let MirOperand::Place(place) = &map.operand
            && let Some(ty @ Ty::Map { .. }) = self.place_avo_ty(place)
            && let Ty::Map { key, value } = &ty
            && map_descriptor_attrs(self.value_layouts, self.enum_defs, value).is_some()
        {
            let result = self.fresh_val();
            let list_ty = ty_to_mlir(&Ty::List(key.clone()));
            let stride = if **key == Ty::Bool { 1 } else { 8 };
            let operands = vec![self.lower_operand(&map.operand, ops)];
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.map_keys".into(),
                result: Some((result.clone(), list_ty.clone())),
                operands,
                attrs: vec![("stride".into(), MlirAttr::Int(stride))],
            });
            return Some((result, list_ty));
        }
        None
    }

    /// Dispatch step 5: native list `__slice`.
    ///
    /// Returns `Some(value)` if handled, or `None` if this branch did not handle the call.
    /// `None` does not guarantee that `ops` or `next_ssa` are unchanged (for example, when
    /// indices are not `i64`, lowering the receiver and index operands already occurred);
    /// callers must not roll them back.
    pub(super) fn try_lower_native_slice_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        if self.native_release
            && !self.fn_ret_tys.contains_key(callee)
            && let Some((receiver, "__slice", [start, end])) =
                Self::wasm_method(&self.wasm_named_receivers, callee, args)
        {
            let receiver_ty = self.place_avo_ty(&receiver);
            if matches!(receiver_ty, Some(Ty::List(_))) {
                let list = self.lower_place_read(&receiver, ops);
                let operands = vec![
                    list,
                    self.lower_operand(&start.operand, ops),
                    self.lower_operand(&end.operand, ops),
                ];
                // A list of boxes or of scalars stored at their natural size (`[i64]`,
                // `[f64]`, `[bool]`): the runtime copies each element by the list's stride.
                if let Some(list_ty) = match operands.as_slice() {
                    [
                        (_, list_ty @ (MlirType::AvocetList | MlirType::TensorDyn(_))),
                        (_, MlirType::I64),
                        (_, MlirType::I64),
                    ] => Some(list_ty.clone()),
                    _ => None,
                } {
                    let result = self.fresh_val();
                    let dup_elements = matches!(
                        receiver_ty,
                        Some(Ty::List(ref elem)) if avocet_mir::needs_rc(elem)
                    );
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.list_slice".into(),
                        result: Some((result.clone(), list_ty.clone())),
                        operands,
                        attrs: vec![("dup_elements".into(), MlirAttr::Bool(dup_elements))],
                    });
                    return Some((result, list_ty));
                }
            }
        }
        None
    }

    /// Dispatch step 12: list `push`, `insert`, `__pop`, `__remove`, `clear`.
    ///
    /// Returns `Some(value)` if handled, or `None` if this branch did not handle the call.
    /// `None` does not guarantee that `ops` or `next_ssa` are unchanged; callers must not
    /// roll them back.
    pub(super) fn try_lower_list_mutation_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        expected_ty: Option<&MlirType>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        // `xs.push(v)` on every target. The other list mutations and the remaining method
        // rewrites below are native-specific or WASI-specific.
        if let Some((receiver, method, method_args)) =
            Self::wasm_method(&self.wasm_named_receivers, callee, args)
            && let Some(Ty::List(elem)) = self.place_avo_ty(&receiver)
            && method == "push"
            && let [arg] = method_args
        {
            let (value, value_ty) = self.lower_operand(&arg.operand, ops);
            let value = self.coerce_none(&ty_to_mlir(&elem), value, value_ty, ops);
            // A shared list is copied before the push, as Cranelift's native path does
            // for `xs.push(v)` (MIR inserts `make_unique` only for a `mut` argument).
            let list_ty = Ty::List(elem.clone());
            let list = self.lower_wasm_make_unique(&receiver, &list_ty, ops);
            if avocet_mir::needs_rc(&elem) {
                ops.push(MlirOp::AvocetDup {
                    value: value.0.clone(),
                    ty: value.1.clone(),
                    avocet_ty: elem.to_string(),
                });
            }
            let attrs = self.list_push_attrs(&elem);
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.list_push".into(),
                result: None,
                operands: vec![list, value],
                attrs,
            });
            return Some((self.emit_default_value(&MlirType::I64, ops), MlirType::I64));
        }
        if let Some((receiver, method, method_args)) =
            Self::wasm_method(&self.wasm_named_receivers, callee, args)
            && let Some(Ty::List(elem)) = self.place_avo_ty(&receiver)
            && matches!(method, "insert" | "__pop" | "__remove" | "clear")
        {
            let list_ty = Ty::List(elem.clone());
            let list = self.lower_wasm_make_unique(&receiver, &list_ty, ops);
            let attrs = self.list_mutation_attrs(&elem);
            let ret_ty = expected_ty.cloned().unwrap_or_else(|| {
                if matches!(method, "__pop" | "__remove") {
                    ty_to_mlir(&Ty::Optional(elem.clone()))
                } else {
                    MlirType::I64
                }
            });
            let operation = match method {
                "insert" => {
                    let [index, value] = method_args else {
                        return Some((self.emit_default_value(&ret_ty, ops), ret_ty));
                    };
                    let index = self.lower_operand(&index.operand, ops);
                    let (value, value_ty) = self.lower_operand(&value.operand, ops);
                    let value = self.coerce_none(&ty_to_mlir(&elem), value, value_ty, ops);
                    let elem_ty = ty_to_mlir(&elem);
                    let value = (self.coerce_type(value.0, &value.1, &elem_ty, ops), elem_ty);
                    if avocet_mir::needs_rc(&elem) {
                        ops.push(MlirOp::AvocetDup {
                            value: value.0.clone(),
                            ty: value.1.clone(),
                            avocet_ty: elem.to_string(),
                        });
                    }
                    ("avocet.list_insert", vec![list, index, value], None)
                }
                "__remove" => {
                    let [index] = method_args else {
                        return Some((self.emit_default_value(&ret_ty, ops), ret_ty));
                    };
                    let index = self.lower_operand(&index.operand, ops);
                    let result = self.fresh_val();
                    (
                        "avocet.list_remove",
                        vec![list, index],
                        Some((result, ret_ty.clone())),
                    )
                }
                "__pop" => {
                    let result = self.fresh_val();
                    (
                        "avocet.list_pop",
                        vec![list],
                        Some((result, ret_ty.clone())),
                    )
                }
                "clear" => ("avocet.list_clear", vec![list], None),
                _ => unreachable!(),
            };
            let (op_name, operands, result) = operation;
            ops.push(MlirOp::AvocetGeneric {
                op_name: op_name.into(),
                result: result.clone(),
                operands,
                attrs,
            });
            if let Some((value, ty)) = result {
                return Some((value, ty));
            }
            return Some((self.emit_default_value(&ret_ty, ops), ret_ty));
        }
        None
    }

    /// Dispatch step 13: `len`, UTF-8 byte/char access, `str` methods, and `__join`.
    ///
    /// Returns `Some(value)` if handled, or `None` if this branch did not handle the call.
    /// `None` does not guarantee that `ops` or `next_ssa` are unchanged; callers must not
    /// roll them back.
    pub(super) fn try_lower_len_or_str_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        // `xs.len()` on a list or map reads its length like the `.len` field (Week 93).
        if !self.fn_ret_tys.contains_key(callee)
            && let Some((receiver, "len", [])) =
                Self::wasm_method(&self.wasm_named_receivers, callee, args)
            && match self.place_avo_ty(&receiver) {
                Some(Ty::List(_)) => !self.wasm,
                Some(Ty::Map { .. }) => true,
                _ => false,
            }
        {
            let len = MirPlace::Field {
                base: Box::new(receiver),
                field: "len".into(),
            };
            return Some(self.lower_place_read(&len, ops));
        }
        // These compiler-internal operations are reached only after a cursor bounds check.
        if let (operation @ (".__utf8_byte" | ".__utf8_char"), [text, index]) = (callee, args) {
            let byte = operation == ".__utf8_byte";
            let ty = if byte {
                MlirType::I64
            } else {
                MlirType::AvocetStr
            };
            let res = self.fresh_val();
            let text = self.lower_operand(&text.operand, ops);
            let index = self.lower_operand(&index.operand, ops);
            ops.push(MlirOp::AvocetGeneric {
                op_name: if byte {
                    "avocet.utf8_byte"
                } else {
                    "avocet.utf8_char"
                }
                .into(),
                result: Some((res.clone(), ty.clone())),
                operands: vec![text, index],
                attrs: vec![],
            });
            return Some((res, ty));
        }
        // A built-in `str` method calls the runtime function Cranelift's native path
        // calls; it borrows its arguments and returns a fresh value (Week 93).
        if !self.fn_ret_tys.contains_key(callee)
            && let Some((receiver, method, method_args)) =
                Self::wasm_method(&self.wasm_named_receivers, callee, args)
            && self.place_avo_ty(&receiver) == Some(Ty::Str)
            && let Some((_, _, ret)) = crate::llvm_lower::str_method_sig(method)
            && (!self.wasm
                || matches!(
                    method,
                    "chars"
                        | "lines"
                        | "split"
                        | "trim"
                        | "trim_start"
                        | "trim_end"
                        | "replace"
                        | "contains"
                        | "starts_with"
                        | "ends_with"
                        | "__find"
                        | "repeat"
                        | "slice"
                        | "compare"
                        | "to_upper"
                        | "to_lower"
                        | "pad_left"
                        | "pad_right"
                        | "__is_int"
                        | "__to_int"
                        | "__is_float"
                        | "__to_float"
                ))
        {
            let mut operands = vec![self.lower_place_read(&receiver, ops)];
            operands.extend(
                method_args
                    .iter()
                    .map(|arg| self.lower_operand(&arg.operand, ops)),
            );
            let res_ty = match ret {
                "ptr" => MlirType::AvocetStr,
                "list" => MlirType::AvocetList,
                "bool" => MlirType::I1,
                "double" => MlirType::F64,
                _ => MlirType::I64,
            };
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.str_method".into(),
                result: Some((res.clone(), res_ty.clone())),
                operands,
                attrs: vec![("method".into(), MlirAttr::Str(method.to_string()))],
            });
            return Some((res, res_ty));
        }
        // `parts.join(sep)` over `[str]` calls Cranelift's `avocet_str_join`; it borrows
        // the list and the separator and returns a fresh string.
        if !self.fn_ret_tys.contains_key(callee)
            && let Some((receiver, "__join", [sep])) =
                Self::wasm_method(&self.wasm_named_receivers, callee, args)
            && matches!(self.place_avo_ty(&receiver), Some(Ty::List(elem)) if *elem == Ty::Str)
        {
            let operands = vec![
                self.lower_place_read(&receiver, ops),
                self.lower_operand(&sep.operand, ops),
            ];
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.str_join".into(),
                result: Some((res.clone(), MlirType::AvocetStr)),
                operands,
                attrs: Vec::new(),
            });
            return Some((res, MlirType::AvocetStr));
        }
        None
    }

    /// Dispatch step 15: native `Pool` constructors and methods.
    ///
    /// Returns `Some(value)` if handled, or `None` if this branch did not handle the call.
    /// `None` does not guarantee that `ops` or `next_ssa` are unchanged; callers must not
    /// roll them back.
    pub(super) fn try_lower_native_pool_call(
        &mut self,
        callee: &str,
        args: &[MirCfgArg],
        expected_ty: Option<&MlirType>,
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        // `Pool.new` / `Pool.with_capacity` on the native path: a pool that owns one
        // reference to each value and releases it as the element's layout says (Week 97).
        if self.native_release
            && matches!(
                callee,
                "std.arena.Pool.new" | "std.arena.Pool.with_capacity"
            )
            && let Some(elem) = expected_avo_ty.and_then(pool_elem)
        {
            let cap = match args.first() {
                Some(arg) => self.lower_operand(&arg.operand, ops),
                None => (self.emit_default_value(&MlirType::I64, ops), MlirType::I64),
            };
            let mut attrs =
                pool_elem_attrs(self.value_layouts, self.enum_defs, elem).unwrap_or_default();
            let op_name = if callee.ends_with(".with_capacity") {
                "Pool.with_capacity"
            } else {
                "Pool.new"
            };
            attrs.push(("op".to_string(), MlirAttr::Str(op_name.to_string())));
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.pool_new".into(),
                result: Some((res.clone(), MlirType::AvocetObj)),
                operands: vec![cap],
                attrs,
            });
            return Some((res, MlirType::AvocetObj));
        }
        // `std.arena.Pool<T>` methods as Cranelift's `ArenaOp`s lower them (Week 97).
        if self.native_release
            && !self.fn_ret_tys.contains_key(callee)
            && let Some((receiver, method, method_args)) =
                Self::wasm_method(&self.wasm_named_receivers, callee, args)
            && matches!(
                method,
                "insert" | "get" | "set" | "remove" | "contains" | "len" | "is_empty" | "clear"
            )
            && let Some(ty) = self.place_avo_ty(&receiver)
            && let Some(elem) = pool_elem(&ty).cloned()
        {
            let elem_ty = ty_to_mlir(&elem);
            let mut operands = Vec::with_capacity(method_args.len() + 1);
            for (i, arg) in method_args.iter().enumerate() {
                let (value, value_ty) = self.lower_operand(&arg.operand, ops);
                // The value argument of `insert(v)` and `set(id, v)`.
                let is_value = (method, i) == ("insert", 0) || (method, i) == ("set", 1);
                operands.push(if is_value {
                    (
                        self.coerce_type(value, &value_ty, &elem_ty, ops),
                        elem_ty.clone(),
                    )
                } else {
                    (value, value_ty)
                });
            }
            let pool = if matches!(method, "insert" | "set" | "remove" | "clear") {
                self.lower_wasm_make_unique(&receiver, &ty, ops)
            } else {
                self.lower_place_read(&receiver, ops)
            };
            operands.insert(0, pool);
            let attrs =
                pool_elem_attrs(self.value_layouts, self.enum_defs, &elem).unwrap_or_default();
            let result_ty = expected_ty.cloned().unwrap_or(MlirType::I64);
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: format!("avocet.pool.{method}"),
                result: Some((res.clone(), result_ty.clone())),
                operands,
                attrs,
            });
            return Some((res, result_ty));
        }
        None
    }

    /// Dispatch step 16 (second part): WASM `len` and `Pool` methods.
    ///
    /// Returns `Some(value)` if handled, or `None` if this branch did not handle the call.
    /// `None` does not guarantee that `ops` or `next_ssa` are unchanged; callers must not
    /// roll them back.
    pub(super) fn try_lower_wasm_collection_call(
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
            if matches!(ty, Ty::List(_) | Ty::Str) && method == "len" && method_args.is_empty() {
                let input = self.lower_place_read(&receiver, ops);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.len".into(),
                    result: Some((res.clone(), MlirType::I64)),
                    operands: vec![input],
                    attrs: vec![],
                });
                return Some((res, MlirType::I64));
            }
            if let Ty::Named {
                name,
                args: type_args,
                ..
            } = &ty
                && name == "std.arena.Pool"
                && let [element] = type_args.as_slice()
            {
                let mut operands = method_args
                    .iter()
                    .map(|arg| self.lower_operand(&arg.operand, ops))
                    .collect::<Vec<_>>();
                let pool = if matches!(method, "insert" | "set" | "remove" | "clear") {
                    self.lower_wasm_make_unique(&receiver, &ty, ops)
                } else {
                    self.lower_place_read(&receiver, ops)
                };
                operands.insert(0, pool);
                let result_ty = expected_ty.cloned().unwrap_or(MlirType::I64);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: format!("avocet.pool.{method}"),
                    result: Some((res.clone(), result_ty.clone())),
                    operands,
                    attrs: vec![
                        (
                            "elem_rc".into(),
                            MlirAttr::Bool(avocet_mir::needs_rc(element)),
                        ),
                        ("pool_ty".into(), MlirAttr::Str(ty.to_string())),
                    ],
                });
                return Some((res, result_ty));
            }
        }
        None
    }
}
