//! Target-independent value and memory layouts shared by the compiler backends.
//!
//! Memory layout describes bytes inside records and collection buffers. Value representation
//! describes a value while it is in SSA or a local. ABI lowering is deliberately a separate
//! decision because targets may pass the same representation differently.

use std::collections::HashMap;

use crate::{HirStruct, Ty};

/// Byte offset of the first payload in the heap box of an enum, `Optional` or `Result`, after
/// the 8-byte tag.
pub const BOX_PAYLOAD_OFFSET: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryLayout {
    pub size: usize,
    pub align: usize,
    pub field_offsets: Vec<usize>,
    pub stride: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueRepresentation {
    Unit,
    Word,
    TwoWords,
    Indirect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbiLowering {
    Ignore,
    DirectWord,
    DirectTwoWords,
    Indirect,
}

/// Whether an optional keeps its payload's own representation, with zero for `none`:
/// `std.arena.Id<T>?` (a live id has a non-zero pool identity) and `ffi.Ptr<T>?` (null).
/// Every other optional is null or a pointer to a heap box that owns its payload slot, whatever
/// the payload is, so its box is reference counted even when the payload is not.
pub fn is_niche_optional(ty: &Ty) -> bool {
    matches!(ty, Ty::Optional(inner) if matches!(
        inner.named_type_name(),
        Some("std.arena.Id" | avocet_ffi::FFI_PTR)
    ))
}

/// Returns `true` if values of type `ty` are heap-managed under Perceus RC.
///
/// Stack scalars (`i8..i64`, `u8..u64`, `f32`, `f64`, `bool`, `()`, `!`) never require RC.
pub fn needs_rc(ty: &Ty) -> bool {
    match ty {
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
        | Ty::Bool
        | Ty::Unit
        | Ty::Error => false,
        // `std.arena.Id<T>` is an inline pool identity and slot handle. It owns no heap object,
        // so it needs no RC (docs/design/memory/pool-and-handle.md).
        Ty::Named { name, .. } if name == "std.arena.Id" => false,
        Ty::Named { name, .. } if matches!(name.as_str(), "TaskScope" | "TaskHandle") => false,
        // Week 50 `std.time.Duration` / `Instant` are signed / monotonic nanosecond counts.
        Ty::Named { name, .. } if name == "std.time.Duration" || name == "std.time.Instant" => {
            false
        }
        // RFC-0004 FFI handles are raw machine words, never Perceus-managed: `ffi.Ptr<T>` and
        // `ffi.View<T>` point at foreign-owned memory, `ffi.CStr` borrows a pinned `str`, and
        // `ffi.PinGuard<T>` is the pinned address: it holds no reference, and the runtime parks
        // the object if its last owner drops before `release()`.
        Ty::Named { name, .. } if name.starts_with("ffi.") => false,
        // Opaque C handles (`c:sqlite3.h.sqlite3`) are only ever reached through `ffi.Ptr`, so a
        // C type that is a value is a `c_layout` struct (`c:point.h.Point`, FFI-6): a record
        // like any other. Python stub types stay unmanaged.
        Ty::Named { name, .. }
            if avocet_ffi::is_foreign_module(name)
                && !name.starts_with(avocet_ffi::C_MODULE_PREFIX) =>
        {
            false
        }
        // RFC-0004 짠3 Python handles: `py.Object` owns a CPython reference and `PyError` a boxed
        // exception record. The native layout releases both through the Python runtime.
        Ty::Str | Ty::List(_) | Ty::Map { .. } | Ty::Named { .. } | Ty::Fn { .. } => true,
        // `Some`/`Ok`/`Err` allocate a tagged box whatever the payload is. The box is owned
        // separately from its payload: a payload Perceus does not count (`Duration?`) still
        // leaves a box to release. Only a niche optional has no box.
        // The address of a variable that its owner keeps.
        Ty::Mut(_) => false,
        Ty::Optional(_) => !is_niche_optional(ty),
        Ty::Result { .. } => true,
        // Code generation allocates every non-empty tuple, even one of scalars.
        Ty::Tuple(elems) => !elems.is_empty(),
    }
}

#[derive(Clone, Debug)]
pub struct ValueLayouts<'a> {
    structs: HashMap<&'a str, &'a HirStruct>,
}

impl<'a> ValueLayouts<'a> {
    pub fn new(structs: &'a [HirStruct]) -> Self {
        Self {
            structs: structs.iter().map(|s| (s.name.as_str(), s)).collect(),
        }
    }

    /// The definition of the record named `name`.
    pub fn struct_def(&self, name: &str) -> Option<&'a HirStruct> {
        self.structs.get(name).copied()
    }

    pub fn memory_layout(&self, ty: &Ty) -> Result<MemoryLayout, String> {
        self.value_memory_layout(ty)
    }

    /// Layout of the inline payload of a tuple or named record.
    pub fn record_layout(&self, ty: &Ty) -> Result<MemoryLayout, String> {
        let fields = self.record_field_types(ty)?;
        self.aggregate(fields.iter().collect())
    }

    /// Field types of a tuple or named record after applying its generic arguments.
    pub fn record_field_types(&self, ty: &Ty) -> Result<Vec<Ty>, String> {
        Ok(match ty {
            Ty::Tuple(fields) => fields.clone(),
            Ty::Named { name, args } => {
                let def = self
                    .structs
                    .get(name.as_str())
                    .ok_or_else(|| format!("no record definition for '{name}'"))?;
                let subst: HashMap<String, Ty> = def
                    .generic_params
                    .iter()
                    .cloned()
                    .zip(args.iter().cloned())
                    .collect();
                def.fields
                    .iter()
                    .map(|field| field.ty.substitute(&subst))
                    .collect()
            }
            _ => return Err(format!("{ty} has no inline record fields")),
        })
    }

    pub fn value_representation(&self, ty: &Ty) -> ValueRepresentation {
        match ty {
            Ty::Unit => ValueRepresentation::Unit,
            Ty::Named { name, .. } if name == "std.arena.Id" => ValueRepresentation::TwoWords,
            Ty::Tuple(_) => ValueRepresentation::Indirect,
            Ty::Named { name, .. } if self.structs.contains_key(name.as_str()) => {
                ValueRepresentation::Indirect
            }
            Ty::List(_) | Ty::Map { .. } | Ty::Str | Ty::Fn { .. } | Ty::Mut(_) => {
                ValueRepresentation::Word
            }
            Ty::Optional(inner) if matches!(inner.as_ref(), Ty::Named { name, .. } if name == "std.arena.Id") => {
                ValueRepresentation::TwoWords
            }
            _ => ValueRepresentation::Word,
        }
    }

    pub fn abi_lowering(&self, ty: &Ty) -> AbiLowering {
        match self.value_representation(ty) {
            ValueRepresentation::Unit => AbiLowering::Ignore,
            ValueRepresentation::Word => AbiLowering::DirectWord,
            ValueRepresentation::TwoWords => AbiLowering::DirectTwoWords,
            ValueRepresentation::Indirect => AbiLowering::Indirect,
        }
    }

    pub fn field_offset(&self, ty: &Ty, index: usize) -> Result<usize, String> {
        self.record_layout(ty)?
            .field_offsets
            .get(index)
            .copied()
            .ok_or_else(|| format!("field index {index} is out of range for {ty}"))
    }

    pub fn element_stride(&self, ty: &Ty) -> Result<usize, String> {
        self.memory_layout(ty).map(|layout| layout.stride)
    }

    fn value_memory_layout(&self, ty: &Ty) -> Result<MemoryLayout, String> {
        let scalar = |size: usize, align: usize| MemoryLayout {
            size,
            align,
            field_offsets: Vec::new(),
            stride: align_up(size.max(1), align),
        };
        Ok(match ty {
            Ty::Unit => scalar(0, 1),
            Ty::Bool | Ty::I8 | Ty::U8 => scalar(1, 1),
            Ty::I16 | Ty::U16 => scalar(2, 2),
            Ty::I32 | Ty::U32 | Ty::F32 => scalar(4, 4),
            Ty::I64
            | Ty::U64
            | Ty::F64
            | Ty::Str
            | Ty::List(_)
            | Ty::Map { .. }
            | Ty::Fn { .. }
            | Ty::Mut(_) => scalar(8, 8),
            Ty::Named { name, .. } if name == "std.arena.Id" => scalar(16, 8),
            Ty::Optional(inner) if matches!(inner.as_ref(), Ty::Named { name, .. } if name == "std.arena.Id") => {
                self.value_memory_layout(inner)?
            }
            // Boxed optionals/results, tuples and user records are one pointer-sized value when
            // stored in another aggregate. Their payload layout is computed separately.
            Ty::Optional(_) | Ty::Result { .. } | Ty::Tuple(_) | Ty::Named { .. } => scalar(8, 8),
            // Lists are pointers as values. Their element buffer uses this type's own layout.
            _ => scalar(8, 8),
        })
    }

    /// Byte size of the heap-allocated tagged box for a non-niche `Optional` or `Result`
    /// (`8 + round_up(max_payload_size, 8)`, alignment 8).
    ///
    /// Returns `16` for 0..=8 byte payloads (`avocet_tagged_new1`) and `24` for 9..=16 byte
    /// payloads (`avocet_tagged_alloc(tag, 2)`), matching RFC-0025 §2.
    pub fn tagged_box_size(&self, ty: &Ty) -> Result<usize, String> {
        let check_payload = |payload: &Ty| -> Result<usize, String> {
            let layout = self.memory_layout(payload)?;
            if layout.align > 8 {
                return Err(format!(
                    "tagged payload '{payload}' requires alignment {} > 8",
                    layout.align
                ));
            }
            if layout.size > 16 {
                return Err(format!(
                    "tagged payload '{payload}' requires {} bytes (max 16 bytes)",
                    layout.size
                ));
            }
            Ok(layout.size)
        };
        let max_payload = match ty {
            Ty::Optional(_) if is_niche_optional(ty) => {
                return Err(format!("niche optional '{ty}' is not heap-boxed"));
            }
            Ty::Optional(inner) => check_payload(inner)?,
            Ty::Result { ok, err } => check_payload(ok)?.max(check_payload(err)?),
            other => {
                return Err(format!("'{other}' is not an Optional or Result tagged box"));
            }
        };
        Ok(BOX_PAYLOAD_OFFSET + align_up(max_payload.max(1), 8))
    }

    /// Layout of the heap box of one enum variant holding `payloads`: an 8-byte tag, then each
    /// payload in declaration order in whole 8-byte words (RFC-0025 section 2). Offsets are from the
    /// start of the box. A payload narrower than a word still takes one, and `Id<T>` and
    /// `Id<T>?` take two.
    pub fn enum_box_layout(&self, payloads: &[Ty]) -> Result<MemoryLayout, String> {
        let mut offsets = Vec::with_capacity(payloads.len());
        let mut size = BOX_PAYLOAD_OFFSET;
        for payload in payloads {
            let layout = self.memory_layout(payload)?;
            if layout.align > 8 {
                return Err(format!(
                    "enum payload '{payload}' requires alignment {} > 8",
                    layout.align
                ));
            }
            offsets.push(size);
            size += align_up(layout.size.max(1), 8);
        }
        Ok(MemoryLayout {
            size,
            align: 8,
            field_offsets: offsets,
            stride: size,
        })
    }

    fn aggregate(&self, fields: Vec<&Ty>) -> Result<MemoryLayout, String> {
        let mut offsets = Vec::with_capacity(fields.len());
        let mut size = 0;
        let mut align = 1;
        for field in fields {
            let layout = self.value_memory_layout(field)?;
            size = align_up(size, layout.align);
            offsets.push(size);
            size += layout.size;
            align = align.max(layout.align);
        }
        size = align_up(size.max(1), align);
        Ok(MemoryLayout {
            size,
            align,
            field_offsets: offsets,
            stride: align_up(size, align),
        })
    }
}

