use avocet_diag::SourceFile;
use avocet_mir::MirExprKind;

#[test]
fn equality_plan_flows_from_hir_into_cfg_mir() {
    let source = SourceFile::new(
        "value_eq_plan.avo",
        "fn same(a: f64, b: f64) -> bool { a == b }\n",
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
}
