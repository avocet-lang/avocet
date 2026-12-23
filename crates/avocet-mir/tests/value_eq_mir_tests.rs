use avocet_diag::SourceFile;
use avocet_mir::MirExprKind;

#[test]
fn equality_plan_flows_from_hir_into_cfg_mir() {
    let source = SourceFile::new(
        "value_eq_plan.avo",
        "fn same(a: f64, b: f64) -> bool { a == b }\nfn same_generic<T>(a: T, b: T) -> bool { a != b }\nfn main() { same_generic(1.0, 2.0) }\n",
    );
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    assert_eq!(hir.program.value_eq_plans.len(), 1);

    let mir = avocet_mir::lower_and_check(&source, &hir.program);
    assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
    let equality = mir.program.functions[0]
        .body
        .tail_expr
        .as_deref()
        .expect("function should have a tail expression");
    let MirExprKind::Binary {
        op,
        value_eq_plan: Some(plan),
        ..
    } = &equality.kind
    else {
        panic!("tree MIR should retain the equality plan");
    };
    assert_eq!(*op, avocet_parser::BinaryOp::Eq);
    assert_eq!(plan.node(plan.root).ty, avocet_hir::Ty::F64);
    assert_eq!(
        mir.program.functions[0]
            .cfg
            .value_eq_plans
            .get(&equality.span)
            .map(|cfg_plan| cfg_plan.node(cfg_plan.root).ty.clone()),
        Some(avocet_hir::Ty::F64)
    );

    let generic = mir
        .program
        .functions
        .iter()
        .find(|function| function.sig.name == "same_generic")
        .expect("generic template should remain in MIR");
    let equality = generic.body.tail_expr.as_deref().expect("generic tail");
    let MirExprKind::Binary {
        op,
        value_eq_plan: None,
        value_eq_requirement: Some(requirement),
        ..
    } = &equality.kind
    else {
        panic!("generic MIR should retain its deferred equality requirement");
    };
    assert_eq!(*op, avocet_parser::BinaryOp::Ne);
    assert_eq!(requirement.op, avocet_parser::BinaryOp::Ne);
    assert_eq!(requirement.operand_ty, generic.sig.params[0].ty);
    assert_eq!(requirement.span, equality.span);

    let concrete = mir
        .program
        .functions
        .iter()
        .find(|function| function.sig.name.starts_with("same_generic__"))
        .expect("called generic should have a concrete specialization");
    let equality = concrete
        .body
        .tail_expr
        .as_deref()
        .expect("specialized tail");
    let MirExprKind::Binary {
        value_eq_plan: Some(plan),
        value_eq_requirement: Some(requirement),
        ..
    } = &equality.kind
    else {
        panic!("specialized generic should receive a concrete equality plan");
    };
    assert_eq!(plan.node(plan.root).ty, avocet_hir::Ty::F64);
    assert!(!requirement.deferred);
    assert_eq!(
        concrete
            .cfg
            .value_eq_plans
            .get(&equality.span)
            .map(|cfg_plan| cfg_plan.node(cfg_plan.root).ty.clone()),
        Some(avocet_hir::Ty::F64)
    );
}

#[test]
fn unsupported_generic_equality_is_diagnosed_after_specialization() {
    let source = SourceFile::new(
        "value_eq_generic_unsupported.avo",
        r#"
struct Holder {
    callback: fn(i64) -> i64
}
struct Point {
    value: i64
}
fn increment(value: i64) -> i64 { value + 1 }
fn same<T>(left: T, right: T) -> bool { left == right }
fn main() {
    let value = Holder { callback: increment }
    same(value, value)
    let point = Point { value: 3 }
    same(point, point)
}
"#,
    );
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let mir = avocet_mir::lower_and_check(&source, &hir.program);
    assert_eq!(mir.program.value_eq_errors.len(), 1);
    assert!(mir.diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "E4001"
            && diagnostic.message.contains("Holder")
            && diagnostic.message.contains("callback")
    }));
    assert!(mir.program.functions.iter().any(|function| {
        function.sig.name.starts_with("same__")
            && function.cfg.value_eq_plans.values().any(|plan| {
                plan.node(plan.root).ty
                    == avocet_hir::Ty::Named {
                        name: "Point".into(),
                        args: vec![],
                    }
            })
    }));
}

#[test]
fn a_character_compared_as_a_byte_has_no_equality_plan() {
    let source = SourceFile::new(
        "ascii_eq.avo",
        "fn count(text: str, s: str) -> i64 {\n    let mut n = 0\n    for c in text {\n        if c == \"a\" { n += 1 }\n    }\n    if s == \"b\" { n += 1 }\n    return n\n}\n",
    );
    let parsed = avocet_parser::parse(&source);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let mir = avocet_mir::lower_and_check(&source, &hir.program);
    let cfg = &mir.program.functions[0].cfg;
    // The loop compares integers (`_t == 97`); a string plan there would make a backend read the
    // byte as a string pointer. The other comparison keeps its plan.
    let compared: Vec<&str> = cfg
        .value_eq_plans
        .keys()
        .map(|span| &source.content()[span.start..span.end])
        .collect();
    assert_eq!(compared, ["s == \"b\""]);
}

/// Lowers `code` and returns the messages of its MIR diagnostics.
fn mir_messages(code: &str) -> Vec<String> {
    let source = SourceFile::new("value_eq_generic_impl.avo", code);
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    avocet_mir::lower_and_check(&source, &hir.program)
        .diagnostics
        .into_iter()
        .map(|diagnostic| diagnostic.message)
        .collect()
}

const PAIR: &str = "struct Pair<T> {\n    a: T\n    b: T\n}\nfn eq<U>(a: U, b: U) -> bool { a == b }\nimpl<T> Pair<T> {\n    fn same(self) -> bool { self.a == self.b }\n    fn same_through_call(self) -> bool { eq(self.a, self.b) }\n}\nfn inc(x: i64) -> i64 { x + 1 }\n";

#[test]
fn generic_impl_equality_waits_for_concrete_type_arguments() {
    for main in [
        "fn main() {}\n",
        "fn main() {\n    let pair = Pair { a: 1, b: 1 }\n    println(pair.same())\n    println(pair.same_through_call())\n}\n",
    ] {
        let messages = mir_messages(&format!("{PAIR}{main}"));
        assert!(messages.is_empty(), "{messages:?}");
    }
}

#[test]
fn generic_impl_equality_rejects_an_incomparable_instance() {
    for method in ["same", "same_through_call"] {
        let messages = mir_messages(&format!(
            "{PAIR}fn main() {{\n    let pair = Pair {{ a: inc, b: inc }}\n    println(pair.{method}())\n}}\n"
        ));
        assert_eq!(messages.len(), 1, "{method}: {messages:?}");
        assert!(messages[0].contains("fn(i64) -> i64"), "{messages:?}");
    }
}

#[test]
fn generic_comparison_with_none_ignores_the_payload_type() {
    let messages = mir_messages(
        "struct Handler {\n    run: fn(i64) -> i64\n}\nfn inc(x: i64) -> i64 { x + 1 }\nfn is_none<T>(value: T?) -> bool { value == none }\nfn main() {\n    let handler: Handler? = Some(Handler { run: inc })\n    println(is_none(handler))\n}\n",
    );
    assert!(messages.is_empty(), "{messages:?}");
}