fn align_up(value: usize, align: usize) -> usize {
    value.div_ceil(align) * align
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HirStructField, StructId};
    use avocet_diag::ByteSpan;

    #[test]
    fn preserves_word_layout_and_aligns_wide_values() {
        let layouts = ValueLayouts::new(&[]);
        assert_eq!(layouts.memory_layout(&Ty::I64).unwrap().size, 8);
        assert_eq!(layouts.memory_layout(&Ty::I64).unwrap().align, 8);
        let id = Ty::Named {
            name: "std.arena.Id".into(),
            args: vec![Ty::I64],
        };
        let layout = layouts.memory_layout(&id).unwrap();
        assert_eq!((layout.size, layout.align, layout.stride), (16, 8, 16));
        assert_eq!(layouts.abi_lowering(&id), AbiLowering::DirectTwoWords);
        assert_eq!(layouts.element_stride(&id).unwrap(), 16);
        let id_optional = Ty::Optional(Box::new(id));
        assert_eq!(layouts.memory_layout(&id_optional).unwrap().stride, 16);
        assert_eq!(
            layouts.value_representation(&id_optional),
            ValueRepresentation::TwoWords
        );
        assert_eq!(
            layouts
                .memory_layout(&Ty::Optional(Box::new(Ty::Str)))
                .unwrap()
                .stride,
            8
        );
        assert_eq!(
            layouts
                .tagged_box_size(&Ty::Optional(Box::new(Ty::Str)))
                .unwrap(),
            16
        );
        assert_eq!(
            layouts
                .tagged_box_size(&Ty::Optional(Box::new(Ty::Unit)))
                .unwrap(),
            16
        );
        let nested_id_opt = Ty::Optional(Box::new(id_optional.clone()));
        assert_eq!(layouts.tagged_box_size(&nested_id_opt).unwrap(), 24);
        assert_eq!(
            layouts
                .tagged_box_size(&Ty::Optional(Box::new(nested_id_opt)))
                .unwrap(),
            16
        );
        let id_ok_result = Ty::Result {
            ok: Box::new(Ty::Named {
                name: "std.arena.Id".into(),
                args: vec![Ty::I64],
            }),
            err: Box::new(Ty::Str),
        };
        assert_eq!(layouts.tagged_box_size(&id_ok_result).unwrap(), 24);
        let id_err_result = Ty::Result {
            ok: Box::new(Ty::I64),
            err: Box::new(id_optional.clone()),
        };
        assert_eq!(layouts.tagged_box_size(&id_err_result).unwrap(), 24);
        assert!(layouts.tagged_box_size(&id_optional).is_err());
    }

    #[test]
    fn enum_payload_offsets_accumulate_whole_words() {
        let layouts = ValueLayouts::new(&[]);
        let id = Ty::Named {
            name: "std.arena.Id".into(),
            args: vec![Ty::Str],
        };
        let id_optional = Ty::Optional(Box::new(id.clone()));
        let offsets = |payloads: &[Ty]| {
            let layout = layouts.enum_box_layout(payloads).unwrap();
            (layout.field_offsets, layout.size)
        };
        assert_eq!(offsets(&[]), (vec![], 8));
        assert_eq!(
            offsets(&[Ty::Bool, Ty::F32, Ty::Unit, Ty::Str]),
            (vec![8, 16, 24, 32], 40)
        );
        assert_eq!(
            offsets(&[Ty::Str, id, Ty::I8, id_optional, Ty::I64]),
            (vec![8, 16, 32, 40, 56], 64)
        );
    }

    #[test]
    fn generic_record_offsets_use_instantiated_field_layouts() {
        let structs = vec![HirStruct {
            id: StructId(0),
            is_pub: false,
            name: "Record".into(),
            generic_params: vec!["T".into()],
            fields: vec![
                HirStructField {
                    is_pub: false,
                    name: "value".into(),
                    ty: Ty::Named {
                        name: "T".into(),
                        args: Vec::new(),
                    },
                    default: None,
                    span: ByteSpan::default(),
                },
                HirStructField {
                    is_pub: false,
                    name: "id".into(),
                    ty: Ty::Named {
                        name: "std.arena.Id".into(),
                        args: vec![Ty::Named {
                            name: "T".into(),
                            args: Vec::new(),
                        }],
                    },
                    default: None,
                    span: ByteSpan::default(),
                },
            ],
            invariants: Vec::new(),
            span: ByteSpan::default(),
        }];
        let layouts = ValueLayouts::new(&structs);
        let record = Ty::Named {
            name: "Record".into(),
            args: vec![Ty::I64],
        };
        let layout = layouts.record_layout(&record).unwrap();
        assert_eq!(layout.field_offsets, vec![0, 8]);
        assert_eq!((layout.size, layout.align, layout.stride), (24, 8, 24));
    }

    #[test]
    fn generic_record_fields_substitute_map_and_function_types() {
        let parameter = Ty::Named {
            name: "T".into(),
            args: vec![],
        };
        let fields = vec![
            Ty::Map {
                key: Box::new(Ty::Str),
                value: Box::new(parameter.clone()),
            },
            Ty::Fn {
                params: vec![parameter.clone()],
                ret: Box::new(parameter),
            },
        ];
        let structs = vec![HirStruct {
            id: StructId(0),
            is_pub: false,
            name: "Generic".into(),
            generic_params: vec!["T".into()],
            fields: fields
                .into_iter()
                .enumerate()
                .map(|(index, ty)| HirStructField {
                    is_pub: false,
                    name: format!("field_{index}"),
                    ty,
                    default: None,
                    span: ByteSpan::default(),
                })
                .collect(),
            invariants: vec![],
            span: ByteSpan::default(),
        }];
        let ty = Ty::Named {
            name: "Generic".into(),
            args: vec![Ty::I64],
        };
        assert_eq!(
            ValueLayouts::new(&structs).record_field_types(&ty).unwrap(),
            vec![
                Ty::Map {
                    key: Box::new(Ty::Str),
                    value: Box::new(Ty::I64)
                },
                Ty::Fn {
                    params: vec![Ty::I64],
                    ret: Box::new(Ty::I64)
                },
            ]
        );
    }

    #[test]
    fn nested_generic_options_tuples_and_strides_are_deterministic() {
        let generic = |name: &str| Ty::Named {
            name: name.into(),
            args: Vec::new(),
        };
        let id = |inner| Ty::Named {
            name: "std.arena.Id".into(),
            args: vec![inner],
        };
        let structs = vec![
            HirStruct {
                id: StructId(0),
                is_pub: false,
                name: "Inner".into(),
                generic_params: vec!["T".into()],
                fields: vec![HirStructField {
                    is_pub: false,
                    name: "value".into(),
                    ty: Ty::Optional(Box::new(id(generic("T")))),
                    default: None,
                    span: ByteSpan::default(),
                }],
                invariants: Vec::new(),
                span: ByteSpan::default(),
            },
            HirStruct {
                id: StructId(1),
                is_pub: false,
                name: "Outer".into(),
                generic_params: vec!["U".into()],
                fields: vec![
                    HirStructField {
                        is_pub: false,
                        name: "head".into(),
                        ty: generic("U"),
                        default: None,
                        span: ByteSpan::default(),
                    },
                    HirStructField {
                        is_pub: false,
                        name: "inner".into(),
                        ty: Ty::Named {
                            name: "Inner".into(),
                            args: vec![Ty::Optional(Box::new(generic("U")))],
                        },
                        default: None,
                        span: ByteSpan::default(),
                    },
                    HirStructField {
                        is_pub: false,
                        name: "ids".into(),
                        ty: Ty::List(Box::new(id(generic("U")))),
                        default: None,
                        span: ByteSpan::default(),
                    },
                ],
                invariants: Vec::new(),
                span: ByteSpan::default(),
            },
        ];
        let layouts = ValueLayouts::new(&structs);
        let outer = Ty::Named {
            name: "Outer".into(),
            args: vec![Ty::I32],
        };
        let fields = layouts.record_field_types(&outer).unwrap();
        assert_eq!(fields[0], Ty::I32);
        assert_eq!(
            fields[1],
            Ty::Named {
                name: "Inner".into(),
                args: vec![Ty::Optional(Box::new(Ty::I32))],
            }
        );
        assert_eq!(fields[2], Ty::List(Box::new(id(Ty::I32))));
        let outer_layout = layouts.record_layout(&outer).unwrap();
        assert_eq!(outer_layout.field_offsets, [0, 8, 16]);
        assert_eq!(
            (outer_layout.size, outer_layout.align, outer_layout.stride),
            (24, 8, 24)
        );
        assert_eq!(outer_layout, layouts.record_layout(&outer).unwrap());

        let inner = Ty::Named {
            name: "Inner".into(),
            args: vec![Ty::Optional(Box::new(Ty::I32))],
        };
        let inner_layout = layouts.record_layout(&inner).unwrap();
        assert_eq!(inner_layout.field_offsets, [0]);
        assert_eq!(
            (inner_layout.size, inner_layout.align, inner_layout.stride),
            (16, 8, 16)
        );

        let tuple = Ty::Tuple(vec![Ty::U32, Ty::Optional(Box::new(id(Ty::I64))), Ty::F32]);
        let tuple_layout = layouts.record_layout(&tuple).unwrap();
        assert_eq!(tuple_layout.field_offsets, [0, 8, 24]);
        assert_eq!(
            (tuple_layout.size, tuple_layout.align, tuple_layout.stride),
            (32, 8, 32)
        );
        assert_eq!(layouts.memory_layout(&Ty::Unit).unwrap().stride, 1);
        assert_eq!(layouts.element_stride(&Ty::Unit).unwrap(), 1);
    }

    #[test]
    fn legacy_word_only_records_keep_their_eight_byte_field_layout() {
        let structs = vec![HirStruct {
            id: StructId(0),
            is_pub: false,
            name: "LegacyWords".into(),
            generic_params: Vec::new(),
            fields: vec![Ty::I64, Ty::F64, Ty::Str, Ty::List(Box::new(Ty::U8))]
                .into_iter()
                .enumerate()
                .map(|(index, ty)| HirStructField {
                    is_pub: false,
                    name: format!("field_{index}"),
                    ty,
                    default: None,
                    span: ByteSpan::default(),
                })
                .collect(),
            invariants: Vec::new(),
            span: ByteSpan::default(),
        }];
        let ty = Ty::Named {
            name: "LegacyWords".into(),
            args: Vec::new(),
        };
        let layout = ValueLayouts::new(&structs).record_layout(&ty).unwrap();
        assert_eq!(layout.field_offsets, [0, 8, 16, 24]);
        assert_eq!((layout.size, layout.align, layout.stride), (32, 8, 32));
    }
}
