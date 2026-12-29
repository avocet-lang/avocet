//! How the parser groups expressions and types that share tokens, shown by the parsed program
//! written back in a form that makes the grouping visible.

use avocet_diag::SourceFile;
use avocet_parser::ast::{Expr, ExprKind, Item, Stmt};
use avocet_parser::parse;

fn body(expression: &str) -> Expr {
    let source = SourceFile::new(
        "t.avo",
        format!("fn f() {{\n    let v = {expression}\n}}\n"),
    );
    let parsed = parse(&source);
    assert!(
        parsed.diagnostics.is_empty(),
        "{expression}: {:?}",
        parsed.diagnostics
    );
    let Item::Fn(f) = &parsed.program.items[0] else {
        panic!("{expression}: not a function");
    };
    let Stmt::Let(binding) = &f.body.stmts[0] else {
        panic!("{expression}: not a let");
    };
    assert_eq!(f.body.stmts.len(), 1, "{expression}");
    binding.value.clone()
}

/// The number of arguments and of explicit type arguments of a call.
fn call_shape(expression: &str) -> (usize, usize) {
    match body(expression).kind {
        ExprKind::Call {
            generic_args, args, ..
        } => (args.len(), generic_args.len()),
        other => panic!("{expression}: {other:?}"),
    }
}

#[test]
fn a_spaced_less_than_compares() {
    assert_eq!(call_shape("both(a < b, c > (d))"), (2, 0));
    assert_eq!(call_shape("both(a < b, c > (d + 1))"), (2, 0));
    assert_eq!(call_shape("both(a.x < b, c >> (d))"), (2, 0));
    assert!(matches!(
        body("[a < b, c > (d)]").kind,
        ExprKind::ListLit(items) if items.len() == 2
    ));
    // Attached to the name, `<` opens type arguments.
    assert_eq!(call_shape("pair<A, B>(d)"), (1, 2));
    assert_eq!(call_shape("wrap<Gen<A>>(d)"), (1, 1));
}
