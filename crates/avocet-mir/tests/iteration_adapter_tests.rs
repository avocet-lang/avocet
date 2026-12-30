use avocet_diag::SourceFile;
use avocet_hir::{
    HirStmt, IterationAdapterKind, IterationEffectSummary, IterationFact, IterationItemDependency,
    IterationOwnership, IterationSideEffectSet, IterationTermination, IterationTrapSet,
};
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
    for value in xs.map(|item| item).filter(|item| positive(item)) {
        total += value
    }
    total
}
fn positive(x: i64) -> bool { x > 0 }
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
fn non_identity_map_is_not_elided() {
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
        IterationFact::Known(IterationTrapSet::MayTrap)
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

/// The summary of the closure of the last adapter in `for _ in {adapters} {}`.
fn closure_effects(adapters: &str) -> IterationEffectSummary {
    let (hir, _) = compile(&format!(
        "struct Even {{ n: i64, invariant n % 2 == 0 }}
fn run(xs: [i64], fs: [f64], ss: [str]) {{
    let mut seen = 0
    for _ in {adapters} {{ seen += 1 }}
    println(seen)
}}
fn call(x: i64) -> i64 {{ x }}
fn main() {{ run([1], [1.0], [\"a\"]) }}
"
    ));
    let graph = first_for_hir(&hir).adapters.as_ref();
    let graph = graph.unwrap_or_else(|| panic!("no adapter graph for {adapters}"));
    let closure = graph.nodes.last().unwrap().closure.as_ref();
    closure.unwrap().effects.clone()
}

#[test]
fn closures_are_pure_only_when_every_part_is_known() {
    use IterationFact::{Known, Unknown};
    let none = Known(IterationSideEffectSet::None);
    let occurs = Known(IterationSideEffectSet::MayOccur);
    let safe = Known(IterationTrapSet::None);
    let may_trap = Known(IterationTrapSet::MayTrap);
    let finite = Known(IterationTermination::Finite);
    for (adapters, side_effects, traps, termination) in [
        // Comparisons and float arithmetic do nothing else.
        (
            "xs.filter(|x| x > 0)",
            none.clone(),
            safe.clone(),
            finite.clone(),
        ),
        (
            "xs.filter(|x| x != 1 and not (x < 0))",
            none.clone(),
            safe.clone(),
            finite.clone(),
        ),
        (
            "fs.map(|x| x * 2.0 + 1.0)",
            none.clone(),
            safe.clone(),
            finite.clone(),
        ),
        (
            "ss.map(|x| \"<{x}>\" + x)",
            none.clone(),
            safe.clone(),
            finite.clone(),
        ),
        (
            "xs.map(|x| (x, if x > 0 { 1 } else { -1 }))",
            none.clone(),
            safe.clone(),
            finite.clone(),
        ),
        (
            "fs.map(|x| {\n let y = x\n if y > 1.0 { return 0.0 }\n y })",
            none.clone(),
            safe.clone(),
            finite.clone(),
        ),
        (
            "xs.map(|x| match x { 0 => none, n => Some(n) })",
            none.clone(),
            safe.clone(),
            finite.clone(),
        ),
        // A change of the closure's own variable is not visible outside.
        (
            "fs.map(|x| {\n let mut y = x\n y += 1.0\n y })",
            none.clone(),
            safe.clone(),
            finite.clone(),
        ),
        // Integer arithmetic, indexing, conversions and checks can trap.
        (
            "xs.map(|x| x + 1)",
            none.clone(),
            may_trap.clone(),
            finite.clone(),
        ),
        (
            "xs.map(|x| -x)",
            none.clone(),
            may_trap.clone(),
            finite.clone(),
        ),
        (
            "xs.map(|x| x << 1)",
            none.clone(),
            may_trap.clone(),
            finite.clone(),
        ),
        (
            "xs.map(|x| xs[0])",
            none.clone(),
            may_trap.clone(),
            finite.clone(),
        ),
        (
            "fs.map(|x| i64(x))",
            none.clone(),
            may_trap.clone(),
            finite.clone(),
        ),
        (
            "xs.map(|x| {\n assert x > 0\n 1 })",
            none.clone(),
            may_trap.clone(),
            finite.clone(),
        ),
        (
            "xs.map(|x| {\n for i in 0..3 by x { }\n 1 })",
            none.clone(),
            may_trap.clone(),
            finite.clone(),
        ),
        // An invariant is checked when the struct is built.
        (
            "xs.map(|x| Even { n: x })",
            none.clone(),
            Unknown,
            finite.clone(),
        ),
        (
            "ss.map(|x| x.trim())",
            none.clone(),
            Unknown,
            finite.clone(),
        ),
        (
            "xs.map(|x| {\n while x > 0 { }\n 1 })",
            none.clone(),
            safe.clone(),
            Unknown,
        ),
        // Output, changes of outer variables and calls.
        (
            "xs.map(|x| {\n print(\"a\")\n 1 })",
            occurs.clone(),
            Unknown,
            finite.clone(),
        ),
        (
            "fs.map(|x| {\n seen = 1\n 1 })",
            occurs.clone(),
            safe.clone(),
            finite.clone(),
        ),
        ("xs.map(|x| call(x))", Unknown, Unknown, Unknown),
        ("xs.map(call)", Unknown, Unknown, Unknown),
    ] {
        let effects = closure_effects(adapters);
        assert_eq!(effects.side_effects, side_effects, "{adapters}");
        assert_eq!(effects.traps, traps, "{adapters}");
        assert_eq!(effects.termination, termination, "{adapters}");
    }
}

#[test]
fn closures_tell_whose_value_they_return_and_what_it_depends_on() {
    use IterationFact::{Known, Unknown};
    let borrowed = Known(IterationOwnership::SourceRetainedItemBorrowed);
    let owned = Known(IterationOwnership::OwnedResult);
    let independent = Known(IterationItemDependency::Independent);
    let earlier = Known(IterationItemDependency::DependsOnEarlierItems);
    for (adapters, ownership, dependency) in [
        ("ss.map(|x| x)", borrowed.clone(), independent.clone()),
        (
            "ss.filter(|x| x == \"a\")",
            borrowed.clone(),
            independent.clone(),
        ),
        ("ss.map(|x| x + x)", owned.clone(), independent.clone()),
        (
            "xs.map(|x| {\n seen = seen + x\n seen })",
            Unknown,
            earlier.clone(),
        ),
        ("xs.map(|x| call(x))", Unknown, Unknown),
    ] {
        let effects = closure_effects(adapters);
        assert_eq!(effects.ownership, ownership, "{adapters}");
        assert_eq!(effects.item_dependencies, dependency, "{adapters}");
    }
}

/// An identity `map` before other adapters is not copied when all of them are proven pure.
#[test]
fn identity_map_is_elided_before_a_pure_filter() {
    for (predicate, elided) in [("x > 0", true), ("x + 1 > 0", false), ("f(x)", false)] {
        let (_, mir) = compile(&format!(
            "fn run(xs: [i64]) -> i64 {{
    let mut n = 0
    for x in xs.map(|x| x).filter(|x| {predicate}) {{ n += x }}
    n
}}
fn f(x: i64) -> bool {{ x > 0 }}
"
        ));
        let graph = first_for_mir(&mir).adapters.as_ref().expect("MIR graph");
        assert_eq!(graph.nodes[0].elided, elided, "{predicate}");
        assert!(!graph.nodes[1].elided, "{predicate}");
    }
}

/// A block that runs an adapter for another purpose is not that adapter.
#[test]
fn adapters_inside_a_source_block_are_not_its_adapters() {
    let (hir, _) = compile(
        "fn run(xs: [i64], ys: [i64]) {
    for y in ({
        for x in xs.map(|x| x) { println(x) }
        ys
    }) { println(y) }
}
",
    );
    assert!(first_for_hir(&hir).adapters.is_none());
}
