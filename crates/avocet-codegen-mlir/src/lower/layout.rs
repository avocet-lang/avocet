//! Read-only type, layout, and attribute queries for MIR → `avocet` MLIR lowering.
//!
//! No function in this module emits MLIR operations or takes `&mut self`.

use std::collections::HashMap;

use avocet_hir::Ty;
use avocet_mir::{MirOperand, MirPlace};

use super::descriptors::{map_descriptor_attrs, map_value_layout_attrs, release_layout};
use super::{ClosureEnvAttrs, EnumVariantPayloads, FnLowerer, SlotKey, ty_to_mlir};
use crate::dialect::{MlirAttr, MlirType};

/// The `size`, `align` and `field_offset_<i>` attributes of an aggregate of `layout`.
pub(super) fn layout_attrs(layout: &avocet_hir::MemoryLayout) -> Vec<(String, MlirAttr)> {
    let mut attrs = vec![
        ("size".into(), MlirAttr::Int(layout.size as i64)),
        ("align".into(), MlirAttr::Int(layout.align as i64)),
    ];
    attrs.extend(
        layout
            .field_offsets
            .iter()
            .enumerate()
            .map(|(index, offset)| {
                (
                    format!("field_offset_{index}"),
                    MlirAttr::Int(*offset as i64),
                )
            }),
    );
    attrs
}

