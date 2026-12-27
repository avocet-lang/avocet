use avocet_diag::ByteSpan;
use avocet_hir::{
    EnumId, HirEnum, HirEnumVariant, HirEnumVariantKind, HirStruct, HirStructField, StructId, Ty,
    ValueLayouts, ValueRepresentation,
};
use avocet_mir::{MapValuePlanner, ReleaseClass, RuntimeRelease};

fn named(name: &str, args: Vec<Ty>) -> Ty {
    Ty::Named {
        name: name.into(),
        args,
    }
}

fn field(name: &str, ty: Ty) -> HirStructField {
    HirStructField {
        is_pub: false,
        name: name.into(),
        ty,
        default: None,
        span: ByteSpan::default(),
    }
}

#[test]
fn scalar_and_managed_layouts_come_from_value_layouts() {
    let layouts = ValueLayouts::new(&[]);
    let planner = MapValuePlanner::new(&layouts, &[]);
    for (ty, size, align) in [(Ty::Bool, 1, 1), (Ty::F32, 4, 4), (Ty::Unit, 0, 1)] {
        let plan = planner.plan(&ty).unwrap();
        assert_eq!(
            (plan.root().layout.size, plan.root().layout.align),
            (size, align)
        );
        assert_eq!(plan.root().release, ReleaseClass::Trivial);
    }
    let duration = named("std.time.Duration", vec![]);
    assert_eq!(
        planner.plan(&duration).unwrap().root().release,
        ReleaseClass::Trivial
    );
    let nested = Ty::List(Box::new(Ty::List(Box::new(Ty::Str))));
    let plan = planner.plan(&nested).unwrap();
    let ReleaseClass::List(inner) = plan.root().release else {
        panic!("expected list")
    };
    let ReleaseClass::List(string) = plan.nodes[inner].release else {
        panic!("expected inner list")
    };
    assert_eq!(
        plan.nodes[string].release,
        ReleaseClass::Runtime(RuntimeRelease::String)
    );
}

#[test]
fn generic_recursive_record_uses_finite_type_references() {
    let node = named("Node", vec![Ty::I64]);
    let structs = vec![HirStruct {
        id: StructId(0),
        is_pub: false,
        name: "Node".into(),
        generic_params: vec!["T".into()],
        fields: vec![
            field("value", named("T", vec![])),
            field(
                "next",
                Ty::Optional(Box::new(named("Node", vec![named("T", vec![])]))),
            ),
        ],
        invariants: vec![],
        span: ByteSpan::default(),
    }];
    let layouts = ValueLayouts::new(&structs);
    let plan = MapValuePlanner::new(&layouts, &[]).plan(&node).unwrap();
    let ReleaseClass::Product { fields } = &plan.root().release else {
        panic!("expected record")
    };
    assert_eq!(
        fields.iter().map(|(offset, _)| *offset).collect::<Vec<_>>(),
        vec![0, 8]
    );
    assert_eq!(plan.nodes[fields[0].1].ty, Ty::I64);
    let ReleaseClass::Variant { variants } = &plan.nodes[fields[1].1].release else {
        panic!("expected optional")
    };
    assert_eq!(variants[1].fields, vec![(8, plan.root)]);
    assert_eq!(plan.nodes.len(), 3);
}

#[test]
fn expanding_polymorphic_recursion_is_rejected_without_unbounded_planning() {
    let parameter = named("T", vec![]);
    let next = named("Growing", vec![Ty::List(Box::new(parameter))]);
    let structs = vec![HirStruct {
        id: StructId(0),
        is_pub: false,
        name: "Growing".into(),
        generic_params: vec!["T".into()],
        fields: vec![field("next", Ty::Optional(Box::new(next)))],
        invariants: vec![],
        span: ByteSpan::default(),
    }];
    let layouts = ValueLayouts::new(&structs);
    let error = MapValuePlanner::new(&layouts, &[])
        .plan(&named("Growing", vec![Ty::I64]))
        .unwrap_err();
    assert!(error.reason.contains("expansion"));
}

