use avocet_diag::SourceFile;
use avocet_mir::{MirCfgBody, MirExprKind, MirInst, MirOperand, MirRvalue};
use avocet_parser::BinaryOp;

/// The right-hand sides assigned in `cfg`, in block order.
fn rvalues(cfg: &MirCfgBody) -> Vec<&MirRvalue> {
    cfg.blocks
        .iter()
        .flat_map(|block| &block.insts)
        .filter_map(|inst| match inst {
            MirInst::Assign { rvalue, .. } => Some(rvalue),
            _ => None,
        })
        .collect()
}

/// The generated equality functions `cfg` calls.
fn equality_calls(cfg: &MirCfgBody) -> Vec<&str> {
    rvalues(cfg)
        .into_iter()
        .filter_map(|rvalue| match rvalue {
            MirRvalue::Call { callee, .. } if avocet_mir::value_eq_glue::is_eq_function(callee) => {
                Some(callee.as_str())
            }
            _ => None,
        })
        .collect()
}

/// Whether `cfg` compares two operands with the scalar `op`.
fn has_scalar_comparison(cfg: &MirCfgBody, op: BinaryOp) -> bool {
    rvalues(cfg)
        .into_iter()
        .any(|rvalue| matches!(rvalue, MirRvalue::Binary { op: found, .. } if *found == op))
}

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
    // A scalar plan reaches the CFG as the comparison of its operands' type; no plan table.
    let cfg = &mir.program.functions[0].cfg;
    assert!(has_scalar_comparison(cfg, BinaryOp::Eq), "{}", cfg.dump());
    assert!(equality_calls(cfg).is_empty(), "{}", cfg.dump());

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
    assert!(has_scalar_comparison(&concrete.cfg, BinaryOp::Ne));
    assert!(equality_calls(&concrete.cfg).is_empty());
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
    // The comparable instance calls the generated function of its concrete type.
    let point = avocet_mir::value_eq_glue::eq_function_name(&avocet_hir::Ty::Named {
        name: "Point".into(),
        args: vec![],
    });
    assert!(mir.program.functions.iter().any(|function| {
        function.sig.name.starts_with("same__") && equality_calls(&function.cfg) == [point.as_str()]
    }));
    assert!(
        mir.program
            .functions
            .iter()
            .any(|function| function.sig.name == point)
    );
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
    // The loop compares integers (`_t == 97`): nothing may treat that byte as a string. The
    // other comparison keeps its string operands.
    let comparisons: Vec<(&MirOperand, &MirOperand)> = rvalues(cfg)
        .into_iter()
        .filter_map(|rvalue| match rvalue {
            MirRvalue::Binary {
                op: BinaryOp::Eq,
                left,
                right,
            } => Some((left, right)),
            _ => None,
        })
        .collect();
    assert_eq!(comparisons.len(), 2, "{}", cfg.dump());
    assert!(matches!(comparisons[0].1, MirOperand::ConstInt(byte) if byte == "97"));
    assert!(matches!(comparisons[1].1, MirOperand::ConstStr(text) if text == "b"));
    assert!(equality_calls(cfg).is_empty());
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

