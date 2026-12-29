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

/// Inside parentheses and brackets, a brace after a name in the head of a statement is a struct
/// literal; outside them it starts the block.
#[test]
fn delimiters_in_a_head_allow_struct_literals() {
    let text = "fn f(s: S) {
    if area(Size { w: 1, h: 2 }) > 1 {
        g()
    }
    while s.check<i64>(Size { w: 1 }) {
        g()
    }
    for x in all([Size { w: 1 }, Size { w: 2 }]) {
        g()
    }
    for x in [Size { w: 1 }] {
        g()
    }
    if m[Key { k: 1 }] == s {
        g()
    }
    match area(Size {}) {
        1 => g()
        _ => g()
    }
}
";
    let source = SourceFile::new("t.avo", text);
    let parsed = parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    assert_eq!(avocet_parser::format_source(&source).unwrap(), text);

    let source = SourceFile::new("t.avo", "fn f() {\n    if s { w: 1 } {\n    }\n}\n");
    assert!(!parse(&source).diagnostics.is_empty());
}

#[test]
fn a_map_literal_can_start_with_any_key() {
    for literal in [
        "{-1: \"a\", 0: \"b\"}",
        "{code(1): \"a\"}",
        "{code(1, |x: i64| x): \"a\"}",
        "{(1 + 2) * 3: \"a\"}",
        "{a.b: 1}",
        "{a[0]: 1}",
        "{not a: 1}",
        "{a or b: 1}",
        "{a | b: 1}",
        "{a ?? 1: 1}",
        "{P { x: 1 }.x: 1}",
        "{\n        -1: 2,\n    }",
        "{k: v}",
        "{:}",
    ] {
        assert!(
            matches!(body(literal).kind, ExprKind::MapLit(_)),
            "{literal}"
        );
    }
    for block in [
        "{ a }",
        "{ -1 }",
        "{ let a: i64 = 1 }",
        "{\n        g()\n        let a: i64 = 1\n        a\n    }",
        "{ |x: i64| x }",
        "{ a or |x: i64| x }",
        "{ g(P { x: 1 }) }",
        "{ if a { P { x: 1 } } else { P { x: 2 } } }",
        "{}",
    ] {
        assert!(matches!(body(block).kind, ExprKind::Block(_)), "{block}");
    }
}

#[test]
fn a_type_can_be_optional_twice() {
    let text = "fn f(a: i64??, b: [str??], c: i64???) -> {i64: str??} {\n    \
                let x: i64??= g<i64??>(a ?? b)\n    let y = a<b ?? c\n}\n";
    let source = SourceFile::new("t.avo", text);
    let parsed = parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    assert_eq!(
        avocet_parser::format_source(&source).unwrap(),
        "fn f(a: (i64?)?, b: [(str?)?], c: ((i64?)?)?) -> {i64: (str?)?} {\n    \
         let x: (i64?)? = g<(i64?)?>(a ?? b)\n    let y = a < b ?? c\n}\n"
    );
    let Item::Fn(f) = &parsed.program.items[0] else {
        panic!("not a function");
    };
    let span = f.params[0].ty.span;
    assert_eq!(&text[span.start..span.end], "i64??");
}

#[test]
fn a_function_type_is_a_type_argument() {
    assert_eq!(call_shape("Pool.new<fn(i64) -> i64>()"), (0, 1));
    assert_eq!(call_shape("make<fn(i64, str) -> [i64], fn()>(1)"), (1, 2));
    assert_eq!(call_shape("make<(fn(i64) -> i64)?>(1)"), (1, 1));
    assert_eq!(call_shape("make<Gen<fn() -> Gen<i64>>>(1)"), (1, 1));
    assert!(matches!(
        body("make<fn() -> i64>").kind,
        ExprKind::Instantiate { generic_args, .. } if generic_args.len() == 1
    ));
}

#[test]
fn tuple_indexes_can_be_chained() {
    for (text, fields) in [
        ("t.0.1", vec!["1", "0"]),
        ("t.0.1.2", vec!["2", "1", "0"]),
        ("t.0.1.2.3.len", vec!["len", "3", "2", "1", "0"]),
        ("t.x.10.11", vec!["11", "10", "x"]),
    ] {
        let mut value = body(text);
        assert_eq!(value.span.end - value.span.start, text.len(), "{text}");
        let mut found = Vec::new();
        while let ExprKind::Field { base, field } = value.kind {
            assert_eq!(field.span.end - field.span.start, field.name.len());
            found.push(field.name);
            value = *base;
        }
        assert_eq!(found, fields, "{text}");
        let source = SourceFile::new("t.avo", format!("fn f() {{\n    g({text})\n}}\n"));
        assert_eq!(
            avocet_parser::format_source(&source).unwrap(),
            source.content()
        );
    }
    for text in ["t.0.1e3", "t.1e3", "t.0.1_0"] {
        let source = SourceFile::new("t.avo", format!("fn f() {{\n    g({text})\n}}\n"));
        assert!(!parse(&source).diagnostics.is_empty(), "{text}");
    }
}

/// Hotfix 11z: a tree of any form has a limited number of levels, with one error at the limit.
#[test]
fn code_nested_beyond_the_limit_is_one_error() {
    let errors = |body: &str| {
        let source = SourceFile::new("t.avo", format!("fn f() {{\n    {body}\n}}\nfn g( {{\n"));
        let parsed = parse(&source);
        let codes: Vec<String> = parsed
            .diagnostics
            .iter()
            .map(|d| d.code.to_string())
            .collect();
        (codes, parsed.program.items.len())
    };
    avocet_diag::stack::with_compiler_stack(|| {
        // The start, one level (the code before and after what it contains), and the innermost
        // code, with the number of levels that the parser counts for it.
        for (start, before, inner, after, levels) in [
            ("let v = ", "(", "1", ")", 1),
            ("let v = ", "not ", "true", "", 1),
            ("let v = ", "", "1", " + 1", 1),
            ("let v = ", "", "a", ".b", 1),
            ("let v = ", "", "a", "()?", 2),
            ("let v = ", "f(", "1", ")", 2),
            ("let v = ", "[", "1", "]", 1),
            ("let v = ", "|x| ", "1", "", 1),
            ("let v = ", "if a { 1 } else ", "{ 2 }", "", 1),
            ("", "if a { ", "b()", " }", 2),
            ("", "while a { ", "b()", " }", 1),
            ("let v: ", "[", "i64", "] = 1", 1),
            ("let ", "(", "a", ",)", 1),
        ] {
            let nest = |count: usize| {
                let (before, after) = if start == "let v: " {
                    (before.repeat(count), format!("{} = 1", "]".repeat(count)))
                } else {
                    (before.repeat(count), after.repeat(count))
                };
                let end = if start == "let " { " = b" } else { "" };
                errors(&format!("{start}{before}{inner}{after}{end}"))
            };
            // The rest of the file is read, and its error reported, up to the limit only.
            let (below, items) = nest(8000 / levels);
            assert!(
                !below.is_empty() && !below.contains(&"E1031".to_string()),
                "{before}{after}: {below:?}"
            );
            assert!(items > 0, "{before}{after}");
            assert_eq!(
                nest(8300 / levels),
                (vec!["E1031".to_string()], 0),
                "{before}{after}"
            );
        }
        // The levels around a string count for the code interpolated into it.
        let (open, close) = ("(".repeat(8150), ")".repeat(8150));
        let (start, end) = ("\"{".repeat(50), "}\"".repeat(50));
        let text = format!("let v = {open}{start}1{end}{close}");
        assert_eq!(errors(&text), (vec!["E1031".to_string()], 0));
    });
}
