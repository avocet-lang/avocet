use avocet_diag::SourceFile;
use avocet_hir::{ProofState, ValueEqKind, ValueEqPlan, lower_and_check};

fn program(source: &str) -> avocet_hir::HirProgram {
    let source = SourceFile::new("value-eq-plan.avo", source);
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    hir.program
}

#[test]
fn builds_recursive_generic_record_and_variant_plans() {
    let hir = program(
        r#"
struct Node<T> {
    value: T
    next: Node<T>?
}

enum Outcome<T> {
    Empty
    Value(T)
    Pair { first: T, second: T }
}

fn main() {}
"#,
    );
    let node_ty = avocet_hir::Ty::Named {
        name: "Node".into(),
        args: vec![avocet_hir::Ty::F64],
    };
    let plan = ValueEqPlan::build(&node_ty, &hir.structs, &hir.enums).unwrap();
    assert!(plan.nodes.iter().any(|node| node.ty == node_ty));
    assert!(
        plan.nodes
            .iter()
            .any(|node| matches!(node.kind, ValueEqKind::VariantEq { .. }))
    );
    let root = plan.node(plan.root);
    let ValueEqKind::RecordEq { fields } = &root.kind else {
        panic!("{root:#?}");
    };
    let value = fields.iter().find(|(name, _)| name == "value").unwrap();
    assert!(matches!(
        plan.node(value.1).properties.equality.reflexive,
        ProofState::Conditional(_)
    ));
}

