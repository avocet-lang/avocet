use avocet_diag::ByteSpan;
use avocet_hir::{
    EnumId, HirEnum, HirEnumVariant, HirEnumVariantKind, HirStruct, HirStructField, StructId, Ty,
    ValueLayouts,
};
use avocet_mir::{
    MapValuePlanner, ReleaseClass, ReleasePlanner, RuntimeRelease, is_scoped_capability,
    stored_scoped_capability,
};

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
fn first_invariant_trivial_iff_not_needs_rc_across_representative_types() {
    let structs = vec![
        HirStruct {
            id: StructId(0),
            is_pub: false,
            name: "Plain".into(),
            generic_params: vec![],
            fields: vec![field("a", Ty::I32), field("b", Ty::U8)],
            invariants: vec![],
            span: ByteSpan::default(),
        },
        HirStruct {
            id: StructId(1),
            is_pub: false,
            name: "Gen".into(),
            generic_params: vec!["T".into()],
            fields: vec![field("v", named("T", vec![]))],
            invariants: vec![],
            span: ByteSpan::default(),
        },
        HirStruct {
            id: StructId(2),
            is_pub: false,
            name: "Rec".into(),
            generic_params: vec![],
            fields: vec![
                field("n", Ty::I64),
                field("next", Ty::Optional(Box::new(named("Rec", vec![])))),
            ],
            invariants: vec![],
            span: ByteSpan::default(),
        },
    ];
    let enums = vec![HirEnum {
        id: EnumId(0),
        is_pub: false,
        name: "Msg".into(),
        generic_params: vec![],
        variants: vec![
            HirEnumVariant {
                name: "Ping".into(),
                kind: HirEnumVariantKind::Unit,
                span: ByteSpan::default(),
            },
            HirEnumVariant {
                name: "Delay".into(),
                kind: HirEnumVariantKind::Tuple(vec![named("std.time.Duration", vec![])]),
                span: ByteSpan::default(),
            },
            HirEnumVariant {
                name: "Small".into(),
                kind: HirEnumVariantKind::Tuple(vec![Ty::Optional(Box::new(Ty::U8))]),
                span: ByteSpan::default(),
            },
        ],
        span: ByteSpan::default(),
    }];
    let layouts = ValueLayouts::new(&structs);
    let planner = ReleasePlanner::new(&layouts, &enums);

    let id_i64 = named("std.arena.Id", vec![Ty::I64]);
    let ptr_u8 = named(avocet_ffi::FFI_PTR, vec![Ty::U8]);
    let duration = named("std.time.Duration", vec![]);
    let instant = named("std.time.Instant", vec![]);

    let cases = vec![
        Ty::I8,
        Ty::I16,
        Ty::I32,
        Ty::I64,
        Ty::U8,
        Ty::U16,
        Ty::U32,
        Ty::U64,
        Ty::F32,
        Ty::F64,
        Ty::Bool,
        Ty::Unit,
        Ty::Tuple(vec![]),
        duration.clone(),
        instant.clone(),
        id_i64.clone(),
        Ty::Optional(Box::new(id_i64.clone())),
        ptr_u8.clone(),
        Ty::Optional(Box::new(ptr_u8.clone())),
        Ty::Str,
        Ty::Optional(Box::new(Ty::I32)),
        Ty::Optional(Box::new(Ty::U8)),
        Ty::Optional(Box::new(Ty::Str)),
        Ty::Optional(Box::new(duration.clone())),
        Ty::Optional(Box::new(Ty::Optional(Box::new(id_i64.clone())))),
        Ty::Result {
            ok: Box::new(id_i64.clone()),
            err: Box::new(Ty::Str),
        },
        Ty::Result {
            ok: Box::new(Ty::U8),
            err: Box::new(Ty::I32),
        },
        Ty::Tuple(vec![Ty::I64, duration]),
        Ty::Tuple(vec![Ty::I64, Ty::Str]),
        Ty::Tuple(vec![Ty::I32, Ty::U8]),
        named("Plain", vec![]),
        named("Gen", vec![Ty::I64]),
        Ty::Optional(Box::new(named("Gen", vec![Ty::Str]))),
        named("Rec", vec![]),
        named("Msg", vec![]),
        Ty::List(Box::new(Ty::I64)),
        Ty::List(Box::new(Ty::U8)),
        Ty::List(Box::new(Ty::Str)),
        Ty::List(Box::new(Ty::List(Box::new(Ty::Tuple(vec![
            Ty::I64,
            Ty::Str,
        ]))))),
        Ty::List(Box::new(Ty::List(Box::new(Ty::Optional(Box::new(
            Ty::I64,
        )))))),
        Ty::List(Box::new(Ty::Map {
            key: Box::new(Ty::Str),
            value: Box::new(Ty::I64),
        })),
        Ty::List(Box::new(named("std.arena.Pool", vec![Ty::I64]))),
        Ty::Map {
            key: Box::new(Ty::Str),
            value: Box::new(named("Gen", vec![Ty::I64])),
        },
        named("std.arena.Pool", vec![Ty::Optional(Box::new(Ty::U8))]),
        Ty::Fn {
            params: vec![Ty::I64],
            ret: Box::new(Ty::Str),
        },
        Ty::Fn {
            params: vec![Ty::U64, Ty::List(Box::new(Ty::U64))],
            ret: Box::new(Ty::Optional(Box::new(Ty::U64))),
        },
    ];

    for ty in &cases {
        let plan = planner
            .plan(ty)
            .unwrap_or_else(|e| panic!("expected ReleasePlan for '{ty}': {e}"));
        for node in &plan.nodes {
            assert_eq!(
                matches!(node.release, ReleaseClass::Trivial),
                !avocet_hir::needs_rc(&node.ty),
                "Invariant R1 violated for node '{}' inside root '{}': release={:?}",
                node.ty,
                ty,
                node.release
            );
        }
    }
    assert_eq!(planner.cache_len(), cases.len());
    // Cache hit returns identical result without growing cache.
    let again = planner.plan(&cases[0]).unwrap();
    assert_eq!(again, planner.plan(&cases[0]).unwrap());
    assert_eq!(planner.cache_len(), cases.len());
}

