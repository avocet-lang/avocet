//! C FFI call and struct-box lowering for MIR → `avocet` MLIR lowering.

use avocet_hir::Ty;
use avocet_mir::{MirOperand, MirPlace};

use super::{FnLowerer, SlotKey};
use crate::dialect::{MlirAttr, MlirOp, MlirType, MlirValue};

/// The Avocet box of a C struct record (Week 96): its size and alignment, and the
/// `(offset, size)` of each field. A nested struct field holds the pointer to its own box.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct CRecordBox {
    pub(crate) size: u64,
    pub(crate) align: u64,
    pub(crate) fields: Vec<(u64, u64)>,
}

impl FnLowerer<'_> {
    /// `ffi.callback(f)`, `ffi.poll_callbacks()`, `cb.release()` and C functions whose
    /// arguments are C scalars, lists (pinned for the call), and function values, callbacks or
    /// `none` for callback parameters. `None` leaves the call to Cranelift.
    pub(super) fn lower_native_ffi_call(
        &mut self,
        callee: &str,
        args: &[avocet_mir::MirCfgArg],
        expected_ty: Option<&MlirType>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        let arg_ty = |this: &Self, arg: &avocet_mir::MirCfgArg| match &arg.operand {
            MirOperand::Place(place) => this.place_avo_ty(place),
            MirOperand::ConstInt(_) => Some(Ty::I64),
            MirOperand::ConstU64(_) => Some(Ty::U64),
            MirOperand::ConstFloat(_) => Some(Ty::F64),
            MirOperand::ConstFloat32(_) => Some(Ty::F32),
            MirOperand::ConstBool(_) => Some(Ty::Bool),
            MirOperand::ConstStr(_) => Some(Ty::Str),
            _ => None,
        };
        let is_callback = |ty: &Option<Ty>| matches!(ty, Some(Ty::Named { name, .. }) if name == avocet_ffi::FFI_CALLBACK);
        let generic =
            |this: &mut Self, op: &str, operands, ty: Option<MlirType>, ops: &mut Vec<MlirOp>| {
                let res = ty.as_ref().map(|ty| (this.fresh_val(), ty.clone()));
                ops.push(MlirOp::AvocetGeneric {
                    op_name: op.into(),
                    result: res.clone(),
                    operands,
                    attrs: Vec::new(),
                });
                match res {
                    Some(res) => res,
                    None => (this.emit_default_value(&MlirType::I64, ops), MlirType::I64),
                }
            };
        match callee {
            c if c == "ffi.read_field" || c.starts_with("ffi.read_field$") => {
                let [base, offset] = args else { return None };
                let MirOperand::ConstInt(raw) = &offset.operand else {
                    return None;
                };
                let offset = raw.parse::<i32>().ok()?;
                let ty = expected_ty?.clone();
                let kind = c.strip_prefix("ffi.read_field$").unwrap_or(match ty {
                    MlirType::I1 => "bool",
                    MlirType::I8 => "u8",
                    MlirType::I16 => "u16",
                    MlirType::I32 => "u32",
                    MlirType::I64 => "i64",
                    MlirType::F32 => "f32",
                    MlirType::F64 => "f64",
                    MlirType::AvocetObj => "ptr",
                    _ => return None,
                });
                let base = self.lower_operand(&base.operand, ops);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.ffi_read_field".into(),
                    result: Some((res.clone(), ty.clone())),
                    operands: vec![base],
                    attrs: vec![
                        ("offset".into(), MlirAttr::Int(i64::from(offset))),
                        ("kind".into(), MlirAttr::Str(kind.into())),
                    ],
                });
                return Some((res, ty));
            }
            c if c == "ffi.addr_of" || c.starts_with("ffi.addr_of$") => {
                let [arg] = args else { return None };
                let MirOperand::Place(MirPlace::Local { id, .. }) = &arg.operand else {
                    return None;
                };
                if !self.addr_of_locals.contains(&id.0) {
                    return None;
                }
                let (slot, _) = self.slotted.get(&SlotKey::Local(id.0))?.clone();
                return Some(generic(
                    self,
                    "avocet.ffi_addr_of",
                    vec![(slot, MlirType::AvocetPtr)],
                    Some(MlirType::AvocetObj),
                    ops,
                ));
            }
            // `ffi.callback(f, user_data: N)` binds the user data in the HIR; the call is the same.
            "ffi.callback"
                if matches!(
                    args.first().map(|a| arg_ty(self, a)),
                    Some(Some(Ty::Fn { .. }))
                ) =>
            {
                let closure = self.lower_operand(&args[0].operand, ops);
                return Some(generic(
                    self,
                    "avocet.callback_new",
                    vec![closure],
                    Some(MlirType::I64),
                    ops,
                ));
            }
            "ffi.poll_callbacks" if args.is_empty() => {
                return Some(generic(
                    self,
                    "avocet.callback_poll",
                    vec![],
                    Some(MlirType::I64),
                    ops,
                ));
            }
            // A C string view is the pointer itself; it reads its length or copies itself into
            // a string as Cranelift's native path does (Week 97).
            "ffi.c_str_view" if args.len() == 1 => {
                return Some(self.lower_operand(&args[0].operand, ops));
            }
            ".to_owned" | ".len"
                if args.len() == 1
                    && matches!(arg_ty(self, &args[0]), Some(Ty::Named { name, .. })
                        if name == avocet_ffi::FFI_VIEW) =>
            {
                let view = self.lower_operand(&args[0].operand, ops);
                let (op, ty) = if callee == ".len" {
                    ("avocet.c_strlen", MlirType::I64)
                } else {
                    ("avocet.str_from_c", MlirType::AvocetStr)
                };
                return Some(generic(self, op, vec![view], Some(ty), ops));
            }
            // `ffi.pin(xs)` pins a reference-counted buffer until `guard.release()`; the guard
            // is the buffer pointer itself, as in Cranelift (Week 97).
            "ffi.pin" if args.len() == 1 => {
                let ty = arg_ty(self, &args[0])?;
                let (buffer, buffer_ty) = self.lower_operand(&args[0].operand, ops);
                let guard = self.coerce_type(buffer, &buffer_ty, &MlirType::AvocetObj, ops);
                if avocet_mir::needs_rc(&ty) {
                    generic(
                        self,
                        "avocet.pin_enter",
                        vec![(guard.clone(), MlirType::AvocetObj)],
                        None,
                        ops,
                    );
                }
                return Some((guard, MlirType::AvocetObj));
            }
            ".release"
                if args.len() == 1
                    && matches!(arg_ty(self, &args[0]), Some(Ty::Named { name, .. })
                        if name == avocet_ffi::FFI_PIN_GUARD) =>
            {
                let Some(Ty::Named { args: pinned, .. }) = arg_ty(self, &args[0]) else {
                    unreachable!()
                };
                let (guard, _) = self.lower_operand(&args[0].operand, ops);
                if pinned.first().is_some_and(avocet_mir::needs_rc) {
                    generic(
                        self,
                        "avocet.pin_exit",
                        vec![(guard, MlirType::AvocetObj)],
                        None,
                        ops,
                    );
                }
                return Some((self.emit_default_value(&MlirType::I64, ops), MlirType::I64));
            }
            ".release" if args.len() == 1 && is_callback(&arg_ty(self, &args[0])) => {
                let handle = self.lower_operand(&args[0].operand, ops);
                return Some(generic(
                    self,
                    "avocet.callback_release",
                    vec![handle],
                    None,
                    ops,
                ));
            }
            _ => {}
        }
        let (sig, c_module) = self.foreign.get(callee)?.clone();
        if sig.variadic {
            return None;
        }
        let callback = |ct: &avocet_ffi::CType| match ct {
            avocet_ffi::CType::Fn(cb) => cb.user_data.zip(cb.context).map(|(_, c)| c as usize),
            _ => None,
        };
        let contexts: Vec<usize> = sig.params.iter().filter_map(|p| callback(&p.ty)).collect();
        let visible: Vec<usize> = (0..sig.params.len())
            .filter(|k| !contexts.contains(k))
            .collect();
        if visible.len() != args.len() {
            return None;
        }
        let mut kinds = Vec::with_capacity(args.len());
        for (&k, arg) in visible.iter().zip(args) {
            let ty = arg_ty(self, arg);
            let ct = &sig.params[k].ty;
            let kind = if callback(ct).is_some() {
                match &ty {
                    _ if matches!(arg.operand, MirOperand::ConstNone) => "none",
                    Some(Ty::Fn { .. }) => "fn",
                    _ if is_callback(&ty) => "callback",
                    _ => return None,
                }
            } else if let avocet_ffi::CType::Named(_) = ct {
                // A `c_layout` struct by value (Week 96), passed as `avocet-abi` plans it for
                // the target, as Cranelift does.
                if !matches!(&ty, Some(Ty::Named { name, .. }) if name.starts_with("c:")) {
                    return None;
                }
                "struct"
            } else if ct.is_pointer() {
                match &ty {
                    _ if matches!(arg.operand, MirOperand::ConstNone) => "none",
                    Some(Ty::List(_)) => "list",
                    Some(Ty::Str) => "cstr",
                    // A raw C pointer, null for `none` (Week 96).
                    Some(Ty::Named { name, .. }) if name == avocet_ffi::FFI_PTR => "ptr",
                    Some(Ty::Optional(inner)) if matches!(inner.as_ref(), Ty::Named { name, .. } if name == avocet_ffi::FFI_PTR) => {
                        "ptr"
                    }
                    _ => return None,
                }
            } else {
                let scalar = match ct {
                    avocet_ffi::CType::Float | avocet_ffi::CType::Double => {
                        matches!(ty, Some(Ty::F32 | Ty::F64))
                    }
                    avocet_ffi::CType::Bool
                    | avocet_ffi::CType::Char { .. }
                    // A `u64` is an integer word like `i64` (`u64(xs.len)` for a `size_t`).
                    | avocet_ffi::CType::Int { .. } => {
                        ty.as_ref().is_some_and(|ty| ty.is_int() || *ty == Ty::Bool)
                    }
                    _ => false,
                };
                if !scalar {
                    return None;
                }
                "scalar"
            };
            kinds.push(kind.to_string());
        }
        let ret = match sig.ret {
            avocet_ffi::CType::Void => None,
            avocet_ffi::CType::Float => Some(MlirType::F32),
            avocet_ffi::CType::Double => Some(MlirType::F64),
            avocet_ffi::CType::Bool
            | avocet_ffi::CType::Char { .. }
            | avocet_ffi::CType::Int { .. } => Some(MlirType::I64),
            avocet_ffi::CType::Named(_) => Some(MlirType::AvocetObj),
            // An `ffi.Ptr<T>` (or `ffi.Ptr<T>?`, null for `none`) result (Week 96).
            ref ct if ct.is_pointer() => Some(MlirType::AvocetObj),
            _ => return None,
        };
        // By-value structs: the `c_layout` structs, which LLVM plans for its target with
        // `avocet-abi`, and the Avocet boxes their fields are copied from and to.
        let mut struct_attrs = Vec::new();
        let tags: Vec<&str> = sig
            .params
            .iter()
            .map(|p| &p.ty)
            .chain([&sig.ret])
            .filter_map(|ct| match ct {
                avocet_ffi::CType::Named(tag) => Some(tag.as_str()),
                _ => None,
            })
            .collect();
        if !tags.is_empty() {
            let (module, structs) = c_module.as_ref();
            let mut boxes = std::collections::BTreeMap::new();
            for tag in tags {
                let record = avocet_ffi::CRecord::build(module, tag, structs).ok()?;
                self.c_record_boxes(&record, &mut boxes)?;
            }
            struct_attrs = vec![
                ("module".to_string(), MlirAttr::Str(module.clone())),
                (
                    "structs".to_string(),
                    MlirAttr::Str(serde_json::to_string(structs).ok()?),
                ),
                (
                    "records".to_string(),
                    MlirAttr::Str(serde_json::to_string(&boxes).ok()?),
                ),
            ];
        }
        let mut operands = Vec::new();
        for (arg, kind) in args.iter().zip(&kinds) {
            if kind != "none" {
                operands.push(self.lower_operand(&arg.operand, ops));
            }
        }
        let res = ret.map(|ty| (self.fresh_val(), ty));
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.c_call".into(),
            result: res.clone(),
            operands,
            attrs: vec![
                (
                    "sig".into(),
                    MlirAttr::Str(serde_json::to_string(&sig).ok()?),
                ),
                ("kinds".into(), MlirAttr::StrArray(kinds)),
            ]
            .into_iter()
            .chain(struct_attrs)
            .collect(),
        });
        Some(match res {
            Some((value, ty)) => {
                let want = expected_ty.cloned().unwrap_or_else(|| ty.clone());
                let value = self.coerce_type(value, &ty, &want, ops);
                (value, want)
            }
            None => (self.emit_default_value(&MlirType::I64, ops), MlirType::I64),
        })
    }

    /// Adds the Avocet box of the C struct record `record` and of its nested structs to `out`.
    fn c_record_boxes(
        &self,
        record: &avocet_ffi::CRecord,
        out: &mut std::collections::BTreeMap<String, CRecordBox>,
    ) -> Option<()> {
        if out.contains_key(&record.name) {
            return Some(());
        }
        let ty = Ty::Named {
            name: record.name.clone(),
            args: Vec::new(),
        };
        let layout = self.value_layouts.record_layout(&ty).ok()?;
        let field_tys = self.value_layouts.record_field_types(&ty).ok()?;
        if field_tys.len() != record.fields.len() {
            return None;
        }
        let mut fields = Vec::with_capacity(field_tys.len());
        for (((_, part), field_ty), offset) in record
            .fields
            .iter()
            .zip(&field_tys)
            .zip(&layout.field_offsets)
        {
            if let avocet_ffi::CPart::Nested(inner) = part {
                self.c_record_boxes(inner, out)?;
            }
            let size = self.value_layouts.memory_layout(field_ty).ok()?.size;
            fields.push((*offset as u64, size as u64));
        }
        out.insert(
            record.name.clone(),
            CRecordBox {
                size: layout.size as u64,
                align: layout.align as u64,
                fields,
            },
        );
        Some(())
    }
}
