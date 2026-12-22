use avocet_diag::SourceFile;
use avocet_hir::{HirStmt, IterationAdapterKind, IterationFact, IterationSideEffectSet};
use avocet_mir::MirStmt;

fn compile(text: &str) -> (avocet_hir::HirProgram, avocet_mir::MirProgram) {
    let source = SourceFile::new("iteration-adapters.avo", text);
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let mir = avocet_mir::lower_and_check(&source, &hir.program);
    assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
    (hir.program, mir.program)
}

fn first_for_hir(program: &avocet_hir::HirProgram) -> &avocet_hir::HirIterationPlan {
    let function = program.functions.first().expect("function");
    function
        .body
        .stmts
        .iter()
        .find_map(|stmt| match stmt {
            HirStmt::For { plan, .. } => Some(plan),
            _ => None,
        })
        .expect("for plan")
}

fn first_for_mir(program: &avocet_mir::MirProgram) -> &avocet_mir::MirIterationPlan {
    let function = program.functions.first().expect("function");
    function
        .body
        .stmts
        .iter()
        .find_map(|stmt| match stmt {
            MirStmt::For { plan, .. } => Some(plan),
            _ => None,
        })
        .expect("for plan")
}

#[test]
fn adapter_graph_preserves_composition_and_rejects_unknown_fusion() {
    let text = r#"
fn run(xs: [i64]) -> i64 {
    let mut total = 0
    for value in xs.map(|item| item).filter(|item| item > 0) {
        total += value
    }
    total
}
"#;
    let (hir, mir) = compile(text);

    let plan = first_for_hir(&hir);
    let graph = plan
        .adapters
        .as_ref()
        .unwrap_or_else(|| panic!("missing adapter graph for {:#?}", plan.source));
    assert_eq!(graph.nodes.len(), 2);
    assert_eq!(graph.nodes[0].kind, IterationAdapterKind::Map);
    assert_eq!(graph.nodes[1].kind, IterationAdapterKind::Filter);
    let identity = graph.nodes[0].closure.as_ref().expect("map closure");
    assert_eq!(identity.identity_parameter, Some(0));
    assert_eq!(
        identity.effects.side_effects,
        IterationFact::Known(IterationSideEffectSet::None)
    );
    assert_eq!(
        graph.nodes[1]
            .closure
            .as_ref()
            .unwrap()
            .effects
            .side_effects,
        IterationFact::Unknown
    );
    assert!(!graph.permits_pure_fusion());

    let optimized = first_for_mir(&mir);
    let graph = optimized.adapters.as_ref().expect("MIR adapter graph");
    assert!(!graph.nodes[0].elided);
    assert!(!graph.nodes[1].elided);
    assert!(!graph.permits_pure_fusion());
}

#[test]
fn non_identity_map_is_not_elided_when_callback_facts_are_unknown() {
    let text = r#"
fn run(xs: [i64]) -> i64 {
    let mut total = 0
    for value in xs.map(|item| item + 1) {
        total += value
    }
    total
}
"#;
    let (hir, mir) = compile(text);
    let plan = first_for_hir(&hir);
    let graph = plan
        .adapters
        .as_ref()
        .unwrap_or_else(|| panic!("missing adapter graph for {:#?}", plan.source));
    assert_eq!(graph.nodes.len(), 1);
    assert_eq!(
        graph.nodes[0].closure.as_ref().unwrap().effects.traps,
        IterationFact::Unknown
    );
    assert!(!first_for_mir(&mir).adapters.as_ref().unwrap().nodes[0].elided);
}

#[test]
fn identity_map_loop_uses_the_source_list_directly() {
    let text = r#"
fn run(xs: [i64]) -> i64 {
    let mut total = 0
    for value in xs.map(|item| item) {
        total += value
    }
    total
}
"#;
    let (hir, mir) = compile(text);
    let hir_graph = first_for_hir(&hir).adapters.as_ref().expect("HIR graph");
    assert_eq!(hir_graph.nodes.len(), 1);
    let plan = first_for_mir(&mir);
    assert!(plan.adapters.as_ref().unwrap().nodes[0].elided);
    assert!(matches!(
        plan.source,
        avocet_mir::MirIterationSource::Expression(_)
    ));
}

#[test]
fn composed_identity_maps_are_elided_only_after_the_graph_gate_passes() {
    let text = r#"
fn run(xs: [i64]) -> i64 {
    let mut total = 0
    for value in xs.map(|item| item).map(|item| item) {
        total += value
    }
    total
}
"#;
    let (hir, mir) = compile(text);
    let graph = first_for_hir(&hir).adapters.as_ref().expect("HIR graph");
    assert_eq!(graph.nodes.len(), 2);
    assert!(graph.permits_pure_fusion());

    let graph = first_for_mir(&mir).adapters.as_ref().expect("MIR graph");
    assert!(
        graph.nodes.iter().all(|node| node.elided),
        "{:#?}",
        graph.nodes
    );
}