#[test]
fn enum_payloads_are_instantiated_at_their_own_width() {
    let enums = vec![HirEnum {
        id: EnumId(0),
        is_pub: false,
        name: "Choice".into(),
        generic_params: vec!["T".into()],
        variants: vec![
            HirEnumVariant {
                name: "Empty".into(),
                kind: HirEnumVariantKind::Unit,
                span: ByteSpan::default(),
            },
            HirEnumVariant {
                name: "Value".into(),
                kind: HirEnumVariantKind::Tuple(vec![named("T", vec![])]),
                span: ByteSpan::default(),
            },
        ],
        span: ByteSpan::default(),
    }];
    let layouts = ValueLayouts::new(&[]);
    let planner = MapValuePlanner::new(&layouts, &enums);
    let plan = planner.plan(&named("Choice", vec![Ty::Str])).unwrap();
    let ReleaseClass::Variant { variants } = &plan.root().release else {
        panic!("expected enum")
    };
    assert_eq!(plan.nodes[variants[1].fields[0].1].ty, Ty::Str);
    let id = named("std.arena.Id", vec![Ty::I64]);
    let niche = Ty::Optional(Box::new(id.clone()));
    let plan = planner.plan(&niche).unwrap();
    assert_eq!(plan.root().repr, ValueRepresentation::TwoWords);
    assert_eq!(plan.root().release, ReleaseClass::Trivial);
    let nested_opt = Ty::Optional(Box::new(niche.clone()));
    let nested_plan = planner.plan(&nested_opt).unwrap();
    let ReleaseClass::Variant { variants } = &nested_plan.root().release else {
        panic!("expected nested optional variant")
    };
    assert_eq!(nested_plan.nodes[variants[1].fields[0].1].ty, niche);
    assert_eq!(
        nested_plan.nodes[variants[1].fields[0].1].release,
        ReleaseClass::Trivial
    );
    let res_id = Ty::Result {
        ok: Box::new(id.clone()),
        err: Box::new(Ty::Str),
    };
    let res_plan = planner.plan(&res_id).unwrap();
    let ReleaseClass::Variant { variants } = &res_plan.root().release else {
        panic!("expected result variant")
    };
    assert_eq!(res_plan.nodes[variants[0].fields[0].1].ty, id);
    assert_eq!(res_plan.nodes[variants[1].fields[0].1].ty, Ty::Str);
    // An enum payload takes its own words, so the variants differ in size (RFC-0025 section 2).
    for payload in [id, niche] {
        let plan = planner.plan(&named("Choice", vec![payload])).unwrap();
        let ReleaseClass::Variant { variants } = &plan.root().release else {
            panic!("expected enum")
        };
        assert_eq!((variants[0].size, variants[1].size), (8, 24));
        assert_eq!(plan.payload_offset(1, 0), Some(8));
        assert_eq!(plan.payload_offset(0, 0), None);
    }
    assert!(planner.plan(&named("Missing", vec![])).is_err());
    // ADR-0025 Q1: lists of managed handles such as Map and nested box lists are supported
    // via `avocet_list_drop_with_drop_at`.
    let map_list = Ty::List(Box::new(Ty::Map {
        key: Box::new(Ty::I64),
        value: Box::new(Ty::Str),
    }));
    let map_list_plan = planner.plan(&map_list).unwrap();
    let ReleaseClass::List(child) = map_list_plan.root().release else {
        panic!("expected list of maps")
    };
    assert_eq!(
        map_list_plan.nodes[child].release,
        ReleaseClass::Runtime(RuntimeRelease::Map)
    );
    let u64_callable = Ty::Fn {
        params: vec![Ty::U64],
        ret: Box::new(Ty::U64),
    };
    assert_eq!(
        planner.plan(&u64_callable).unwrap().root().release,
        ReleaseClass::Runtime(RuntimeRelease::Closure)
    );
    let invalid_callable = Ty::Fn {
        params: vec![Ty::Map {
            key: Box::new(Ty::U8),
            value: Box::new(Ty::I64),
        }],
        ret: Box::new(Ty::Unit),
    };
    assert!(
        planner
            .plan(&invalid_callable)
            .unwrap_err()
            .reason
            .contains("callable ABI")
    );
}

