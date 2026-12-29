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