#[test]
fn map_plan_and_unsupported_payload_are_explicit() {
    let hir = program(
        r#"
enum MaybeCall {
    No
    Yes(fn(i64) -> i64)
}

struct MapRecord {
    value: i64
    label: str
}

enum MapEvent {
    Empty
    Changed(MapRecord)
}

fn main() {}
"#,
    );
    let map_ty = avocet_hir::Ty::Map {
        key: Box::new(avocet_hir::Ty::Str),
        value: Box::new(avocet_hir::Ty::I64),
    };
    let map = ValueEqPlan::build(&map_ty, &hir.structs, &hir.enums).unwrap();
    assert!(matches!(map.node(map.root).kind, ValueEqKind::MapEq { .. }));
    assert!(map.validate_current_lowering().is_ok());
    let float_map = ValueEqPlan::build(
        &avocet_hir::Ty::Map {
            key: Box::new(avocet_hir::Ty::I64),
            value: Box::new(avocet_hir::Ty::F64),
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(float_map.validate_current_lowering().is_ok());
    let list_map = ValueEqPlan::build(
        &avocet_hir::Ty::Map {
            key: Box::new(avocet_hir::Ty::I64),
            value: Box::new(avocet_hir::Ty::List(Box::new(avocet_hir::Ty::I64))),
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(list_map.validate_current_lowering().is_ok());
    let record_map = ValueEqPlan::build(
        &avocet_hir::Ty::Map {
            key: Box::new(avocet_hir::Ty::I64),
            value: Box::new(avocet_hir::Ty::Named {
                name: "MapRecord".into(),
                args: Vec::new(),
            }),
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(record_map.validate_current_lowering().is_ok());
    let enum_map = ValueEqPlan::build(
        &avocet_hir::Ty::Map {
            key: Box::new(avocet_hir::Ty::I64),
            value: Box::new(avocet_hir::Ty::Named {
                name: "MapEvent".into(),
                args: Vec::new(),
            }),
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(enum_map.validate_current_lowering().is_ok());
    let error = ValueEqPlan::build(
        &avocet_hir::Ty::Map {
            key: Box::new(avocet_hir::Ty::F64),
            value: Box::new(avocet_hir::Ty::I64),
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap_err();
    assert!(error.to_string().contains("Map key"));
    let optional_map = ValueEqPlan::build(
        &avocet_hir::Ty::Map {
            key: Box::new(avocet_hir::Ty::Str),
            value: Box::new(avocet_hir::Ty::Optional(Box::new(avocet_hir::Ty::Str))),
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(optional_map.validate_current_lowering().is_ok());
    let optional_record_list_map = ValueEqPlan::build(
        &avocet_hir::Ty::Map {
            key: Box::new(avocet_hir::Ty::I64),
            value: Box::new(avocet_hir::Ty::Optional(Box::new(avocet_hir::Ty::List(
                Box::new(avocet_hir::Ty::Named {
                    name: "MapRecord".into(),
                    args: Vec::new(),
                }),
            )))),
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    // RFC-0019 compares any finite nesting; generated equality functions compose it
    // (DESIGN-FE-003), so this Map value no longer needs a dedicated lowering.
    assert!(optional_record_list_map.validate_current_lowering().is_ok());
    let result_map = ValueEqPlan::build(
        &avocet_hir::Ty::Map {
            key: Box::new(avocet_hir::Ty::Str),
            value: Box::new(avocet_hir::Ty::Result {
                ok: Box::new(avocet_hir::Ty::I64),
                err: Box::new(avocet_hir::Ty::Str),
            }),
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(result_map.validate_current_lowering().is_ok());
    let nested_map = ValueEqPlan::build(
        &avocet_hir::Ty::Map {
            key: Box::new(avocet_hir::Ty::I64),
            value: Box::new(avocet_hir::Ty::Map {
                key: Box::new(avocet_hir::Ty::Str),
                value: Box::new(avocet_hir::Ty::I64),
            }),
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(nested_map.validate_current_lowering().is_ok());
    let optional_record_map = ValueEqPlan::build(
        &avocet_hir::Ty::Map {
            key: Box::new(avocet_hir::Ty::I64),
            value: Box::new(avocet_hir::Ty::Optional(Box::new(avocet_hir::Ty::Named {
                name: "MapRecord".into(),
                args: Vec::new(),
            }))),
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(optional_record_map.validate_current_lowering().is_ok());

    let call_ty = avocet_hir::Ty::Named {
        name: "MaybeCall".into(),
        args: Vec::new(),
    };
    let error = ValueEqPlan::build(&call_ty, &hir.structs, &hir.enums).unwrap_err();
    assert_eq!(
        error.ty,
        avocet_hir::Ty::Fn {
            params: vec![avocet_hir::Ty::I64],
            ret: Box::new(avocet_hir::Ty::I64),
        }
    );
    assert!(error.to_string().contains("MaybeCall.Yes[0]"));
}

#[test]
fn hir_retains_concrete_plans_for_supported_equality_expressions() {
    let source = SourceFile::new(
        "value-eq-use.avo",
        r#"
fn same(a: i64?, b: i64?) -> bool {
    return a == b
}
fn main() {
    let nan: f64 = 0.0 / 0.0
    let xs: [f64] = [nan]
    let ys: [f64] = [nan]
    assert xs != ys
}
"#,
    );
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    assert_eq!(hir.program.value_eq_plans.len(), 2);
    assert!(
        hir.program
            .value_eq_plans
            .values()
            .any(|plan| { matches!(plan.node(plan.root).kind, ValueEqKind::VariantEq { .. }) })
    );
    assert!(hir.program.value_eq_plans.values().any(|plan| {
        matches!(plan.node(plan.root).kind, ValueEqKind::SequenceEq { .. })
            && matches!(
                plan.node(plan.root).properties.equality.reflexive,
                ProofState::Conditional(_)
            )
    }));
}

#[test]
fn optional_payload_does_not_need_comparison_for_none_check() {
    let source = SourceFile::new(
        "optional-none-equality.avo",
        r#"
struct Handle {
    value: fn(i64) -> i64
}

fn is_none(value: Handle?) -> bool {
    value == none
}
fn main() {}
"#,
    );
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    assert!(hir.program.value_eq_plans.is_empty());
}

#[test]
fn generic_equality_requirement_preserves_operator_type_and_span() {
    let source = SourceFile::new(
        "generic-value-eq.avo",
        "fn same<T>(left: T, right: T) -> bool { left == right }\nfn main() {}\n",
    );
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    assert!(hir.program.value_eq_plans.is_empty());
    let (span, requirement) = hir
        .program
        .value_eq_requirements
        .iter()
        .next()
        .expect("generic equality should remain a typed requirement");
    assert_eq!(*span, requirement.span);
    assert_eq!(requirement.op, avocet_parser::BinaryOp::Eq);
    assert_eq!(
        requirement.operand_ty,
        avocet_hir::Ty::Named {
            name: "T".into(),
            args: Vec::new(),
        }
    );
}

#[test]
fn unsupported_nested_payload_diagnostic_names_its_variant_path() {
    let source = SourceFile::new(
        "value-eq-unsupported-payload.avo",
        r#"
enum MaybeCall {
    No
    Yes(fn(i64) -> i64)
}
fn same(left: MaybeCall, right: MaybeCall) -> bool { left == right }
fn main() {}
"#,
    );
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = lower_and_check(&source, &parsed.program);
    let diagnostic = hir
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "E4001")
        .expect("function payload must make the enum incomparable");
    assert!(diagnostic.message.contains("MaybeCall.Yes[0]"));
    assert_eq!(diagnostic.spans[0].file, "value-eq-unsupported-payload.avo");
}

#[test]
fn validates_nested_aggregate_plans_and_direct_record_recursion_only() {
    let hir = program(
        r#"
struct Flat {
    count: i64
    ratio: f64
    label: str
}
struct Nested {
    inner: Flat
}
struct Recursive {
    next: Recursive?
}
struct Branching {
    label: str
    left: Branching?
    right: Branching?
}
struct Ping {
    pong: Pong?
}
struct Pong {
    ping: Ping?
}
enum Token {
    Empty
    Number(f64)
    Pair(i64, str)
    Record(Flat)
    Tuple((i64, str))
    Values([f64])
}
enum Wrapper {
    Empty
    Value(Token)
}
fn main() {}
"#,
    );
    let flat = ValueEqPlan::build(
        &avocet_hir::Ty::Named {
            name: "Flat".into(),
            args: vec![],
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(flat.validate_current_lowering().is_ok());

    let tuple = ValueEqPlan::build(
        &avocet_hir::Ty::Tuple(vec![
            avocet_hir::Ty::I64,
            avocet_hir::Ty::F64,
            avocet_hir::Ty::Str,
        ]),
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(tuple.validate_current_lowering().is_ok());

    let record_list = ValueEqPlan::build(
        &avocet_hir::Ty::List(Box::new(avocet_hir::Ty::Named {
            name: "Flat".into(),
            args: Vec::new(),
        })),
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(record_list.validate_current_lowering().is_ok());
    assert_eq!(list_shape(&record_list), (1, "Flat".to_string(), "record"));
    let tuple_list = ValueEqPlan::build(
        &avocet_hir::Ty::List(Box::new(avocet_hir::Ty::Tuple(vec![
            avocet_hir::Ty::I64,
            avocet_hir::Ty::Str,
        ]))),
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(tuple_list.validate_current_lowering().is_ok());
    assert_eq!(
        list_shape(&tuple_list),
        (1, "(i64, str)".to_string(), "tuple")
    );
    let enum_list = ValueEqPlan::build(
        &avocet_hir::Ty::List(Box::new(avocet_hir::Ty::Named {
            name: "Token".into(),
            args: Vec::new(),
        })),
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(enum_list.validate_current_lowering().is_ok());
    assert_eq!(list_shape(&enum_list), (1, "Token".to_string(), "variant"));

    let nested_list = ValueEqPlan::build(
        &avocet_hir::Ty::List(Box::new(avocet_hir::Ty::List(Box::new(
            avocet_hir::Ty::F64,
        )))),
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(nested_list.validate_current_lowering().is_ok());
    assert_eq!(list_shape(&nested_list), (2, "f64".to_string(), "scalar"));
    let nested_string_list = ValueEqPlan::build(
        &avocet_hir::Ty::List(Box::new(avocet_hir::Ty::List(Box::new(
            avocet_hir::Ty::Str,
        )))),
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(nested_string_list.validate_current_lowering().is_ok());
    assert_eq!(
        list_shape(&nested_string_list),
        (2, "str".to_string(), "scalar")
    );
    let id_list = ValueEqPlan::build(
        &avocet_hir::Ty::List(Box::new(avocet_hir::Ty::Named {
            name: "std.arena.Id".into(),
            args: vec![avocet_hir::Ty::I64],
        })),
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(id_list.validate_current_lowering().is_ok());
    assert_eq!(
        list_shape(&id_list),
        (1, "std.arena.Id<i64>".to_string(), "identity")
    );
    let nested_id_list = ValueEqPlan::build(
        &avocet_hir::Ty::List(Box::new(avocet_hir::Ty::List(Box::new(
            avocet_hir::Ty::Named {
                name: "std.arena.Id".into(),
                args: vec![avocet_hir::Ty::I64],
            },
        )))),
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(nested_id_list.validate_current_lowering().is_ok());
    assert_eq!(
        list_shape(&nested_id_list),
        (2, "std.arena.Id<i64>".to_string(), "identity")
    );
    let optional_float_list = ValueEqPlan::build(
        &avocet_hir::Ty::List(Box::new(avocet_hir::Ty::Optional(Box::new(
            avocet_hir::Ty::F64,
        )))),
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(optional_float_list.validate_current_lowering().is_ok());
    assert_eq!(
        list_shape(&optional_float_list),
        (1, "f64?".to_string(), "variant")
    );
    let result_list = ValueEqPlan::build(
        &avocet_hir::Ty::List(Box::new(avocet_hir::Ty::Result {
            ok: Box::new(avocet_hir::Ty::F64),
            err: Box::new(avocet_hir::Ty::Str),
        })),
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(result_list.validate_current_lowering().is_ok());
    assert_eq!(
        list_shape(&result_list),
        (1, "Result<f64, str>".to_string(), "variant")
    );
    let empty_tuple_list = ValueEqPlan::build(
        &avocet_hir::Ty::List(Box::new(avocet_hir::Ty::Tuple(Vec::new()))),
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(empty_tuple_list.validate_current_lowering().is_ok());
    assert_eq!(
        list_shape(&empty_tuple_list),
        (1, "()".to_string(), "tuple")
    );
    let record_list = ValueEqPlan::build(
        &avocet_hir::Ty::List(Box::new(avocet_hir::Ty::Named {
            name: "Flat".into(),
            args: Vec::new(),
        })),
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(record_list.validate_current_lowering().is_ok());
    assert_eq!(list_shape(&record_list), (1, "Flat".to_string(), "record"));

    let nested = ValueEqPlan::build(
        &avocet_hir::Ty::Named {
            name: "Nested".into(),
            args: vec![],
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(nested.validate_current_lowering().is_ok());

    let token = ValueEqPlan::build(
        &avocet_hir::Ty::Named {
            name: "Token".into(),
            args: vec![],
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(token.validate_current_lowering().is_ok());

    let wrapper = ValueEqPlan::build(
        &avocet_hir::Ty::Named {
            name: "Wrapper".into(),
            args: vec![],
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(wrapper.validate_current_lowering().is_ok());

    let recursive = ValueEqPlan::build(
        &avocet_hir::Ty::Named {
            name: "Recursive".into(),
            args: vec![],
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    // RFC-0019 runtime recursion: a Record's direct `T?` fields of its own type, which its
    // equality function follows with an explicit work stack (DESIGN-FE-003).
    assert!(recursive.validate_current_lowering().is_ok());
    assert_eq!(recursive.self_recursive_fields(recursive.root), vec![0]);
    let branching = ValueEqPlan::build(
        &avocet_hir::Ty::Named {
            name: "Branching".into(),
            args: vec![],
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    assert!(branching.validate_current_lowering().is_ok());
    assert_eq!(branching.self_recursive_fields(branching.root), vec![1, 2]);
    // Any other cycle, such as mutual recursion, is rejected with its path.
    let ping = ValueEqPlan::build(
        &avocet_hir::Ty::Named {
            name: "Ping".into(),
            args: vec![],
        },
        &hir.structs,
        &hir.enums,
    )
    .unwrap();
    let error = ping.validate_current_lowering().unwrap_err();
    assert!(error.to_string().contains("pong"), "{error}");
    assert!(ping.self_recursive_fields(ping.root).is_empty());
}

/// The List nesting depth of a sequence plan with its leaf type and comparison kind.
fn list_shape(plan: &ValueEqPlan) -> (usize, String, &'static str) {
    let mut id = plan.root;
    let mut depth = 0;
    while let avocet_hir::ValueEqKind::SequenceEq { element } = &plan.node(id).kind {
        depth += 1;
        id = *element;
    }
    let node = plan.node(id);
    let kind = match node.kind {
        avocet_hir::ValueEqKind::ScalarEq => "scalar",
        avocet_hir::ValueEqKind::IdentityEq => "identity",
        avocet_hir::ValueEqKind::RecordEq { .. } => "record",
        avocet_hir::ValueEqKind::TupleEq { .. } => "tuple",
        avocet_hir::ValueEqKind::VariantEq { .. } => "variant",
        avocet_hir::ValueEqKind::MapEq { .. } => "map",
        avocet_hir::ValueEqKind::SequenceEq { .. } => "sequence",
    };
    (depth, node.ty.to_string(), kind)
}