mod property_tests {
    use super::*;
    use proptest::prelude::*;

    fn leaf_ty() -> impl Strategy<Value = Ty> {
        prop_oneof![
            Just(Ty::I64),
            Just(Ty::Bool),
            Just(Ty::F32),
            Just(Ty::I32),
            Just(Ty::U8),
            Just(Ty::U64),
            Just(Ty::F64),
            Just(Ty::Unit),
            Just(Ty::Str),
            Just(named("std.time.Duration", vec![])),
            Just(named("Rec", vec![])),
            Just(named("SimpleEnum", vec![])),
            Just(named("Chain", vec![])),
            Just(named("std.arena.Id", vec![Ty::I64])),
            Just(Ty::Fn {
                params: vec![Ty::I64],
                ret: Box::new(Ty::I64),
            }),
            Just(Ty::Fn {
                params: vec![Ty::U64],
                ret: Box::new(Ty::U64),
            }),
            // Intentionally unsupported leaf to exercise rejection propagation through wrappers.
            Just(Ty::Fn {
                params: vec![Ty::Map {
                    key: Box::new(Ty::U8),
                    value: Box::new(Ty::I64),
                }],
                ret: Box::new(Ty::Unit),
            }),
        ]
    }

    fn key_ty() -> impl Strategy<Value = Ty> {
        prop_oneof![Just(Ty::I64), Just(Ty::Bool), Just(Ty::Str)]
    }

    fn composite_ty() -> impl Strategy<Value = Ty> {
        leaf_ty().prop_recursive(
            3,  // up to depth 3 per DESIGN-MEM-010
            32, // max total nodes
            2,  // max items per collection
            |inner| {
                prop_oneof![
                    inner.clone().prop_map(|t| Ty::Optional(Box::new(t))),
                    (inner.clone(), inner.clone()).prop_map(|(ok, err)| Ty::Result {
                        ok: Box::new(ok),
                        err: Box::new(err),
                    }),
                    (inner.clone(), inner.clone()).prop_map(|(a, b)| Ty::Tuple(vec![a, b])),
                    inner.clone().prop_map(|t| Ty::List(Box::new(t))),
                    (key_ty(), inner.clone()).prop_map(|(k, v)| Ty::Map {
                        key: Box::new(k),
                        value: Box::new(v),
                    }),
                    inner.clone().prop_map(|t| named("Gen", vec![t])),
                    inner.prop_map(|t| named("Choice", vec![t])),
                ]
            },
        )
    }