#[test]
fn scoped_capabilities_are_rejected_while_ffi_ptr_is_allowed() {
    let layouts = ValueLayouts::new(&[]);
    let planner = ReleasePlanner::new(&layouts, &[]);

    let scoped = [
        named(avocet_ffi::FFI_VIEW, vec![Ty::U8]),
        named(avocet_ffi::FFI_PIN_GUARD, vec![Ty::U8]),
        named("TaskScope", vec![]),
        named("TaskHandle", vec![Ty::I64]),
    ];

    for ty in &scoped {
        assert!(is_scoped_capability(ty), "expected scoped: {ty}");
        assert!(planner.plan(ty).unwrap_err().reason.contains("scoped"));
        assert!(
            planner
                .plan(&Ty::Optional(Box::new(ty.clone())))
                .unwrap_err()
                .reason
                .contains("scoped")
        );
        assert!(
            planner
                .plan(&Ty::Result {
                    ok: Box::new(ty.clone()),
                    err: Box::new(Ty::I64),
                })
                .unwrap_err()
                .reason
                .contains("scoped")
        );
        assert!(
            planner
                .plan(&Ty::Tuple(vec![Ty::I64, ty.clone()]))
                .unwrap_err()
                .reason
                .contains("scoped")
        );
        assert!(
            planner
                .plan(&Ty::List(Box::new(ty.clone())))
                .unwrap_err()
                .reason
                .contains("scoped")
        );
        assert!(
            planner
                .plan(&Ty::Map {
                    key: Box::new(Ty::I64),
                    value: Box::new(ty.clone()),
                })
                .unwrap_err()
                .reason
                .contains("scoped")
        );
    }

    let ffi_ptr = named(avocet_ffi::FFI_PTR, vec![Ty::U8]);
    assert!(!is_scoped_capability(&ffi_ptr));
    assert!(planner.plan(&ffi_ptr).unwrap().is_trivial());
    assert!(
        planner
            .plan(&Ty::Optional(Box::new(ffi_ptr)))
            .unwrap()
            .is_trivial()
    );
}

