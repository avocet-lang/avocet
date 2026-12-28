//! Place reads/writes, operand lowering, drops, and copy-on-write for MIR → `avocet` MLIR lowering.

use std::collections::HashSet;

use avocet_hir::Ty;
use avocet_mir::{MirCfgArg, MirCfgBody, MirInst, MirOperand, MirPlace, MirRvalue};

use super::consts::{find_const, literal_word};
use super::descriptors::release_layout;
use super::layout::{int_signed, operand_symbolic_name, place_symbolic_name};
use super::slots::place_root_slot;
use super::{Displaced, FnLowerer, SlotKey, ty_to_mlir};
use crate::dialect::{MlirAttr, MlirOp, MlirType, MlirValue};

impl FnLowerer<'_> {
    /// A Map value as MIR reads it: a narrow integer in a word by its signedness, as a list
    /// element is (`widen_int_types`), or for WASM at its width with its sign.
    pub(super) fn read_map_value(
        &mut self,
        value: MlirValue,
        ty: MlirType,
        avo_ty: &Ty,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        if !matches!(ty, MlirType::I8 | MlirType::I16 | MlirType::I32) {
            return (value, ty);
        }
        match int_signed(avo_ty) {
            Some(signed) if !self.wasm => (
                self.coerce_int(value, &ty, &MlirType::I64, Some(signed), ops),
                MlirType::I64,
            ),
            Some(true) if ty != MlirType::I32 => {
                (self.normalize_wasm_signed_load(value, &ty, ops), ty)
            }
            _ => (value, ty),
        }
    }

    /// Releases the heap fields of the record `old` that `token` reuses and that the reusing
    /// `alloc_at` does not keep, as Cranelift's `DropReuse` does (Week 97). Without it, a
    /// unique record reused in place leaks the fields it held.
    pub(super) fn release_reused_fields(
        &mut self,
        cfg: &MirCfgBody,
        token: &MirPlace,
        old: &MirPlace,
        ops: &mut Vec<MlirOp>,
    ) {
        let Some(record) = self.place_avo_ty(old) else {
            return;
        };
        let Ty::Named { name, .. } = &record else {
            return;
        };
        let (Some(names), Ok(types)) = (
            self.struct_fields.get(name),
            self.value_layouts.record_field_types(&record),
        ) else {
            return;
        };
        let preserved: HashSet<&str> = cfg
            .blocks
            .iter()
            .flat_map(|bb| &bb.insts)
            .filter_map(|inst| match inst {
                MirInst::Assign {
                    rvalue:
                        MirRvalue::AllocAt {
                            token: Some(MirOperand::Place(t)),
                            preserved_fields,
                            ..
                        },
                    ..
                } if t == token => Some(preserved_fields),
                _ => None,
            })
            .flatten()
            .map(String::as_str)
            .collect();
        let mut fields = Vec::new();
        for (index, ((field, _), ty)) in names.iter().zip(&types).enumerate() {
            if !avocet_mir::needs_rc(ty) || preserved.contains(field.as_str()) {
                continue;
            }
            let release = if self.wasm {
                Some(ty.to_string())
            } else {
                release_layout(self.value_layouts, self.enum_defs, ty)
            };
            let (Ok(offset), Some(release)) =
                (self.value_layouts.field_offset(&record, index), release)
            else {
                return;
            };
            fields.push((offset, release));
        }
        if fields.is_empty() {
            return;
        }
        let (tok, tok_ty) = self.lower_place_read(token, ops);
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.reuse_release".to_string(),
            result: None,
            operands: vec![(tok, tok_ty)],
            attrs: vec![(
                "fields".to_string(),
                MlirAttr::Str(serde_json::to_string(&fields).unwrap_or_default()),
            )],
        });
    }

    pub(super) fn map_cursor(&self, place: &MirPlace) -> Option<MlirValue> {
        let MirPlace::Temp(id) = place else {
            return None;
        };
        self.map_cursors.get(&id.0).cloned()
    }

    pub(super) fn map_cursor_arg(&self, arg: &MirCfgArg) -> Option<MlirValue> {
        let MirOperand::Place(place) = &arg.operand else {
            return None;
        };
        self.map_cursor(place)
    }

    pub(super) fn map_cursor_index(&self, operand: &MirOperand) -> Option<MlirValue> {
        let MirOperand::Place(MirPlace::Index { base, .. }) = operand else {
            return None;
        };
        self.map_cursor(base)
    }

    pub(super) fn lower_place_read(
        &mut self,
        place: &MirPlace,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        match place {
            MirPlace::Local { id, .. } => self.read_slot_key(SlotKey::Local(id.0), ops),
            MirPlace::Temp(t) => self.read_slot_key(SlotKey::Temp(t.0), ops),
            MirPlace::ReturnSlot => self.read_slot_key(SlotKey::ReturnSlot, ops),
            MirPlace::Field { base, field } => {
                if field == "len" && self.map_cursor(base).is_some() {
                    return self.lower_operand(&MirOperand::ConstInt("0".into()), ops);
                }
                let (base_v, base_ty) = self.lower_place_read(base, ops);
                if self.wasm
                    && self
                        .place_avo_ty(base)
                        .is_some_and(|ty| ty.named_type_name() == Some("std.arena.Id"))
                    && matches!(field.as_str(), "index" | "generation")
                {
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.arena_id_field".into(),
                        result: Some((res.clone(), MlirType::I32)),
                        operands: vec![(base_v, base_ty)],
                        attrs: vec![("field".into(), MlirAttr::Str(field.clone()))],
                    });
                    return (res, MlirType::I32);
                }
                if (self.wasm || self.native_release)
                    && field == "len"
                    && self
                        .place_avo_ty(base)
                        .is_some_and(|ty| ty.named_type_name() == Some("std.arena.Pool"))
                {
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.pool.len".into(),
                        result: Some((res.clone(), MlirType::I64)),
                        operands: vec![(base_v, base_ty)],
                        attrs: vec![],
                    });
                    return (res, MlirType::I64);
                }
                let res = self.fresh_val();
                // `id.index` / `id.generation`: the low word of an `Id<T>` packs
                // `(generation << 32) | index` (Week 97).
                if self.native_release
                    && matches!(field.as_str(), "index" | "generation")
                    && self
                        .place_avo_ty(base)
                        .is_some_and(|ty| ty.named_type_name() == Some("std.arena.Id"))
                {
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.id_part".to_string(),
                        result: Some((res.clone(), MlirType::I64)),
                        operands: vec![(base_v, base_ty)],
                        attrs: vec![("field".to_string(), MlirAttr::Str(field.clone()))],
                    });
                    return (res, MlirType::I64);
                }
                // A map's entry count (Week 97).
                if field == "len" && matches!(self.place_avo_ty(base), Some(Ty::Map { .. })) {
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_len".to_string(),
                        result: Some((res.clone(), MlirType::I64)),
                        operands: vec![(base_v, base_ty)],
                        attrs: vec![],
                    });
                    return (res, MlirType::I64);
                }
                if field == "len"
                    && matches!(
                        base_ty,
                        MlirType::TensorDyn(_)
                            | MlirType::MemRefDyn(_)
                            | MlirType::AvocetList
                            | MlirType::AvocetStr
                    )
                {
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.len".to_string(),
                        result: Some((res.clone(), MlirType::I64)),
                        operands: vec![(base_v, base_ty)],
                        attrs: vec![("base".to_string(), MlirAttr::Str(place_symbolic_name(base)))],
                    });
                    return (res, MlirType::I64);
                }
                let field_ty = self
                    .place_avo_ty(place)
                    .map_or(MlirType::I64, |t| ty_to_mlir(&t));
                // A field of size 0 (`()`) has no bytes to read.
                if self
                    .place_avo_ty(place)
                    .is_some_and(|ty| self.zero_sized(&ty))
                {
                    ops.push(MlirOp::ConstInt {
                        result: res.clone(),
                        value: 0,
                        ty: field_ty.clone(),
                    });
                    return (res, field_ty);
                }
                let mut attrs = Vec::new();
                if let Some(base_avo_ty) = self.place_avo_ty(base)
                    && let Some(offset) = self.field_offset(&base_avo_ty, field)
                {
                    attrs.push(("offset".to_string(), MlirAttr::Int(offset as i64)));
                }
                attrs.push(("field".to_string(), MlirAttr::Str(field.clone())));
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.field_get".to_string(),
                    result: Some((res.clone(), field_ty.clone())),
                    operands: vec![(base_v, base_ty)],
                    attrs,
                });
                // A narrow integer field reads into a word by its signedness, as a list
                // element does: native MIR computes with `i64` bindings (Week 96).
                if self.native_release
                    && matches!(field_ty, MlirType::I8 | MlirType::I16 | MlirType::I32)
                    && let Some(signed) = self.place_avo_ty(place).and_then(|t| int_signed(&t))
                {
                    let wide = self.coerce_int(res, &field_ty, &MlirType::I64, Some(signed), ops);
                    return (wide, MlirType::I64);
                }
                if self.wasm
                    && matches!(field_ty, MlirType::I8 | MlirType::I16)
                    && self.place_avo_ty(place).as_ref().and_then(int_signed) == Some(true)
                {
                    let v = self.normalize_wasm_signed_load(res, &field_ty, ops);
                    return (v, field_ty);
                }
                (res, field_ty)
            }
            MirPlace::Index { base, index, site } => {
                if let Some(cursor) = self.map_cursor(base) {
                    let key_ty = self.place_avo_ty(place).expect("Map iteration key");
                    let ty = ty_to_mlir(&key_ty);
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_iter_key".into(),
                        result: Some((res.clone(), ty.clone())),
                        operands: vec![(cursor, MlirType::AvocetPtr)],
                        attrs: Vec::new(),
                    });
                    return (res, ty);
                }
                let (base_v, base_ty) = self.lower_place_read(base, ops);
                let (idx_v, idx_ty) = self.lower_operand(index, ops);
                let base_avo_ty = self.place_avo_ty(base);
                // Borrowed Map lookup for projections (`m[k].field`, `m[k].0`, `m[k].len`,
                // `m[k].name.len()`, `m[k][0]`): never clones or drops the entry (LLVM-1).
                if (self.native_release || self.wasm)
                    && let Some(Ty::Map { value, .. }) = &base_avo_ty
                    && let Some(attrs) = self.map_value_attrs(value)
                {
                    let res = self.fresh_val();
                    let val_mlir_ty = ty_to_mlir(value);
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_lookup_borrowed".to_string(),
                        result: Some((res.clone(), val_mlir_ty.clone())),
                        operands: vec![(base_v, base_ty), (idx_v, idx_ty)],
                        attrs,
                    });
                    return self.read_map_value(res, val_mlir_ty, value, ops);
                }
                // Emit an explicit check before each array/list load so range propagation can
                // prove and eliminate it when safe.
                ops.push(MlirOp::AvocetBoundsCheck {
                    site: Some(*site),
                    base: base_v.clone(),
                    base_ty: base_ty.clone(),
                    base_name: place_symbolic_name(base),
                    index: idx_v.clone(),
                    index_ty: idx_ty.clone(),
                    index_name: operand_symbolic_name(index),
                });
                let elem_avo_ty = base_avo_ty.as_ref().and_then(|ty| match ty {
                    Ty::List(element) => Some(element.as_ref()),
                    _ => None,
                });
                let elem_ty = match &base_ty {
                    MlirType::TensorDyn(inner) | MlirType::MemRefDyn(inner) => {
                        inner.as_ref().clone()
                    }
                    MlirType::AvocetList => elem_avo_ty.map_or(MlirType::I64, ty_to_mlir),
                    _ => MlirType::I64,
                };
                let attrs = elem_avo_ty
                    .and_then(|ty| self.value_layouts.memory_layout(ty).ok())
                    .map(|layout| {
                        vec![
                            ("elem_size".to_string(), MlirAttr::Int(layout.size as i64)),
                            ("stride".to_string(), MlirAttr::Int(layout.stride as i64)),
                        ]
                    })
                    .unwrap_or_default();
                let res = self.fresh_val();
                // An element of size 0 (`()`) has no bytes to read: after the bounds check its
                // value is the type's only value.
                if elem_avo_ty
                    .and_then(|ty| self.value_layouts.memory_layout(ty).ok())
                    .is_some_and(|layout| layout.size == 0)
                {
                    ops.push(MlirOp::ConstInt {
                        result: res.clone(),
                        value: 0,
                        ty: elem_ty.clone(),
                    });
                    return (res, elem_ty);
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.index_get".to_string(),
                    result: Some((res.clone(), elem_ty.clone())),
                    operands: vec![(base_v, base_ty), (idx_v, idx_ty)],
                    attrs: [
                        attrs,
                        vec![("base".to_string(), MlirAttr::Str(place_symbolic_name(base)))],
                    ]
                    .concat(),
                });
                // Native MIR widens every narrow integer binding to `i64`
                // (`widen_int_types`) and keeps only list elements narrow, so the element
                // read sign- or zero-extends it into a word, as Cranelift's does (Week 95).
                if self.native_release
                    && matches!(elem_ty, MlirType::I8 | MlirType::I16 | MlirType::I32)
                    && let Some(signed) = elem_avo_ty.and_then(int_signed)
                {
                    let wide = self.coerce_int(res, &elem_ty, &MlirType::I64, Some(signed), ops);
                    return (wide, MlirType::I64);
                }
                if self.wasm
                    && matches!(elem_ty, MlirType::I8 | MlirType::I16)
                    && elem_avo_ty.and_then(int_signed) == Some(true)
                {
                    let v = self.normalize_wasm_signed_load(res, &elem_ty, ops);
                    return (v, elem_ty);
                }
                (res, elem_ty)
            }
        }
    }

    pub(super) fn read_slot_key(
        &mut self,
        key: SlotKey,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        if let Some((slot_ptr, ty)) = self.slotted.get(&key).cloned() {
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.load".to_string(),
                result: Some((res.clone(), ty.clone())),
                operands: vec![(slot_ptr, MlirType::AvocetPtr)],
                attrs: Vec::new(),
            });
            if let SlotKey::Local(id) = key
                && self.addr_of_locals.contains(&id)
                && let Some(original @ (Ty::I8 | Ty::I16 | Ty::I32 | Ty::U8 | Ty::U16 | Ty::U32)) =
                    self.avo_tys.get(&key).cloned()
            {
                let narrow_ty = ty_to_mlir(&original);
                let narrow = self.coerce_type(res, &MlirType::I64, &narrow_ty, ops);
                let word = self.coerce_int(
                    narrow,
                    &narrow_ty,
                    &MlirType::I64,
                    int_signed(&original),
                    ops,
                );
                return (word, MlirType::I64);
            }
            if self.wasm
                && matches!(ty, MlirType::I8 | MlirType::I16)
                && match key {
                    SlotKey::ReturnSlot => int_signed(&self.return_avo_ty),
                    _ => self.avo_tys.get(&key).and_then(int_signed),
                } == Some(true)
            {
                let v = self.normalize_wasm_signed_load(res, &ty, ops);
                return (v, ty);
            }
            return (res, ty);
        }
        if let Some(pair) = self.direct_ssa.get(&key).cloned() {
            return pair;
        }
        let ty = self.slot_ty(key);
        let val = self.emit_default_value(&ty, ops);
        (val, ty)
    }

    pub(super) fn write_place(
        &mut self,
        place: &MirPlace,
        val: MlirValue,
        val_ty: MlirType,
        ops: &mut Vec<MlirOp>,
    ) {
        self.write_place_with(place, val, val_ty, Displaced::Unknown, ops);
    }

    pub(super) fn emit_value_drop(
        &self,
        value: MlirValue,
        mty: MlirType,
        ty: &Ty,
        ops: &mut Vec<MlirOp>,
    ) {
        if self.native_release
            && let Some(layout) = release_layout(self.value_layouts, self.enum_defs, ty)
            // A list of plain words whose element is a pointer (`[ffi.Ptr<T>]`) has
            // the MLIR type of a list of boxes, which only its layout tells apart.
            && (!matches!(layout.as_str(), "w" | "s" | "l")
                || (layout == "l" && ty_to_mlir(ty) == MlirType::AvocetList))
        {
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.drop_value".to_string(),
                result: None,
                operands: vec![(value, mty)],
                attrs: vec![
                    ("layout".to_string(), MlirAttr::Str(layout)),
                    ("ty".to_string(), MlirAttr::Str(ty.to_string())),
                ],
            });
        } else {
            let layout = self.value_layouts.record_layout(ty).ok();
            ops.push(MlirOp::AvocetDrop {
                value,
                ty: mty,
                avocet_ty: ty.to_string(),
                payload_size: layout.as_ref().map_or(0, |layout| layout.size),
                payload_align: layout.as_ref().map_or(0, |layout| layout.align),
            });
        }
    }

    /// [`Self::write_place`], saying what becomes of the value a heap field holds.
    pub(super) fn write_place_with(
        &mut self,
        place: &MirPlace,
        val: MlirValue,
        val_ty: MlirType,
        displaced: Displaced,
        ops: &mut Vec<MlirOp>,
    ) {
        // The stored value has the place's Avocet type, so its signedness widens it.
        let signed = self.place_avo_ty(place).and_then(|ty| int_signed(&ty));
        match place {
            MirPlace::Local { id, .. } => {
                let displaced_old = ((self.native_release || self.wasm)
                    && matches!(displaced, Displaced::Release)
                    && self.mut_heap_params.contains(&id.0))
                .then(|| {
                    let avo_ty = self.avo_tys.get(&SlotKey::Local(id.0)).cloned();
                    let old = self.read_slot_key(SlotKey::Local(id.0), ops);
                    (old, avo_ty)
                });
                self.write_slot_key(SlotKey::Local(id.0), val, val_ty, signed, ops);
                if let Some(((old_v, old_ty), Some(avo_ty))) = displaced_old {
                    self.emit_value_drop(old_v, old_ty, &avo_ty, ops);
                }
            }
            MirPlace::Temp(t) => self.write_slot_key(SlotKey::Temp(t.0), val, val_ty, signed, ops),
            MirPlace::ReturnSlot => {
                self.write_slot_key(SlotKey::ReturnSlot, val, val_ty, signed, ops)
            }
            MirPlace::Field { base, field } => {
                // A field of size 0 (`()`) has no bytes to write.
                if self
                    .place_avo_ty(base)
                    .and_then(|record| self.field_avo_ty(&record, field))
                    .is_some_and(|ty| self.zero_sized(&ty))
                {
                    return;
                }
                let (base_v, base_ty) = self.lower_place_read(base, ops);
                let mut attrs = vec![("field".to_string(), MlirAttr::Str(field.clone()))];
                if let Some(base_avo_ty) = self.place_avo_ty(base)
                    && let Some(offset) = self.field_offset(&base_avo_ty, field)
                {
                    attrs.push(("offset".to_string(), MlirAttr::Int(offset as i64)));
                }
                // A heap field takes the owned value and releases the one it displaces
                // (Week 97), as Cranelift's native path does.
                if (self.native_release || self.wasm)
                    && let Some(base_avo_ty) = self.place_avo_ty(base)
                    && let Some(field_ty) = self.field_avo_ty(&base_avo_ty, field)
                    && avocet_mir::needs_rc(&field_ty)
                {
                    match displaced {
                        Displaced::Release => attrs.extend(self.displaced_attr(&field_ty)),
                        Displaced::Kept => {
                            attrs.push(("writeback".to_string(), MlirAttr::Bool(true)));
                        }
                        Displaced::Unknown => {}
                    }
                }
                let (val, val_ty) = match self.place_avo_ty(base) {
                    Some(base_avo_ty) => {
                        self.coerce_to_field(&base_avo_ty, field, val, val_ty, ops)
                    }
                    None => (val, val_ty),
                };
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.field_set".to_string(),
                    result: None,
                    operands: vec![(base_v, base_ty), (val, val_ty)],
                    attrs,
                });
            }
            // `m[k] = v`: the map takes the owned value and a reference to the key, as
            // Cranelift's native path inserts it (Week 97).
            MirPlace::Index { base, index, .. }
                if (self.native_release || self.wasm)
                    && matches!(self.place_avo_ty(base), Some(Ty::Map { .. })) =>
            {
                let (map_v, map_ty) = self.lower_place_read(base, ops);
                let key = self.lower_operand(index, ops);
                let key_str = key.1 == MlirType::AvocetStr;
                let mut attrs = vec![("key_str".to_string(), MlirAttr::Bool(key_str))];
                let (val, val_ty) = match self.place_avo_ty(base) {
                    Some(Ty::Map { value, .. }) => {
                        if let Some(value_attrs) = self.map_value_attrs(&value) {
                            attrs.extend(value_attrs);
                            let expected_ty = ty_to_mlir(&value);
                            let coerced = self.coerce_type(val, &val_ty, &expected_ty, ops);
                            (coerced, expected_ty)
                        } else {
                            (val, val_ty)
                        }
                    }
                    _ => (val, val_ty),
                };
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.map_insert".to_string(),
                    result: None,
                    operands: vec![(map_v, map_ty), key, (val, val_ty)],
                    attrs,
                });
            }
            MirPlace::Index { base, index, site } => {
                let (base_v, base_ty) = self.lower_place_read(base, ops);
                let (idx_v, idx_ty) = self.lower_operand(index, ops);
                let (val, val_ty) = match self.place_avo_ty(base) {
                    Some(Ty::List(element)) => {
                        let expected_ty = ty_to_mlir(&element);
                        let value = self.coerce_type(val, &val_ty, &expected_ty, ops);
                        (value, expected_ty)
                    }
                    _ => (val, val_ty),
                };
                let attrs = self
                    .place_avo_ty(base)
                    .and_then(|ty| match ty {
                        Ty::List(element) => self.value_layouts.memory_layout(&element).ok(),
                        _ => None,
                    })
                    .map(|layout| {
                        vec![
                            ("elem_size".to_string(), MlirAttr::Int(layout.size as i64)),
                            ("stride".to_string(), MlirAttr::Int(layout.stride as i64)),
                        ]
                    })
                    .unwrap_or_default();
                // A heap element is replaced as a heap field is (Week 97).
                let mut attrs = attrs;
                if (self.native_release || self.wasm)
                    && let Some(Ty::List(element)) = self.place_avo_ty(base)
                    // An `ffi.Ptr<T>` is stored like a heap value and releases nothing (`w`).
                    && (avocet_mir::needs_rc(&element)
                        || ty_to_mlir(&element) == MlirType::AvocetObj)
                {
                    match displaced {
                        Displaced::Release => attrs.extend(self.displaced_attr(&element)),
                        Displaced::Kept => {
                            attrs.push(("writeback".to_string(), MlirAttr::Bool(true)));
                        }
                        Displaced::Unknown => {}
                    }
                }
                ops.push(MlirOp::AvocetBoundsCheck {
                    site: Some(*site),
                    base: base_v.clone(),
                    base_ty: base_ty.clone(),
                    base_name: place_symbolic_name(base),
                    index: idx_v.clone(),
                    index_ty: idx_ty.clone(),
                    index_name: operand_symbolic_name(index),
                });
                // An element of size 0 (`()`) has no bytes to write.
                if self
                    .place_avo_ty(base)
                    .and_then(|ty| match ty {
                        Ty::List(element) => self.value_layouts.memory_layout(&element).ok(),
                        _ => None,
                    })
                    .is_some_and(|layout| layout.size == 0)
                {
                    return;
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.index_set".to_string(),
                    result: None,
                    operands: vec![(base_v, base_ty), (idx_v, idx_ty), (val, val_ty)],
                    attrs: [
                        attrs,
                        vec![("base".to_string(), MlirAttr::Str(place_symbolic_name(base)))],
                    ]
                    .concat(),
                });
            }
        }
    }

    fn write_slot_key(
        &mut self,
        key: SlotKey,
        val: MlirValue,
        val_ty: MlirType,
        signed: Option<bool>,
        ops: &mut Vec<MlirOp>,
    ) {
        if let Some((slot_ptr, slot_ty)) = self.slotted.get(&key).cloned() {
            let store_val = self.coerce_int(val, &val_ty, &slot_ty, signed, ops);
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.store".to_string(),
                result: None,
                operands: vec![(store_val, slot_ty), (slot_ptr, MlirType::AvocetPtr)],
                attrs: Vec::new(),
            });
        } else {
            self.direct_ssa.insert(key, (val, val_ty));
        }
    }

    pub(super) fn lower_operand(
        &mut self,
        op: &MirOperand,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        self.lower_typed_operand(op, None, ops)
    }

    pub(super) fn lower_typed_operand(
        &mut self,
        op: &MirOperand,
        expected: Option<&MlirType>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        match op {
            MirOperand::Place(place) => self.lower_place_read(place, ops),
            MirOperand::ConstInt(raw) | MirOperand::ConstU64(raw) => {
                let cleaned: String = raw.chars().filter(|&c| c != '_').collect();
                let v = literal_word(&cleaned);
                let res = self.fresh_val();
                ops.push(MlirOp::ConstInt {
                    result: res.clone(),
                    value: v,
                    ty: MlirType::I64,
                });
                (res, MlirType::I64)
            }
            MirOperand::ConstFloat(raw) | MirOperand::ConstFloat32(raw) => {
                let res = self.fresh_val();
                let ty = if matches!(op, MirOperand::ConstFloat32(_)) {
                    MlirType::F32
                } else {
                    MlirType::F64
                };
                ops.push(MlirOp::ConstFloat {
                    result: res.clone(),
                    raw: raw.clone(),
                    ty: ty.clone(),
                });
                (res, ty)
            }
            MirOperand::ConstBool(b) => {
                let res = self.fresh_val();
                ops.push(MlirOp::ConstBool {
                    result: res.clone(),
                    value: *b,
                });
                (res, MlirType::I1)
            }
            MirOperand::ConstStr(s) => {
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.const_str".to_string(),
                    result: Some((res.clone(), MlirType::AvocetStr)),
                    operands: Vec::new(),
                    attrs: vec![("value".to_string(), MlirAttr::Str(s.clone()))],
                });
                (res, MlirType::AvocetStr)
            }
            MirOperand::ConstNone => {
                let res = self.fresh_val();
                let ty = expected.cloned().unwrap_or(MlirType::AvocetObj);
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.const_none".to_string(),
                    result: Some((res.clone(), ty.clone())),
                    operands: Vec::new(),
                    attrs: Vec::new(),
                });
                (res, ty)
            }
            MirOperand::ConstUnit => {
                let res = self.fresh_val();
                ops.push(MlirOp::ConstInt {
                    result: res.clone(),
                    value: 0,
                    ty: MlirType::I64,
                });
                (res, MlirType::I64)
            }
            MirOperand::ConstRef { name, decl_span } => {
                if let Some(literal) = find_const(self.const_literals, name, *decl_span) {
                    return self.lower_typed_operand(&literal.clone(), expected, ops);
                }
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.const_ref".to_string(),
                    result: Some((res.clone(), MlirType::I64)),
                    operands: Vec::new(),
                    attrs: vec![("name".to_string(), MlirAttr::Str(name.clone()))],
                });
                (res, MlirType::I64)
            }
            MirOperand::FnRef { name, .. } => {
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.fn_ref".to_string(),
                    result: Some((res.clone(), MlirType::AvocetPtr)),
                    operands: Vec::new(),
                    attrs: vec![("callee".to_string(), MlirAttr::Str(name.clone()))],
                });
                (res, MlirType::AvocetPtr)
            }
            MirOperand::EnumVariant { name, .. } => {
                let res = self.fresh_val();
                let mut attrs = vec![("variant".to_string(), MlirAttr::Str(name.clone()))];
                // Native Release builds the box as Cranelift does: `avocet_tagged_alloc(tag, 0)`.
                if self.native_release
                    && let Some((tag, _)) = self.native_enum_variant(name, 0, None)
                {
                    attrs.push(("tag".to_string(), MlirAttr::Int(tag)));
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.enum_variant".to_string(),
                    result: Some((res.clone(), MlirType::AvocetObj)),
                    operands: Vec::new(),
                    attrs,
                });
                (res, MlirType::AvocetObj)
            }
        }
    }

    pub(super) fn lower_wasm_mut_arg(
        &mut self,
        arg: &avocet_mir::MirCfgArg,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        match &arg.operand {
            MirOperand::Place(place @ (MirPlace::Local { .. } | MirPlace::Temp(_))) => {
                if let Some(key) = place_root_slot(place)
                    && let Some((slot, _)) = self.slotted.get(&key)
                {
                    return (slot.clone(), MlirType::AvocetPtr);
                }
            }
            MirOperand::Place(MirPlace::Field { base, field }) => {
                if let Some(ty) = self.place_avo_ty(base) {
                    let parent = self.lower_wasm_make_unique(base, &ty, ops);
                    let res = self.fresh_val();
                    let mut attrs = vec![("field".into(), MlirAttr::Str(field.clone()))];
                    if let Some(offset) = self.field_offset(&ty, field) {
                        attrs.push(("offset".into(), MlirAttr::Int(offset as i64)));
                    }
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.borrow_field".into(),
                        result: Some((res.clone(), MlirType::AvocetPtr)),
                        operands: vec![parent],
                        attrs,
                    });
                    return (res, MlirType::AvocetPtr);
                }
            }
            MirOperand::Place(MirPlace::Index { base, index, site }) => {
                if let Some(ty) = self.place_avo_ty(base) {
                    let (list, list_ty) = self.lower_wasm_make_unique(base, &ty, ops);
                    let (index, index_ty) = self.lower_operand(index, ops);
                    ops.push(MlirOp::AvocetBoundsCheck {
                        site: Some(*site),
                        base: list.clone(),
                        base_ty: list_ty.clone(),
                        base_name: place_symbolic_name(base),
                        index: index.clone(),
                        index_ty: index_ty.clone(),
                        index_name: Some(index.0.clone()),
                    });
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.borrow_index".into(),
                        result: Some((res.clone(), MlirType::AvocetPtr)),
                        operands: vec![(list, list_ty), (index, index_ty)],
                        attrs: vec![],
                    });
                    return (res, MlirType::AvocetPtr);
                }
            }
            _ => {}
        }
        let res = self.fresh_val();
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.unsupported_mutable_argument".into(),
            result: Some((res.clone(), MlirType::AvocetPtr)),
            operands: vec![],
            attrs: vec![],
        });
        (res, MlirType::AvocetPtr)
    }

    pub(super) fn lower_wasm_make_unique(
        &mut self,
        receiver: &MirPlace,
        ty: &Ty,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        if let MirPlace::Field { base, .. } | MirPlace::Index { base, .. } = receiver
            && let Some(parent_ty) = self.place_avo_ty(base)
        {
            self.lower_wasm_make_unique(base, &parent_ty, ops);
        }
        let (value, val_ty) = self.lower_place_read(receiver, ops);
        let unique = self.fresh_val();
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.make_unique".into(),
            result: Some((unique.clone(), val_ty.clone())),
            operands: vec![(value, val_ty.clone())],
            attrs: self.make_unique_attrs(ty),
        });
        self.write_place_with(
            receiver,
            unique.clone(),
            val_ty.clone(),
            Displaced::Kept,
            ops,
        );
        (unique, val_ty)
    }
}