impl FnLowerer<'_> {
    /// The element `stride` of `avocet.list_push`, which native LLVM needs to push anything
    /// but a word.
    pub(super) fn list_push_attrs(&self, elem: &Ty) -> Vec<(String, MlirAttr)> {
        self.value_layouts
            .memory_layout(elem)
            .map(|layout| {
                vec![
                    ("stride".to_string(), MlirAttr::Int(layout.stride as i64)),
                    ("elem_size".to_string(), MlirAttr::Int(layout.size as i64)),
                ]
            })
            .unwrap_or_default()
    }

    pub(super) fn list_mutation_attrs(&self, elem: &Ty) -> Vec<(String, MlirAttr)> {
        let mut attrs = self.list_push_attrs(elem);
        attrs.retain(|(key, _)| key != "elem_size");
        let size = self
            .value_layouts
            .memory_layout(elem)
            .map_or(8, |layout| layout.size.max(1));
        attrs.push(("elem_size".into(), MlirAttr::Int(size as i64)));
        attrs.push(("elem_rc".into(), MlirAttr::Bool(avocet_mir::needs_rc(elem))));
        attrs.push(("elem_avocet_ty".into(), MlirAttr::Str(elem.to_string())));
        if let Ok(layout) = self.value_layouts.memory_layout(elem) {
            attrs.push(("value_size".into(), MlirAttr::Int(layout.size as i64)));
        }
        if let Ok(size) = self
            .value_layouts
            .tagged_box_size(&Ty::Optional(Box::new(elem.clone())))
        {
            attrs.push(("box_size".into(), MlirAttr::Int(size as i64)));
        }
        attrs.push((
            "elem_ty".into(),
            MlirAttr::Str(ty_to_mlir(elem).to_string()),
        ));
        attrs
    }

    /// Layout attributes of `avocet.make_unique` for a value of type `ty`: its `kind`
    /// (`record`, `tuple`, `list` or `pool`), and for a record or tuple its `words` and the
    /// `heap_mask` of the words that hold heap values (word `i` is bit `i`); for a list whether
    /// its elements are heap values (`elem_rc`).
    pub(super) fn make_unique_attrs(&self, ty: &Ty) -> Vec<(String, MlirAttr)> {
        let mut attrs = vec![("ty".to_string(), MlirAttr::Str(ty.to_string()))];
        let words: Option<Vec<Ty>> = match ty {
            Ty::Tuple(elems) => Some(elems.clone()),
            Ty::Named { name, .. } => self
                .struct_fields
                .get(name)
                .map(|fields| fields.iter().map(|(_, t)| t.clone()).collect()),
            _ => None,
        };
        let kind = match (ty, &words) {
            (Ty::List(elem), _) => {
                attrs.push((
                    "elem_rc".to_string(),
                    MlirAttr::Bool(avocet_mir::needs_rc(elem)),
                ));
                if let Ok(layout) = self.value_layouts.memory_layout(elem) {
                    attrs.push(("stride".into(), MlirAttr::Int(layout.stride as i64)));
                }
                "list"
            }
            (Ty::Map { .. }, _) => "map",
            (Ty::Tuple(_), Some(_)) => "tuple",
            (_, Some(_)) => "record",
            _ => "pool",
        };
        if let Some(words) = words {
            let mask = words
                .iter()
                .take(64)
                .enumerate()
                .filter(|(_, t)| avocet_mir::needs_rc(t))
                .fold(0u64, |m, (i, _)| m | (1 << i));
            attrs.push(("words".to_string(), MlirAttr::Int(words.len() as i64)));
            attrs.push(("heap_mask".to_string(), MlirAttr::Int(mask as i64)));
            if let Ok(layout) = self.value_layouts.record_layout(ty) {
                attrs.push(("size".into(), MlirAttr::Int(layout.size as i64)));
                attrs.push(("align".into(), MlirAttr::Int(layout.align as i64)));
                attrs.extend(
                    layout
                        .field_offsets
                        .iter()
                        .enumerate()
                        .map(|(index, offset)| {
                            (
                                format!("field_offset_{index}"),
                                MlirAttr::Int(*offset as i64),
                            )
                        }),
                );
                if let Ok(field_types) = self.value_layouts.record_field_types(ty) {
                    let rc: Vec<usize> = field_types
                        .iter()
                        .enumerate()
                        .filter(|(_, field_ty)| avocet_mir::needs_rc(field_ty))
                        .filter_map(|(index, _)| layout.field_offsets.get(index).copied())
                        .collect();
                    // `avocet_cow_record` copies whole words and dups the words of a mask:
                    // the native layout in words, when its size and heap fields align to them
                    // (Week 97).
                    let words = layout.size / 8;
                    if layout.size % 8 == 0
                        && (1..=64).contains(&words)
                        && rc.iter().all(|offset| offset % 8 == 0)
                    {
                        let mask = rc.iter().fold(0u64, |m, offset| m | (1 << (offset / 8)));
                        attrs.push(("cow_words".into(), MlirAttr::Int(words as i64)));
                        attrs.push(("cow_mask".into(), MlirAttr::Int(mask as i64)));
                    } else if rc.is_empty() {
                        // No heap field: copied by its size (`avocet_cow_bytes`).
                        attrs.push(("cow_bytes".into(), MlirAttr::Bool(true)));
                    }
                    // Any other layout is copied by its size and `rc_offsets`
                    // (`avocet_cow_layout`), which WASM uses for every layout.
                    let rc_offsets = rc.iter().map(usize::to_string).collect();
                    attrs.push(("rc_offsets".into(), MlirAttr::StrArray(rc_offsets)));
                }
            }
        }
        attrs.push(("kind".to_string(), MlirAttr::Str(kind.to_string())));
        attrs
    }

    /// The tag and payload types of `Enum.Variant` when native Release may build its box:
    /// any concrete enum of this program whose common `ReleasePlan` has a valid native release
    /// layout, including generic and direct, indirect, or mutually recursive enums.
    pub(super) fn native_enum_variant(
        &self,
        name: &str,
        arity: usize,
        expected: Option<&Ty>,
    ) -> Option<(i64, Vec<Ty>)> {
        let (tag, tys, enum_ty) = self.enum_variant_payloads(name, arity, expected)?;
        release_layout(self.value_layouts, self.enum_defs, &enum_ty)?;
        Some((tag as i64, tys))
    }

    /// The tag, payload types and enum type of `Enum.Variant` with `arity` payloads, where
    /// `expected` is the type of the enum value it builds.
    pub(super) fn enum_variant_payloads(
        &self,
        name: &str,
        arity: usize,
        expected: Option<&Ty>,
    ) -> Option<EnumVariantPayloads> {
        let (enum_name, variant) = name.rsplit_once('.')?;
        let def = self.enum_defs.get(enum_name)?;
        // A generic enum takes its type arguments from the instance the call builds (Week 95).
        let args = if def.generic_params.is_empty() {
            Vec::new()
        } else {
            match expected {
                Some(Ty::Named { args, .. }) if args.len() == def.generic_params.len() => {
                    args.clone()
                }
                // A unit variant's box holds only its tag, whatever the type arguments.
                None if arity == 0 => vec![Ty::I64; def.generic_params.len()],
                _ => return None,
            }
        };
        let tag = def.variants.iter().position(|v| v.name == variant)?;
        let tys = def.variant_payloads(tag, &args)?;
        let enum_ty = Ty::Named {
            name: enum_name.to_string(),
            args,
        };
        (tys.len() == arity).then_some((tag, tys, enum_ty))
    }

    /// The field names of the struct variant `Enum.Variant`, in declaration order.
    pub(super) fn struct_variant_fields(&self, name: &str) -> Option<Vec<String>> {
        let (enum_name, variant) = name.rsplit_once('.')?;
        let def = self.enum_defs.get(enum_name)?;
        def.variants.iter().find_map(|v| match &v.kind {
            avocet_hir::HirEnumVariantKind::Struct(fields) if v.name == variant => {
                Some(fields.iter().map(|f| f.name.clone()).collect())
            }
            _ => None,
        })
    }

    /// The `avocet.enum_new` attributes of a box of variant `tag` holding `payloads`.
    pub(super) fn enum_box_attrs(
        &self,
        name: &str,
        tag: i64,
        payloads: &[Ty],
    ) -> Vec<(String, MlirAttr)> {
        let mut attrs = vec![
            ("variant".into(), MlirAttr::Str(name.to_string())),
            ("tag".into(), MlirAttr::Int(tag)),
        ];
        if let Ok(layout) = self.value_layouts.enum_box_layout(payloads) {
            attrs.extend(layout_attrs(&layout));
        }
        attrs
    }

    /// Byte offset of payload `index` of variant `variant` in the box `operand` holds.
    pub(super) fn payload_offset(
        &self,
        operand: &MirOperand,
        variant: usize,
        index: usize,
    ) -> Option<usize> {
        let MirOperand::Place(place) = operand else {
            return None;
        };
        match self.place_avo_ty(place)? {
            Ty::Optional(_) | Ty::Result { .. } => {
                (index == 0).then_some(avocet_hir::BOX_PAYLOAD_OFFSET)
            }
            Ty::Named { name, args } => {
                let payloads = self
                    .enum_defs
                    .get(&name)?
                    .variant_payloads(variant, &args)?;
                let layout = self.value_layouts.enum_box_layout(&payloads).ok()?;
                layout.field_offsets.get(index).copied()
            }
            _ => None,
        }
    }

    /// The layout and release metadata for the closure's captures.
    pub(super) fn closure_env_attrs(
        &self,
        args: &[avocet_mir::MirCfgArg],
    ) -> Option<ClosureEnvAttrs> {
        let captures = args
            .iter()
            .map(|arg| match &arg.operand {
                MirOperand::Place(place) => self.place_avo_ty(place),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        let planner = avocet_mir::ReleasePlanner::new(self.value_layouts, self.enum_defs.values());
        let mut attrs = self.record_layout_attrs(&Ty::Tuple(captures.clone()));
        for (index, ty) in captures.iter().enumerate() {
            if self.wasm {
                let size = self.value_layouts.memory_layout(ty).ok()?.size;
                attrs.extend([
                    (format!("value_size_{index}"), MlirAttr::Int(size as i64)),
                    (
                        format!("capture_type_{index}"),
                        MlirAttr::Str(ty.to_string()),
                    ),
                ]);
                if avocet_mir::needs_rc(ty) {
                    attrs.push((
                        format!("capture_release_{index}"),
                        MlirAttr::Str(ty.to_string()),
                    ));
                }
                continue;
            }
            let (size, align, release) =
                map_descriptor_attrs(self.value_layouts, self.enum_defs, ty)?;
            let pinned = planner.plan(ty).ok()?.is_foreign_buffer();
            attrs.extend([
                (format!("value_size_{index}"), MlirAttr::Int(size as i64)),
                (format!("value_align_{index}"), MlirAttr::Int(align as i64)),
                (format!("value_release_{index}"), MlirAttr::Str(release)),
                (format!("pinned_{index}"), MlirAttr::Bool(pinned)),
            ]);
        }
        Some((captures, attrs))
    }

    pub(super) fn field_offset(&self, record: &Ty, field: &str) -> Option<usize> {
        let index = match record {
            Ty::Tuple(fields) => field.parse::<usize>().ok().filter(|i| *i < fields.len())?,
            Ty::Named { name, .. } => self
                .struct_fields
                .get(name)?
                .iter()
                .position(|(candidate, _)| candidate == field)?,
            _ => return None,
        };
        self.value_layouts.field_offset(record, index).ok()
    }

    /// The `release` attribute of a write that displaces a heap value of type `ty`: its release
    /// encoding, or for WASM `release_ty`, the type whose release plan the emitter has.
    pub(super) fn displaced_attr(&self, ty: &Ty) -> Option<(String, MlirAttr)> {
        if self.wasm {
            return avocet_mir::needs_rc(ty)
                .then(|| ("release_ty".into(), MlirAttr::Str(ty.to_string())));
        }
        let layout = release_layout(self.value_layouts, self.enum_defs, ty)?;
        Some(("release".into(), MlirAttr::Str(layout)))
    }

    /// The attributes a Map operation has for values of type `value`. WASM also needs the box
    /// of an optional result, and whether the values hold references.
    pub(super) fn map_value_attrs(&self, value: &Ty) -> Option<Vec<(String, MlirAttr)>> {
        let (size, align, _) = map_descriptor_attrs(self.value_layouts, self.enum_defs, value)?;
        let mut attrs = map_value_layout_attrs(size, align, value);
        if self.wasm {
            let optional = Ty::Optional(Box::new(value.clone()));
            if !avocet_hir::is_niche_optional(&optional) {
                let box_size = self.value_layouts.tagged_box_size(&optional).ok()?;
                attrs.push(("box_size".into(), MlirAttr::Int(box_size as i64)));
            }
            attrs.push((
                "value_rc".into(),
                MlirAttr::Bool(avocet_mir::needs_rc(value)),
            ));
        }
        Some(attrs)
    }

    pub(super) fn record_layout_attrs(&self, record: &Ty) -> Vec<(String, MlirAttr)> {
        self.value_layouts
            .record_layout(record)
            .map_or_else(|_| Vec::new(), |layout| layout_attrs(&layout))
    }

    /// [`Self::record_layout_attrs`] with `field_offset_<i>` keyed by the position of each
    /// operand in `names`, which follows the literal, not the declaration order.
    pub(super) fn operand_layout_attrs(
        &self,
        record: &Ty,
        names: &[String],
    ) -> Vec<(String, MlirAttr)> {
        let mut attrs: Vec<(String, MlirAttr)> = self
            .record_layout_attrs(record)
            .into_iter()
            .filter(|(key, _)| !key.starts_with("field_offset_"))
            .collect();
        for (index, name) in names.iter().enumerate() {
            if let Some(offset) = self.field_offset(record, name) {
                attrs.push((
                    format!("field_offset_{index}"),
                    MlirAttr::Int(offset as i64),
                ));
            }
        }
        attrs
    }

    /// Whether a value of `ty` occupies no bytes (`()`), so no load or store may touch it.
    pub(super) fn zero_sized(&self, ty: &Ty) -> bool {
        self.value_layouts
            .memory_layout(ty)
            .is_ok_and(|layout| layout.size == 0)
    }

    /// `field_size_<i>` = 0 for each operand in `names` that names a field of size 0. Such a
    /// field's offset may be the next field's or the record's size, so LLVM stores nothing.
    pub(super) fn zero_sized_field_attrs(
        &self,
        record: &Ty,
        names: &[String],
    ) -> Vec<(String, MlirAttr)> {
        names
            .iter()
            .enumerate()
            .filter(|(_, name)| {
                self.field_avo_ty(record, name)
                    .is_some_and(|ty| self.zero_sized(&ty))
            })
            .map(|(index, _)| (format!("field_size_{index}"), MlirAttr::Int(0)))
            .collect()
    }

    /// Avocet type of a place (`local`, `local.field`, `list[i]`), when statically known.
    pub(super) fn place_avo_ty(&self, place: &MirPlace) -> Option<Ty> {
        match place {
            MirPlace::Local { id, .. } => self.avo_tys.get(&SlotKey::Local(id.0)).cloned(),
            MirPlace::Temp(t) => self.avo_tys.get(&SlotKey::Temp(t.0)).cloned(),
            MirPlace::ReturnSlot => Some(self.return_avo_ty.clone()),
            MirPlace::Field { base, field } => match self.place_avo_ty(base)? {
                // `std.arena.Id` fields (`index`, `generation`) are `u32`, and `Pool.len` is `i64`.
                Ty::Named { name, .. }
                    if name == "std.arena.Id"
                        && matches!(field.as_str(), "index" | "generation") =>
                {
                    Some(Ty::U32)
                }
                Ty::Named { name, .. } if name == "std.arena.Pool" && field == "len" => {
                    Some(Ty::I64)
                }
                // A field of a generic record has the type of this instance, not `T`.
                Ty::Named { name, args } if !args.is_empty() => {
                    self.field_avo_ty(&Ty::Named { name, args }, field)
                }
                Ty::Named { name, .. } => self
                    .struct_fields
                    .get(&name)?
                    .iter()
                    .find(|(n, _)| n == field)
                    .map(|(_, ty)| ty.clone()),
                Ty::Tuple(elems) if self.native_release || self.wasm => {
                    elems.get(field.parse::<usize>().ok()?).cloned()
                }
                // `s.len`, `xs.len`, `m.len`: the length reads below.
                Ty::Str | Ty::List(_) | Ty::Map { .. } if field == "len" => Some(Ty::I64),
                _ => None,
            },
            MirPlace::Index { base, .. } => match self.place_avo_ty(base)? {
                Ty::List(inner) => Some(*inner),
                Ty::Map { value, .. } => Some(*value),
                _ => None,
            },
        }
    }

    /// The type of `field` of a value of type `record`, with its type arguments applied.
    pub(super) fn field_avo_ty(&self, record: &Ty, field: &str) -> Option<Ty> {
        let index = match record {
            Ty::Tuple(_) => field.parse::<usize>().ok()?,
            Ty::Named { name, .. } => self
                .struct_fields
                .get(name)?
                .iter()
                .position(|(n, _)| n == field)?,
            _ => return None,
        };
        self.value_layouts
            .record_field_types(record)
            .ok()?
            .into_iter()
            .nth(index)
    }

    /// Whether an integer operand is signed, when its type is known.
    pub(super) fn operand_signed(&self, op: &MirOperand) -> Option<bool> {
        match op {
            MirOperand::ConstInt(_) => Some(true),
            MirOperand::ConstU64(_) => Some(false),
            MirOperand::Place(place) => self.place_avo_ty(place).and_then(|ty| int_signed(&ty)),
            _ => None,
        }
    }

    pub(super) fn wasm_method<'b>(
        named_receivers: &HashMap<String, avocet_hir::LocalId>,
        callee: &'b str,
        args: &'b [avocet_mir::MirCfgArg],
    ) -> Option<(MirPlace, &'b str, &'b [avocet_mir::MirCfgArg])> {
        let (name, method) = callee.rsplit_once('.')?;
        if name.is_empty() {
            let (first, args) = args.split_first()?;
            let MirOperand::Place(receiver) = &first.operand else {
                return None;
            };
            return Some((receiver.clone(), method, args));
        }
        // A dynamic call such as `entry.points.push(value)` is represented in CFG
        // MIR by its dotted name. Recover the field place for copy-on-write and writeback.
        // `o[0].items.push(v)`: an element is indexed by a literal or a named local (Week 97).
        let local = |name: &str| {
            named_receivers.get(name).map(|&id| MirPlace::Local {
                id,
                name: name.to_string(),
            })
        };
        let indexed = |mut place: MirPlace, mut rest: &str| {
            while let Some(inner) = rest.strip_prefix('[') {
                let (index, tail) = inner.split_once(']')?;
                let index = if index.bytes().all(|b| b.is_ascii_digit()) && !index.is_empty() {
                    MirOperand::ConstInt(index.to_string())
                } else if let Some(local_place) = local(index) {
                    MirOperand::Place(local_place)
                } else {
                    let id = index.strip_prefix("_t")?.parse().ok()?;
                    MirOperand::Place(MirPlace::Temp(avocet_mir::TempId(id)))
                };
                place = MirPlace::Index {
                    site: (0, 0),
                    base: Box::new(place),
                    index: Box::new(index),
                };
                rest = tail;
            }
            rest.is_empty().then_some(place)
        };
        let split = |segment: &'b str| segment.split_at(segment.find('[').unwrap_or(segment.len()));
        let mut projections = name.split('.');
        let (root, rest) = split(projections.next()?);
        let place = if let Some(place) = local(root) {
            place
        } else {
            let id = root.strip_prefix("_t")?.parse().ok()?;
            MirPlace::Temp(avocet_mir::TempId(id))
        };
        let mut place = indexed(place, rest)?;
        for segment in projections {
            let (field, rest) = split(segment);
            place = indexed(
                MirPlace::Field {
                    base: Box::new(place),
                    field: field.to_string(),
                },
                rest,
            )?;
        }
        Some((place, method, args))
    }
}

/// Whether an integer type is signed (`None` for any other type).
pub(super) fn int_signed(ty: &Ty) -> Option<bool> {
    match ty {
        Ty::I8 | Ty::I16 | Ty::I32 | Ty::I64 => Some(true),
        Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64 | Ty::Bool => Some(false),
        _ => None,
    }
}

pub(super) fn int_width(ty: &Ty) -> u32 {
    match ty {
        Ty::I8 | Ty::U8 => 8,
        Ty::I16 | Ty::U16 => 16,
        Ty::I32 | Ty::U32 => 32,
        _ => 64,
    }
}

pub(super) fn ensure_int_ty(ty: &MlirType) -> MlirType {
    match ty {
        MlirType::I1 | MlirType::I8 | MlirType::I16 | MlirType::I32 | MlirType::I64 => ty.clone(),
        _ => MlirType::I64,
    }
}

pub(super) fn place_symbolic_name(place: &MirPlace) -> String {
    match place {
        MirPlace::Local { name, .. } => name.clone(),
        MirPlace::Temp(t) => format!("_t{}", t.0),
        MirPlace::ReturnSlot => "_ret".to_string(),
        MirPlace::Field { base, field } => format!("{}.{field}", place_symbolic_name(base)),
        MirPlace::Index { base, .. } => format!("{}[]", place_symbolic_name(base)),
    }
}

pub(super) fn operand_symbolic_name(op: &MirOperand) -> Option<String> {
    match op {
        MirOperand::Place(p) => Some(place_symbolic_name(p)),
        MirOperand::ConstInt(raw) => Some(raw.chars().filter(|&c| c != '_').collect()),
        _ => None,
    }
}
