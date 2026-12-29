//! `E2042` for the built-in list methods that change their receiver.

use avocet_diag::SourceFile;

fn errors(source: &str) -> Vec<String> {
    let file = SourceFile::new("main.avo", source.to_string());
    let hir = avocet_hir::lower_and_check(&file, &avocet_parser::parse(&file).program);
    assert!(
        hir.diagnostics.is_empty(),
        "{source}: {:?}",
        hir.diagnostics
    );
    avocet_mir::lower_and_check(&file, &hir.program)
        .diagnostics
        .iter()
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect()
}

#[test]
fn a_list_method_that_changes_its_receiver_needs_a_mutable_place() {
    for call in ["push(1)", "pop()", "insert(0, 1)", "remove(0)", "clear()"] {
        let found = errors(&format!("fn f() {{\n let xs = [1]\n xs.{call}\n}}"));
        assert!(
            found.len() == 1 && found[0].starts_with("E2042") && found[0].contains("'xs'"),
            "{call}: {found:?}"
        );
        let found = errors(&format!("fn f() {{\n let mut xs = [1]\n xs.{call}\n}}"));
        assert!(found.is_empty(), "{call}: {found:?}");
    }
}

#[test]
fn every_kind_of_immutable_place_is_rejected() {
    for (source, name) in [
        ("fn f(xs: [i64]) { xs.push(1) }", "'xs'"),
        ("struct S { xs: [i64] }\nfn f(s: S) { s.xs.push(1) }", "'s'"),
        ("fn f(xs: [[i64]]) { xs[0].push(1) }", "'xs'"),
        (
            "fn f(rows: [[i64]]) { for row in rows { row.push(1) } }",
            "'row'",
        ),
        (
            "fn f(o: [i64]?) { match o { Some(xs) => { xs.push(1) }\n none => {} } }",
            "'xs'",
        ),
        (
            "fn f() { let xs = [1]\n let g = || { xs.push(2) }\n g() }",
            "'xs'",
        ),
    ] {
        let found = errors(source);
        assert!(
            found.len() == 1 && found[0].starts_with("E2042") && found[0].contains(name),
            "{source}: {found:?}"
        );
    }
}

#[test]
fn mutable_places_and_other_methods_are_accepted() {
    for source in [
        "fn f(xs: mut [i64]) { xs.push(1) }",
        "struct S { xs: [i64] }\nimpl S { fn add(mut self) { self.xs.push(1) } }",
        "fn f() { let mut xs = [[1]]\n xs[0].push(1) }",
        "fn f(xs: [i64]) -> [i64] { return xs.sorted().map(|x| x + 1) }",
        "fn f(xs: [i64]) -> [(i64, i64)] { return xs.enumerate() }",
    ] {
        let found = errors(source);
        assert!(found.is_empty(), "{source}: {found:?}");
    }
}

/// Hotfix 12u: a call of a function value checks its `mut` arguments as a direct call does.
#[test]
fn a_mut_argument_of_a_closure_is_a_mutable_place_passed_once() {
    let source = "struct P { x: i64 }\nfn f(c: i64) {\n    let mut n = 1\n    let mut p = P { x: 1 }\n    let one = |x: mut i64| { x += 1 }\n    let two = |x: mut i64, y: mut i64| { x += y }\n    CALL\n}\n";
    for (call, code) in [
        ("one(c)", "E2042"),
        ("one(4)", "E2042"),
        ("two(n, n)", "E2041"),
        ("two(p.x, p.x)", "E2041"),
        ("two(p.x, n)", ""),
    ] {
        let found = errors(&source.replace("CALL", call));
        let codes: Vec<&str> = found.iter().map(|d| &d[..5]).collect();
        let expected: Vec<&str> = Some(code).filter(|c| !c.is_empty()).into_iter().collect();
        assert_eq!(codes, expected, "{call}: {found:?}");
    }
}

/// Hotfix 13f: the same rules apply to a function stored in a variable.
#[test]
fn a_mut_argument_of_a_function_value_is_a_mutable_place_passed_once() {
    let source = "fn one(x: mut i64) { x += 1 }\nfn two(x: mut i64, y: mut i64) { x += y }\nfn f(c: i64) {\n    let mut n = 1\n    let g = one\n    let h = two\n    CALL\n}\n";
    for (call, code) in [("g(c)", "E2042"), ("h(n, n)", "E2041")] {
        let found = errors(&source.replace("CALL", call));
        assert!(
            found.len() == 1 && found[0].starts_with(code),
            "{call}: {found:?}"
        );
    }
    assert!(errors(&source.replace("CALL", "g(n)")).is_empty());
}
