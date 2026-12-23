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
    assert_eq!(variants[1], vec![plan.root]);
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
fn enum_payloads_are_instantiated_and_oversized_tags_are_rejected() {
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
    assert_eq!(plan.nodes[variants[1][0]].ty, Ty::Str);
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
    assert_eq!(nested_plan.nodes[variants[1][0]].ty, niche);
    assert_eq!(nested_plan.nodes[variants[1][0]].release, ReleaseClass::Trivial);
    let res_id = Ty::Result {
        ok: Box::new(id.clone()),
        err: Box::new(Ty::Str),
    };
    let res_plan = planner.plan(&res_id).unwrap();
    let ReleaseClass::Variant { variants } = &res_plan.root().release else {
        panic!("expected result variant")
    };
    assert_eq!(res_plan.nodes[variants[0][0]].ty, id);
    assert_eq!(res_plan.nodes[variants[1][0]].ty, Ty::Str);
    // Enum multi-word payloads remain out of scope (D2: Optional and Result only).
    let error = planner
        .plan(&named("Choice", vec![id]))
        .unwrap_err();
    assert!(error.reason.contains("one-word"));
    assert!(planner.plan(&named("Missing", vec![])).is_err());
    let map_list = Ty::List(Box::new(Ty::Map {
        key: Box::new(Ty::I64),
        value: Box::new(Ty::Str),
    }));
    assert!(
        planner
            .plan(&map_list)
            .unwrap_err()
            .reason
            .contains("list elements")
    );
    let invalid_callable = Ty::Fn {
        params: vec![Ty::U64],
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