#[test]
fn map_value_planner_is_a_consistent_view_of_release_planner() {
    let layouts = ValueLayouts::new(&[]);
    let rp = ReleasePlanner::new(&layouts, &[]);
    let mp = MapValuePlanner::new(&layouts, &[]);
    let nested_box_list = Ty::List(Box::new(Ty::List(Box::new(Ty::Tuple(vec![
        Ty::I64,
        Ty::Str,
    ])))));
    assert_eq!(
        rp.plan(&nested_box_list).unwrap(),
        mp.plan(&nested_box_list).unwrap()
    );
    let list_of_pools = Ty::List(Box::new(named("std.arena.Pool", vec![Ty::I64])));
    let plan = rp.plan(&list_of_pools).unwrap();
    let ReleaseClass::List(elem) = plan.root().release else {
        panic!("expected list")
    };
    assert_eq!(
        plan.nodes[elem].release,
        ReleaseClass::Runtime(RuntimeRelease::Pool)
    );
}

/// RFC-0025 §4 double rejection: every type the front end reports as storing a scope-bound
/// value (`E6010`/`E2044`) has no release plan either, and the types it accepts keep theirs.
#[test]
fn front_end_storage_rule_and_release_plan_reject_the_same_types() {
    let layouts = ValueLayouts::new(&[]);
    let planner = ReleasePlanner::new(&layouts, &[]);
    let scoped = [
        named(avocet_ffi::FFI_VIEW, vec![Ty::U8]),
        named(avocet_ffi::FFI_PIN_GUARD, vec![Ty::U8]),
        named("TaskScope", vec![]),
        named("TaskHandle", vec![Ty::I64]),
    ];
    for cap in &scoped {
        // A capability by itself is a plain local or parameter, not storage.
        assert_eq!(stored_scoped_capability(cap), None, "{cap}");
        let boxed = |ty: Ty| Box::new(ty);
        let storing = [
            Ty::Optional(boxed(cap.clone())),
            Ty::Result {
                ok: boxed(cap.clone()),
                err: boxed(Ty::Str),
            },
            Ty::Result {
                ok: boxed(Ty::I64),
                err: boxed(cap.clone()),
            },
            Ty::Tuple(vec![Ty::I64, cap.clone()]),
            Ty::List(boxed(cap.clone())),
            Ty::Map {
                key: boxed(Ty::Str),
                value: boxed(cap.clone()),
            },
            named("std.arena.Pool", vec![cap.clone()]),
            Ty::List(boxed(Ty::Optional(boxed(cap.clone())))),
        ];
        for ty in &storing {
            assert_eq!(stored_scoped_capability(ty), Some(cap), "{ty}");
            assert!(planner.plan(ty).is_err(), "release plan accepted {ty}");
            // Calls of these functions would pass or return a value that stores the capability.
            for function in [
                Ty::Fn {
                    params: vec![Ty::I64, ty.clone()],
                    ret: boxed(Ty::Unit),
                },
                Ty::Fn {
                    params: vec![],
                    ret: boxed(ty.clone()),
                },
            ] {
                assert_eq!(stored_scoped_capability(&function), Some(cap), "{function}");
            }
        }
    }
    let allowed = [
        Ty::Optional(Box::new(named(avocet_ffi::FFI_PTR, vec![Ty::U8]))),
        Ty::Fn {
            params: vec![scoped[0].clone()],
            ret: Box::new(Ty::I64),
        },
        named("TaskHandle", vec![Ty::Optional(Box::new(Ty::I64))]),
        Ty::List(Box::new(Ty::Optional(Box::new(Ty::Str)))),
    ];
    for ty in &allowed {
        assert_eq!(stored_scoped_capability(ty), None, "{ty}");
    }
}

