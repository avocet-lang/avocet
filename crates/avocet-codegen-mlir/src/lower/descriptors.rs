//! `ReleasePlan`, Map, and Pool descriptor encoding for MIR → `avocet` MLIR lowering.

use avocet_hir::{Ty, ValueLayouts};

use super::{EnumDefs, ty_to_mlir};
use crate::dialect::MlirAttr;

/// How a native Release build releases a value of type `ty` (Week 94, RFC-0025), derived directly
/// from the common MIR [`ReleasePlan`](avocet_mir::ReleasePlan), or `None` when unsupported.
/// `w` is a plain word, `s` a string, `l` a list of words, `L` a list of strings, `B(K)` a list
/// of boxes of kind `K`, and `D(K)` a generic list released via `avocet_list_drop_with_drop_at`
/// (ADR-0025 Q1: nested box lists `[[(i64, str)]]`, `[[i64?]]`, `[Map]`, `[Pool]`, etc.). A box
/// kind defines an id (`#n`) that `^n` refers back to in a recursive type:
/// `R#n(SIZE;K@OFFSET,...)` is a record or tuple, `O#n(K)` / `O#n(SIZE;K)` a `T?` box (`none` is
/// null; 16 bytes by default), `X#n(K;K)` / `X#n(SIZE;K;K)` a `Result` box (tag 0 is `Ok`; 16
/// bytes by default) and `E#n(SIZE;K@OFFSET,...|...)` an enum box, a variant like a record. `c` is a function value and `C` a list of them (Week 95). `N` is a list of lists of
/// words, `M` a list of lists of strings, `H` a map and `P` a `std.arena.Pool` (Week 97).
pub(crate) fn release_layout(
    layouts: &ValueLayouts<'_>,
    enums: &EnumDefs,
    ty: &Ty,
) -> Option<String> {
    let plan = avocet_mir::ReleasePlanner::new(layouts, enums.values())
        .plan(ty)
        .ok()?;
    encode_release_plan(layouts, &plan)
}

/// Whether a function value of this signature passes each argument and its result as
/// Cranelift's closure adapters do: in one machine word (including `u64`), or an
/// `std.arena.Id` as an `i128` (Week 97).
pub(crate) fn fn_value_words(params: &[Ty], ret: &Ty) -> bool {
    params.iter().all(avocet_mir::native_callable_value) && avocet_mir::native_callable_value(ret)
}

/// The element type of a `std.arena.Pool<T>`.
pub(super) fn pool_elem(ty: &Ty) -> Option<&Ty> {
    match ty {
        Ty::Named { name, args } if name == "std.arena.Pool" => args.first(),
        _ => None,
    }
}