    fn fixture_defs() -> (Vec<HirStruct>, Vec<HirEnum>) {
        let structs = vec![
            HirStruct {
                id: StructId(0),
                is_pub: false,
                name: "Rec".into(),
                generic_params: vec![],
                fields: vec![field("x", Ty::I64), field("name", Ty::Str)],
                invariants: vec![],
                span: ByteSpan::default(),
            },
            HirStruct {
                id: StructId(1),
                is_pub: false,
                name: "Gen".into(),
                generic_params: vec!["T".into()],
                fields: vec![field("value", named("T", vec![]))],
                invariants: vec![],
                span: ByteSpan::default(),
            },
            HirStruct {
                id: StructId(2),
                is_pub: false,
                name: "Chain".into(),
                generic_params: vec![],
                fields: vec![
                    field("v", Ty::I64),
                    field("next", Ty::Optional(Box::new(named("Chain", vec![])))),
                ],
                invariants: vec![],
                span: ByteSpan::default(),
            },
        ];
        let enums = vec![
            HirEnum {
                id: EnumId(0),
                is_pub: false,
                name: "SimpleEnum".into(),
                generic_params: vec![],
                variants: vec![
                    HirEnumVariant {
                        name: "Red".into(),
                        kind: HirEnumVariantKind::Unit,
                        span: ByteSpan::default(),
                    },
                    HirEnumVariant {
                        name: "Num".into(),
                        kind: HirEnumVariantKind::Tuple(vec![Ty::I64]),
                        span: ByteSpan::default(),
                    },
                    HirEnumVariant {
                        name: "Txt".into(),
                        kind: HirEnumVariantKind::Tuple(vec![Ty::Str]),
                        span: ByteSpan::default(),
                    },
                ],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(1),
                is_pub: false,
                name: "Choice".into(),
                generic_params: vec!["T".into()],
                variants: vec![
                    HirEnumVariant {
                        name: "Empty".into(),
                        kind: HirEnumVariantKind::Unit,
                        span: ByteSpan::default(),
                    },
                    HirEnumVariant {
                        name: "Value".into(),
                        kind: HirEnumVariantKind::Tuple(vec![named("T", vec![])]),
                        span: ByteSpan::default(),
                    },
                ],
                span: ByteSpan::default(),
            },
        ];
        (structs, enums)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]
        #[test]
        fn generated_composite_types_satisfy_layout_and_release_plan_invariants(ty in composite_ty()) {
            let (structs, enums) = fixture_defs();
            let layouts = ValueLayouts::new(&structs);
            let planner = MapValuePlanner::new(&layouts, &enums);

            let first = planner.plan(&ty);
            let second = planner.plan(&ty);
            prop_assert_eq!(&first, &second, "planning must be deterministic");

            match first {
                Ok(plan) => {
                    let root = plan.root();
                    let expected_layout = layouts.memory_layout(&ty).unwrap();
                    prop_assert_eq!(&root.layout, &expected_layout);
                    prop_assert_eq!(root.repr, layouts.value_representation(&ty));
                    prop_assert!(root.layout.align.is_power_of_two());
                    if root.layout.size == 0 {
                        prop_assert_eq!(root.layout.align, 1);
                    }
                    // Every node in the release graph has valid layout, valid child indices,
                    // and matches the approved tagged-box and list-release constraints.
                    for node in &plan.nodes {
                        prop_assert!(node.layout.align.is_power_of_two());
                        prop_assert_eq!(&node.layout, &layouts.memory_layout(&node.ty).unwrap());
                        prop_assert_eq!(node.repr, layouts.value_representation(&node.ty));
                        match &node.release {
                            ReleaseClass::Trivial => {
                                prop_assert!(
                                    !avocet_hir::needs_rc(&node.ty)
                                        || avocet_hir::is_niche_optional(&node.ty),
                                    "trivial node '{}' must not need RC",
                                    node.ty
                                );
                            }
                            ReleaseClass::Runtime(_) => {}
                            ReleaseClass::List(child) => {
                                prop_assert!(*child < plan.nodes.len());
                            }
                            ReleaseClass::Product { fields } => {
                                for &(_offset, child) in fields {
                                    prop_assert!(child < plan.nodes.len());
                                }
                            }
                            ReleaseClass::Variant { variants } => {
                                let max_payload = 16;
                                for variant in variants {
                                    let mut end = 8;
                                    for &(offset, child) in &variant.fields {
                                        prop_assert_eq!(offset, end);
                                        prop_assert!(child < plan.nodes.len());
                                        let child_layout = &plan.nodes[child].layout;
                                        prop_assert!(
                                            child_layout.size <= max_payload
                                                && child_layout.align <= 8,
                                            "variant '{}' child '{}' exceeded {}-byte limit",
                                            node.ty,
                                            plan.nodes[child].ty,
                                            max_payload
                                        );
                                        end += child_layout.size.max(1).next_multiple_of(8);
                                        prop_assert!(end <= variant.size);
                                    }
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    prop_assert!(!err.reason.is_empty());
                    let known = [
                        "one-word",
                        "two-word",
                        "list elements",
                        "callable ABI",
                        "unsupported Map key",
                        "expansion",
                    ];
                    prop_assert!(
                        known.iter().any(|k| err.reason.contains(k)),
                        "unexpected rejection reason for '{}': {}",
                        ty,
                        err.reason
                    );
                }
            }
        }
    }
}