#[test]
fn recursive_enum_plans_cover_direct_indirect_mutual_and_container_cycles() {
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
    let bad_map = named("BadMap", vec![]);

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
    let enums = vec![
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
            variants: vec![unit_v("Leaf"), tuple_v("Neg", vec![node_struct.clone()])],
            span: ByteSpan::default(),
        },
        HirEnum {
            id: EnumId(2),
            is_pub: true,
            name: "OpList".into(),
            generic_params: vec![],
            variants: vec![
                unit_v("Leaf"),
                tuple_v("Add", vec![Ty::List(Box::new(node_list.clone()))]),
            ],
            span: ByteSpan::default(),
        },
        HirEnum {
            id: EnumId(3),
            is_pub: true,
            name: "Expr".into(),
            generic_params: vec![],
            variants: vec![
                tuple_v("Lit", vec![Ty::I64]),
                tuple_v("Neg", vec![term_ty.clone()]),
            ],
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
        HirEnum {
            id: EnumId(11),
            is_pub: true,
            name: "BadMap".into(),
            generic_params: vec![],
            variants: vec![
                unit_v("Leaf"),
                tuple_v(
                    "Hold",
                    vec![Ty::Map {
                        key: Box::new(Ty::F64),
                        value: Box::new(bad_map.clone()),
                    }],
                ),
            ],
            span: ByteSpan::default(),
        },
    ];

    let layouts = ValueLayouts::new(&structs);
    let planner = ReleasePlanner::new(&layouts, &enums);

    // Direct recursive enum closes back to its root node.
    let direct = planner.plan(&op_direct).unwrap();
    let ReleaseClass::Variant { variants } = &direct.root().release else {
        panic!("expected variant root for OpDirect");
    };
    assert_eq!(variants[0].size, 8);
    assert!(variants[0].fields.is_empty());
    assert_eq!(variants[1].size, 16);
    assert_eq!(variants[1].fields, vec![(8, direct.root)]);

    // Struct-mediated recursion: OpStruct -> NodeStruct -> OpStruct.
    let via_struct = planner.plan(&op_struct).unwrap();
    let ReleaseClass::Variant { variants } = &via_struct.root().release else {
        panic!("expected variant root for OpStruct");
    };
    let (offset, node_id) = variants[1].fields[0];
    assert_eq!(offset, 8);
    let ReleaseClass::Product { fields } = &via_struct.nodes[node_id].release else {
        panic!("expected product node for NodeStruct");
    };
    assert_eq!(fields[0], (0, via_struct.root));

    // Struct-list-mediated recursion: OpList -> [NodeList] -> NodeList -> OpList.
    let via_list = planner.plan(&op_list).unwrap();
    let ReleaseClass::Variant { variants } = &via_list.root().release else {
        panic!("expected variant root for OpList");
    };
    let (_, list_id) = variants[1].fields[0];
    let ReleaseClass::List(elem_id) = via_list.nodes[list_id].release else {
        panic!("expected list node for [NodeList]");
    };
    let ReleaseClass::Product { fields } = &via_list.nodes[elem_id].release else {
        panic!("expected product node for NodeList");
    };
    assert_eq!(fields[0], (0, via_list.root));

    // Mutual recursion: Expr -> Term -> Expr.
    let mutual = planner.plan(&expr_ty).unwrap();
    let ReleaseClass::Variant { variants } = &mutual.root().release else {
        panic!("expected variant root for Expr");
    };
    let (_, term_id) = variants[1].fields[0];
    let ReleaseClass::Variant {
        variants: term_variants,
    } = &mutual.nodes[term_id].release
    else {
        panic!("expected variant node for Term");
    };
    assert_eq!(term_variants[1].fields, vec![(8, mutual.root)]);

    // All supported recursive shapes satisfy Invariant R1 on every node in their graph.
    let ui_node_i64 = named("UiNode", vec![Ty::I64]);
    let chain_str = named("Chain", vec![Ty::Str]);
    for ty in [
        op_direct,
        op_struct,
        node_struct,
        op_list,
        node_list,
        expr_ty,
        term_ty,
        opt_rec,
        tup_rec,
        map_rec,
        ui_node_i64,
        chain_str,
    ] {
        let plan = planner
            .plan(&ty)
            .unwrap_or_else(|e| panic!("expected ReleasePlan for {ty}: {e}"));
        for node in &plan.nodes {
            assert_eq!(
                matches!(node.release, ReleaseClass::Trivial),
                !avocet_hir::needs_rc(&node.ty),
                "R1 mismatch for {} inside {ty}",
                node.ty
            );
        }
    }

    // Unsupported shapes fail with explicit structured reasons.
    // The planner recurses up to its depth limit, which needs more than the 2 MiB stack of a
    // test thread in a debug build.
    let poly_err = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn_scoped(scope, || {
                let layouts = ValueLayouts::new(&structs);
                ReleasePlanner::new(&layouts, &enums)
                    .plan(&named("Poly", vec![Ty::I64]))
                    .err()
            })
            .unwrap()
            .join()
            .unwrap()
    })
    .expect("polymorphic recursion must be rejected");
    assert!(
        poly_err.reason.contains("storage planning limit"),
        "{poly_err}"
    );
    let map_err = planner
        .plan(&bad_map)
        .expect_err("unsupported Map key inside recursive enum must be rejected");
    assert!(map_err.reason.contains("unsupported Map key"), "{map_err}");
}