/// The runtime Map key representation for `ty`. Map values use their concrete descriptor.
pub(super) fn map_key_kind(ty: &Ty) -> Option<avocet_rt::MapKeyKind> {
    use avocet_rt::MapKeyKind;
    Some(match ty {
        Ty::Str => MapKeyKind::String,
        Ty::I64 | Ty::Bool => MapKeyKind::Scalar,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LlvmMapDescriptorSummary {
    pub abi_version: u32,
    pub flags: u32,
    pub size: usize,
    pub align: usize,
    pub has_clone: bool,
    pub has_drop: bool,
}

/// Computes the LLVM `ValueDescriptorV1` summary for a concrete Map value type using the shared
/// MIR `MapValuePlan` and LLVM release encoder.
pub fn llvm_map_descriptor_summary(
    layouts: &ValueLayouts<'_>,
    enums: &[avocet_hir::HirEnum],
    ty: &Ty,
) -> Option<LlvmMapDescriptorSummary> {
    let enum_defs: EnumDefs = enums.iter().map(|e| (e.name.clone(), e.clone())).collect();
    let (size, align, release) = map_descriptor_attrs(layouts, &enum_defs, ty)?;
    let managed = release != "w";
    Some(LlvmMapDescriptorSummary {
        abi_version: 1,
        flags: 0,
        size,
        align,
        has_clone: managed,
        has_drop: managed,
    })
}

pub(super) fn map_descriptor_attrs(
    layouts: &ValueLayouts<'_>,
    enums: &EnumDefs,
    ty: &Ty,
) -> Option<(usize, usize, String)> {
    let plan = avocet_mir::MapValuePlanner::new(layouts, enums.values())
        .plan(ty)
        .ok()?;
    let layout = &plan.root().layout;
    let release = encode_release_plan(layouts, &plan)?;
    let llvm_ty = crate::llvm_lower::mlir_ty_to_llvm_ir(&ty_to_mlir(ty));
    if layout.align == 0 || (!matches!(llvm_ty.as_ref(), "ptr") && release != "w") {
        return None;
    }
    Some((layout.size, layout.align, release))
}

pub(super) fn map_value_layout_attrs(
    size: usize,
    align: usize,
    value_ty: &Ty,
) -> Vec<(String, MlirAttr)> {
    vec![
        ("value_size".into(), MlirAttr::Int(size as i64)),
        ("value_align".into(), MlirAttr::Int(align as i64)),
        ("value_ty".into(), MlirAttr::Type(ty_to_mlir(value_ty))),
    ]
}

/// The attributes `avocet.pool_new` and `avocet.pool.*` carry for a pool of `elem`: the layout and
/// release encoding of its `ValueDescriptorV1`, and how a read boxes it. `None` when LLVM cannot
/// release the element, which leaves the function to Cranelift.
pub(super) fn pool_elem_attrs(
    layouts: &ValueLayouts<'_>,
    enums: &EnumDefs,
    elem: &Ty,
) -> Option<Vec<(String, MlirAttr)>> {
    let (size, align, release) = map_descriptor_attrs(layouts, enums, elem)?;
    let mut attrs = map_value_layout_attrs(size, align, elem);
    attrs.push(("value_release".into(), MlirAttr::Str(release)));
    attrs.push((
        "value_signed".into(),
        MlirAttr::Bool(matches!(elem, Ty::I8 | Ty::I16 | Ty::I32)),
    ));
    attrs.push((
        "niche_optional".into(),
        MlirAttr::Bool(avocet_hir::is_niche_optional(&Ty::Optional(Box::new(
            elem.clone(),
        )))),
    ));
    Some(attrs)
}

/// Whether LLVM can build the `ValueDescriptorV1` of a `Pool<elem>`.
pub(crate) fn pool_elem_supported(layouts: &ValueLayouts<'_>, enums: &EnumDefs, elem: &Ty) -> bool {
    map_descriptor_attrs(layouts, enums, elem).is_some()
}

/// Encode the shared MIR [`ReleasePlan`](avocet_mir::ReleasePlan) graph for the LLVM callback
/// generator. All ownership classification and concrete fields come from MIR.
fn encode_release_plan(
    layouts: &ValueLayouts<'_>,
    plan: &avocet_mir::ReleasePlan,
) -> Option<String> {
    /// The managed `fields` of a record or variant as `K@OFFSET,...`.
    fn encode_fields(
        layouts: &ValueLayouts<'_>,
        plan: &avocet_mir::ReleasePlan,
        fields: &[(usize, usize)],
        stack: &mut Vec<(usize, usize)>,
        next: &mut usize,
    ) -> Option<String> {
        let mut parts = Vec::new();
        for (offset, child) in fields {
            let kind = encode(layouts, plan, *child, stack, next)?;
            if kind != "w" {
                parts.push(format!("{kind}@{offset}"));
            }
        }
        Some(parts.join(","))
    }
    fn encode(
        layouts: &ValueLayouts<'_>,
        plan: &avocet_mir::ReleasePlan,
        id: usize,
        stack: &mut Vec<(usize, usize)>,
        next: &mut usize,
    ) -> Option<String> {
        use avocet_mir::{ReleaseClass, RuntimeRelease};
        if let Some((_, label)) = stack.iter().find(|(node, _)| *node == id) {
            return Some(format!("^{label}"));
        }
        let node = &plan.nodes[id];
        match &node.release {
            ReleaseClass::Trivial => return Some("w".into()),
            ReleaseClass::Runtime(RuntimeRelease::String) => return Some("s".into()),
            ReleaseClass::Runtime(RuntimeRelease::Map) => return Some("H".into()),
            ReleaseClass::Runtime(RuntimeRelease::Pool) => return Some("P".into()),
            ReleaseClass::Runtime(RuntimeRelease::PythonObject) => return Some("o".into()),
            ReleaseClass::Runtime(RuntimeRelease::PythonError) => return Some("e".into()),
            ReleaseClass::Runtime(RuntimeRelease::Tensor) => return Some("t".into()),
            ReleaseClass::Runtime(RuntimeRelease::Database) => return Some("d".into()),
            ReleaseClass::Runtime(RuntimeRelease::Network) => return Some("n".into()),
            ReleaseClass::Runtime(RuntimeRelease::Closure) => {
                return match &node.ty {
                    Ty::Fn { params, ret } if fn_value_words(params, ret) => Some("c".into()),
                    _ => None,
                };
            }
            ReleaseClass::List(child) => {
                let elem = &plan.nodes[*child];
                if elem.ty == Ty::Str {
                    return Some("L".into());
                }
                if matches!(elem.release, ReleaseClass::Trivial) {
                    return Some("l".into());
                }
                if matches!(&elem.ty, Ty::Fn { params, ret } if fn_value_words(params, ret)) {
                    return Some("C".into());
                }
                if let ReleaseClass::List(inner) = elem.release {
                    let inner = &plan.nodes[inner];
                    if inner.ty == Ty::Str {
                        return Some("M".into());
                    }
                    if matches!(inner.release, ReleaseClass::Trivial) {
                        return Some("N".into());
                    }
                }
                let kind = encode(layouts, plan, *child, stack, next)?;
                return Some(
                    if matches!(kind.chars().next(), Some('R' | 'O' | 'X' | 'E' | '^')) {
                        format!("B({kind})")
                    } else {
                        format!("D({kind})")
                    },
                );
            }
            ReleaseClass::Product { .. } | ReleaseClass::Variant { .. } => {}
        }
        let label = *next;
        *next += 1;
        stack.push((id, label));
        let encoded = match &node.release {
            ReleaseClass::Product { fields } => {
                let size = layouts.record_layout(&node.ty).ok()?.size;
                let fields = encode_fields(layouts, plan, fields, stack, next)?;
                Some(format!("R#{label}({size};{fields})"))
            }
            ReleaseClass::Variant { variants } => match &node.ty {
                Ty::Optional(_) => {
                    let size = layouts.tagged_box_size(&node.ty).ok()?;
                    let (_, child) = *variants.get(1)?.fields.first()?;
                    let k = encode(layouts, plan, child, stack, next)?;
                    Some(if size == 16 {
                        format!("O#{label}({k})")
                    } else {
                        format!("O#{label}({size};{k})")
                    })
                }
                Ty::Result { .. } => {
                    let size = layouts.tagged_box_size(&node.ty).ok()?;
                    let (_, ok) = *variants.first()?.fields.first()?;
                    let (_, err) = *variants.get(1)?.fields.first()?;
                    let ok = encode(layouts, plan, ok, stack, next)?;
                    let err = encode(layouts, plan, err, stack, next)?;
                    Some(if size == 16 {
                        format!("X#{label}({ok};{err})")
                    } else {
                        format!("X#{label}({size};{ok};{err})")
                    })
                }
                _ => {
                    let variants = variants
                        .iter()
                        .map(|variant| {
                            let fields =
                                encode_fields(layouts, plan, &variant.fields, stack, next)?;
                            Some(format!("{};{fields}", variant.size))
                        })
                        .collect::<Option<Vec<_>>>()?;
                    Some(format!("E#{label}({})", variants.join("|")))
                }
            },
            _ => unreachable!(),
        };
        stack.pop();
        encoded
    }
    encode(layouts, plan, plan.root, &mut Vec::new(), &mut 0)
}

#[cfg(test)]
mod map_release_plan_tests {
    use avocet_diag::ByteSpan;

    use super::*;

    #[test]
    fn planned_map_release_matches_existing_callback_encoding() {
        let layouts = ValueLayouts::new(&[]);
        let enums = EnumDefs::new();
        let planner = avocet_mir::MapValuePlanner::new(&layouts, enums.values());
        let cases = vec![
            Ty::Bool,
            Ty::F32,
            Ty::Str,
            Ty::List(Box::new(Ty::I64)),
            Ty::List(Box::new(Ty::Str)),
            Ty::List(Box::new(Ty::List(Box::new(Ty::Str)))),
            Ty::Tuple(vec![Ty::I64, Ty::Str]),
            Ty::Optional(Box::new(Ty::Str)),
            Ty::Optional(Box::new(Ty::Optional(Box::new(Ty::Named {
                name: "std.arena.Id".into(),
                args: vec![Ty::I64],
            })))),
            Ty::Result {
                ok: Box::new(Ty::Str),
                err: Box::new(Ty::I64),
            },
            Ty::Result {
                ok: Box::new(Ty::Named {
                    name: "std.arena.Id".into(),
                    args: vec![Ty::I64],
                }),
                err: Box::new(Ty::Str),
            },
            Ty::Map {
                key: Box::new(Ty::Str),
                value: Box::new(Ty::I64),
            },
        ];
        for ty in cases {
            let plan = planner.plan(&ty).unwrap();
            assert_eq!(
                encode_release_plan(&layouts, &plan),
                release_layout(&layouts, &enums, &ty),
                "{ty}"
            );
        }
        // ADR-0025 Q1: nested box lists and lists of Maps/Pools encode as `D(...)`.
        let nested_tuple_list = Ty::List(Box::new(Ty::List(Box::new(Ty::Tuple(vec![
            Ty::I64,
            Ty::Str,
        ])))));
        assert_eq!(
            release_layout(&layouts, &enums, &nested_tuple_list).as_deref(),
            Some("D(B(R#0(16;s@8)))")
        );
        let nested_opt_list = Ty::List(Box::new(Ty::List(Box::new(Ty::Optional(Box::new(
            Ty::I64,
        ))))));
        assert_eq!(
            release_layout(&layouts, &enums, &nested_opt_list).as_deref(),
            Some("D(B(O#0(w)))")
        );
        let map_list = Ty::List(Box::new(Ty::Map {
            key: Box::new(Ty::Str),
            value: Box::new(Ty::I64),
        }));
        assert_eq!(
            release_layout(&layouts, &enums, &map_list).as_deref(),
            Some("D(H)")
        );
        // ADR-0025 Q2: scoped capabilities are rejected inside boxes/containers.
        assert_eq!(
            release_layout(
                &layouts,
                &enums,
                &Ty::Optional(Box::new(Ty::Named {
                    name: "TaskHandle".into(),
                    args: vec![Ty::I64],
                })),
            ),
            None
        );
    }

    #[test]
    fn planned_runtime_handles_have_distinct_release_encodings() {
        let layouts = ValueLayouts::new(&[]);
        let enums = EnumDefs::new();
        let planner = avocet_mir::MapValuePlanner::new(&layouts, enums.values());
        for (name, code) in [
            (avocet_ffi::PY_OBJECT, "o"),
            (avocet_ffi::PY_ERROR, "e"),
            (avocet_hir::ty::TENSOR, "t"),
            ("std.db.Pool", "d"),
            ("std.net.Stream", "n"),
        ] {
            let ty = Ty::Named {
                name: name.into(),
                args: vec![],
            };
            let plan = planner.plan(&ty).unwrap();
            assert_eq!(encode_release_plan(&layouts, &plan).as_deref(), Some(code));
        }
    }

    #[test]
    fn recursive_enum_release_layouts_encode_cycles_and_preserve_list_recursion() {
        use avocet_hir::{
            EnumId, HirEnum, HirEnumVariant, HirEnumVariantKind, HirStruct, HirStructField,
            StructId,
        };

        let named = |name: &str, args: Vec<Ty>| Ty::Named {
            name: name.into(),
            args,
        };
        let field = |name: &str, ty: Ty| HirStructField {
            is_pub: true,
            name: name.into(),
            ty,
            default: None,
            span: ByteSpan::default(),
        };
        let unit_v = |name: &str| HirEnumVariant {
            name: name.into(),
            kind: HirEnumVariantKind::Unit,
            span: ByteSpan::default(),
        };
        let tuple_v = |name: &str, tys: Vec<Ty>| HirEnumVariant {
            name: name.into(),
            kind: HirEnumVariantKind::Tuple(tys),
            span: ByteSpan::default(),
        };

        let op_direct = named("OpDirect", vec![]);
        let op_struct = named("OpStruct", vec![]);
        let node_struct = named("NodeStruct", vec![]);
        let op_list = named("OpList", vec![]);
        let node_list = named("NodeList", vec![]);
        let expr_ty = named("Expr", vec![]);
        let term_ty = named("Term", vec![]);
        let opt_rec = named("OptRec", vec![]);
        let tup_rec = named("TupRec", vec![]);
        let map_rec = named("MapRec", vec![]);
        let ui_node_t = named("UiNode", vec![named("M", vec![])]);
        let chain_t = named("Chain", vec![named("T", vec![])]);
        let poly_t = named("Poly", vec![Ty::List(Box::new(named("T", vec![])))]);

        let structs = vec![
            HirStruct {
                id: StructId(0),
                is_pub: true,
                name: "NodeStruct".into(),
                generic_params: vec![],
                fields: vec![field("op", op_struct.clone()), field("id", Ty::I64)],
                invariants: vec![],
                span: ByteSpan::default(),
            },
            HirStruct {
                id: StructId(1),
                is_pub: true,
                name: "NodeList".into(),
                generic_params: vec![],
                fields: vec![field("op", op_list.clone()), field("id", Ty::I64)],
                invariants: vec![],
                span: ByteSpan::default(),
            },
        ];
        let enum_list = vec![
            HirEnum {
                id: EnumId(0),
                is_pub: true,
                name: "OpDirect".into(),
                generic_params: vec![],
                variants: vec![unit_v("Leaf"), tuple_v("Neg", vec![op_direct.clone()])],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(1),
                is_pub: true,
                name: "OpStruct".into(),
                generic_params: vec![],
                variants: vec![unit_v("Leaf"), tuple_v("Neg", vec![node_struct])],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(2),
                is_pub: true,
                name: "OpList".into(),
                generic_params: vec![],
                variants: vec![
                    unit_v("Leaf"),
                    tuple_v("Add", vec![Ty::List(Box::new(node_list))]),
                ],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(3),
                is_pub: true,
                name: "Expr".into(),
                generic_params: vec![],
                variants: vec![tuple_v("Lit", vec![Ty::I64]), tuple_v("Neg", vec![term_ty])],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(4),
                is_pub: true,
                name: "Term".into(),
                generic_params: vec![],
                variants: vec![unit_v("One"), tuple_v("Wrap", vec![expr_ty.clone()])],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(5),
                is_pub: true,
                name: "OptRec".into(),
                generic_params: vec![],
                variants: vec![
                    unit_v("Leaf"),
                    tuple_v("Next", vec![Ty::Optional(Box::new(opt_rec.clone()))]),
                ],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(6),
                is_pub: true,
                name: "TupRec".into(),
                generic_params: vec![],
                variants: vec![
                    unit_v("Leaf"),
                    tuple_v("Pair", vec![Ty::Tuple(vec![tup_rec.clone(), Ty::I64])]),
                ],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(7),
                is_pub: true,
                name: "MapRec".into(),
                generic_params: vec![],
                variants: vec![
                    unit_v("Leaf"),
                    tuple_v(
                        "Branch",
                        vec![Ty::Map {
                            key: Box::new(Ty::Str),
                            value: Box::new(map_rec.clone()),
                        }],
                    ),
                ],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(8),
                is_pub: true,
                name: "UiNode".into(),
                generic_params: vec!["M".into()],
                variants: vec![
                    tuple_v("Leaf", vec![named("M", vec![])]),
                    tuple_v("Column", vec![Ty::List(Box::new(ui_node_t))]),
                ],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(9),
                is_pub: true,
                name: "Chain".into(),
                generic_params: vec!["T".into()],
                variants: vec![
                    unit_v("Nil"),
                    tuple_v("Cons", vec![named("T", vec![]), chain_t]),
                ],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(10),
                is_pub: true,
                name: "Poly".into(),
                generic_params: vec!["T".into()],
                variants: vec![unit_v("Nil"), tuple_v("More", vec![poly_t])],
                span: ByteSpan::default(),
            },
        ];
        let layouts = ValueLayouts::new(&structs);
        let mut enums = EnumDefs::new();
        for def in enum_list {
            enums.insert(def.name.clone(), def);
        }

        assert_eq!(
            release_layout(&layouts, &enums, &op_direct).as_deref(),
            Some("E#0(8;|16;^0@8)")
        );
        assert_eq!(
            release_layout(&layouts, &enums, &op_struct).as_deref(),
            Some("E#0(8;|16;R#1(16;^0@0)@8)")
        );
        assert_eq!(
            release_layout(&layouts, &enums, &op_list).as_deref(),
            Some("E#0(8;|16;B(R#1(16;^0@0))@8)")
        );
        assert_eq!(
            release_layout(&layouts, &enums, &expr_ty).as_deref(),
            Some("E#0(16;|16;E#1(8;|16;^0@8)@8)")
        );
        // Existing list-recursive enum (`Column([UiNode<M>])`) keeps its `B(^0)` encoding.
        assert_eq!(
            release_layout(&layouts, &enums, &named("UiNode", vec![Ty::I64])).as_deref(),
            Some("E#0(16;|16;B(^0)@8)")
        );
        assert_eq!(
            release_layout(&layouts, &enums, &opt_rec).as_deref(),
            Some("E#0(8;|16;O#1(^0)@8)")
        );
        assert_eq!(
            release_layout(&layouts, &enums, &tup_rec).as_deref(),
            Some("E#0(8;|16;R#1(16;^0@0)@8)")
        );
        assert_eq!(
            release_layout(&layouts, &enums, &map_rec).as_deref(),
            Some("E#0(8;|16;H@8)")
        );
        assert_eq!(
            release_layout(&layouts, &enums, &named("Chain", vec![Ty::Str])).as_deref(),
            Some("E#0(8;|24;s@8,^0@16)")
        );
        // The planner recurses up to its depth limit, which needs more than the 2 MiB stack of a
        // test thread in a debug build.
        let poly = std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(16 * 1024 * 1024)
                .spawn_scoped(scope, || {
                    let layouts = ValueLayouts::new(&structs);
                    release_layout(&layouts, &enums, &named("Poly", vec![Ty::I64]))
                })
                .unwrap()
                .join()
                .unwrap()
        });
        assert_eq!(poly, None);
    }
}