#[test]
fn structural_equality_calls_one_borrowing_function_per_compared_type() {
    let source = SourceFile::new(
        "value_eq_functions.avo",
        r#"
struct Item { id: i64, tags: [str] }
enum Event {
    Empty
    Moved(i64, Item?)
}
fn items(a: [Item?], b: [Item?]) -> bool { a == b }
fn nested(a: Result<Item?, str>, b: Result<Item?, str>) -> bool { a != b }
fn pairs(a: (i64, [i64]), b: (i64, [i64])) -> bool { a == b }
fn events(a: [Event], b: [Event]) -> bool { a == b }
fn again(a: [Item?], b: [Item?]) -> bool { a != b }
"#,
    );
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let mir = avocet_mir::lower_and_check(&source, &hir.program);
    assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
    let function = |name: &str| {
        mir.program
            .functions
            .iter()
            .find(|f| f.sig.name == name)
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    let item = avocet_hir::Ty::Named {
        name: "Item".into(),
        args: vec![],
    };
    let items_ty = avocet_hir::Ty::List(Box::new(avocet_hir::Ty::Optional(Box::new(item.clone()))));
    let items_eq = avocet_mir::value_eq_glue::eq_function_name(&items_ty);
    // Both comparisons of `[Item?]` share one function; `!=` negates its result.
    assert_eq!(equality_calls(&function("items").cfg), [items_eq.as_str()]);
    assert_eq!(equality_calls(&function("again").cfg), [items_eq.as_str()]);
    assert!(
        rvalues(&function("again").cfg)
            .iter()
            .any(|rvalue| matches!(
                rvalue,
                MirRvalue::Unary {
                    op: avocet_parser::UnaryOp::Not,
                    ..
                }
            ))
    );
    assert_eq!(
        mir.program
            .functions
            .iter()
            .filter(|f| f.sig.name == items_eq)
            .count(),
        1
    );
    // Each nested part has its own function, called from its parent's.
    for ty in [
        item.clone(),
        avocet_hir::Ty::Optional(Box::new(item.clone())),
        avocet_hir::Ty::Result {
            ok: Box::new(avocet_hir::Ty::Optional(Box::new(item.clone()))),
            err: Box::new(avocet_hir::Ty::Str),
        },
        avocet_hir::Ty::List(Box::new(avocet_hir::Ty::Str)),
        avocet_hir::Ty::Tuple(vec![
            avocet_hir::Ty::I64,
            avocet_hir::Ty::List(Box::new(avocet_hir::Ty::I64)),
        ]),
        avocet_hir::Ty::Named {
            name: "Event".into(),
            args: vec![],
        },
    ] {
        function(&avocet_mir::value_eq_glue::eq_function_name(&ty));
    }
    // A generated function borrows both operands and changes no reference count.
    for generated in mir
        .program
        .functions
        .iter()
        .filter(|f| avocet_mir::value_eq_glue::is_eq_function(&f.sig.name))
    {
        assert!(!generated.sig.is_pub, "{}", generated.sig.name);
        assert!(
            generated
                .cfg
                .params
                .iter()
                .all(|p| p.ownership == avocet_mir::ParamOwnership::Borrowed),
            "{}",
            generated.cfg.dump()
        );
        let rc_ops = generated
            .cfg
            .blocks
            .iter()
            .flat_map(|block| &block.insts)
            .filter(|inst| matches!(inst, MirInst::Dup { .. } | MirInst::Drop { .. }))
            .count();
        assert_eq!(rc_ops, 0, "{}", generated.cfg.dump());
    }
}

#[test]
fn recursive_records_compare_in_a_loop_without_recursive_calls() {
    let source = SourceFile::new(
        "value_eq_recursive.avo",
        r#"
struct Cell { value: i64, next: Cell? }
struct Tree { label: str, left: Tree?, right: Tree? }
fn cells(a: Cell, b: Cell) -> bool { a == b }
fn trees(a: Tree, b: Tree) -> bool { a != b }
fn maybe(a: Cell?, b: Cell?) -> bool { a == b }
"#,
    );
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let mir = avocet_mir::lower_and_check(&source, &hir.program);
    assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
    let named = |name: &str| avocet_hir::Ty::Named {
        name: name.into(),
        args: vec![],
    };
    let function = |ty: &avocet_hir::Ty| {
        let name = avocet_mir::value_eq_glue::eq_function_name(ty);
        mir.program
            .functions
            .iter()
            .find(|f| f.sig.name == name)
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    let rc_ops = |cfg: &MirCfgBody| {
        cfg.blocks
            .iter()
            .flat_map(|block| &block.insts)
            .filter(|inst| matches!(inst, MirInst::Dup { .. } | MirInst::Drop { .. }))
            .count()
    };
    // RFC-0019: the native stack does not grow with the value depth, so a recursive Record's
    // function calls no equality function of its own type or of its optional.
    for record in ["Cell", "Tree"] {
        let cfg = &function(&named(record)).cfg;
        assert!(equality_calls(cfg).is_empty(), "{}", cfg.dump());
    }
    // One recursive field: two borrowed cursors, no work stack and no reference counting.
    let cell = &function(&named("Cell")).cfg;
    assert_eq!(rc_ops(cell), 0, "{}", cell.dump());
    assert!(
        cell.locals
            .iter()
            .all(|l| !matches!(l.ty, avocet_hir::Ty::List(_))),
        "{}",
        cell.dump()
    );
    assert!(
        cell.locals
            .iter()
            .filter(|l| l.ty == named("Cell") && !l.is_param)
            .all(|l| l.borrowed),
        "{}",
        cell.dump()
    );
    // Several recursive fields: the deferred pairs go to one explicit List work stack of
    // references that own nothing, so no Record is retained or released.
    let tree = &function(&named("Tree")).cfg;
    let reference = avocet_hir::Ty::Named {
        name: avocet_ffi::FFI_PTR.into(),
        args: vec![named("Tree")],
    };
    let stack = avocet_hir::Ty::List(Box::new(reference));
    let stacks: Vec<_> = tree
        .locals
        .iter()
        .filter(|l| matches!(l.ty, avocet_hir::Ty::List(_)))
        .map(|l| &l.ty)
        .collect();
    assert_eq!(stacks, [&stack], "{}", tree.dump());
    for inst in tree.blocks.iter().flat_map(|block| &block.insts) {
        match inst {
            MirInst::Dup { .. } => panic!("{}", tree.dump()),
            MirInst::Drop { ty, .. } => assert_eq!(ty, &stack, "{}", tree.dump()),
            _ => {}
        }
    }
    // `Cell?` compares its payloads with the Record's function.
    let maybe = &function(&avocet_hir::Ty::Optional(Box::new(named("Cell")))).cfg;
    assert_eq!(
        equality_calls(maybe),
        [avocet_mir::value_eq_glue::eq_function_name(&named("Cell")).as_str()]
    );
}

/// The CFG of the first function of `source`.
fn first_cfg(source: &str) -> MirCfgBody {
    let source = SourceFile::new("operands.avo", source);
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let mir = avocet_mir::lower_and_check(&source, &hir.program);
    assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
    mir.program.functions[0].cfg.clone()
}

/// A comparison borrows the variables it names: it copies, moves and retains neither of them.
/// Only an operand that a later one can change is read into a temporary first.
#[test]
fn only_an_operand_that_can_change_is_read_early() {
    let takes_reference = |cfg: &MirCfgBody| {
        cfg.blocks.iter().flat_map(|block| &block.insts).any(|inst| {
            matches!(inst, MirInst::Dup { .. })
                || matches!(inst, MirInst::Assign { rvalue: MirRvalue::Use(MirOperand::Place(_)), place, .. }
                    if !matches!(place, avocet_mir::MirPlace::ReturnSlot))
        })
    };
    let grow = "fn grow(xs: mut [i64]) -> [i64] {\n    xs.push(9)\n    return xs\n}\n";
    for borrowed in [
        "fn f(a: [i64], b: [i64]) -> bool { return a == b }\n",
        "fn f(a: [i64]) -> bool { return a == a }\n",
        "fn f(a: mut [i64], b: mut [i64]) -> bool { return a == grow(b) }\n",
    ] {
        let cfg = first_cfg(&format!("{borrowed}{grow}"));
        assert!(!takes_reference(&cfg), "{}", cfg.dump());
        assert_eq!(equality_calls(&cfg).len(), 1, "{}", cfg.dump());
    }
    let cfg = first_cfg(&format!(
        "fn f(a: mut [i64]) -> bool {{ return a == grow(a) }}\n{grow}"
    ));
    assert!(takes_reference(&cfg), "{}", cfg.dump());
}
