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
        }
    }
    let allowed = [
        Ty::Optional(Box::new(named(avocet_ffi::FFI_PTR, vec![Ty::U8]))),
        Ty::Fn {
            params: vec![Ty::Optional(Box::new(scoped[0].clone()))],
            ret: Box::new(Ty::I64),
        },
        named("TaskHandle", vec![Ty::Optional(Box::new(Ty::I64))]),
        Ty::List(Box::new(Ty::Optional(Box::new(Ty::Str)))),
    ];
    for ty in &allowed {
        assert_eq!(stored_scoped_capability(ty), None, "{ty}");
    }
}
