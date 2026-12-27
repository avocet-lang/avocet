//! `E4028`: a public function signature cannot name a private type of its module.

use avocet_diag::{Diagnostic, SourceFile};

fn check(source: &str) -> Vec<Diagnostic> {
    let file = SourceFile::new("api.avo", source.to_string());
    let ast = avocet_parser::parse(&file);
    assert!(ast.diagnostics.is_empty(), "{:?}", ast.diagnostics);
    avocet_hir::lower_and_check(&file, &ast.program).diagnostics
}

/// The code and the primary line and column of each diagnostic.
fn found(source: &str) -> Vec<(String, usize, usize)> {
    check(source)
        .iter()
        .map(|d| (d.code.clone(), d.spans[0].line, d.spans[0].col_start))
        .collect()
}

fn private_at(line: usize, col: usize) -> (String, usize, usize) {
    ("E4028".to_string(), line, col)
}

#[test]
fn parameters_returns_and_nested_types_are_reported_at_the_name() {
    for (ty, offset) in [
        ("P", 0),
        ("E", 0),
        ("[P]", 1),
        ("P?", 0),
        ("{str: P}", 6),
        ("(i64, P)", 6),
        ("Result<i64, E>", 12),
        ("fn(P) -> i64", 3),
        ("fn(i64) -> P", 11),
        ("Id<P>", 3),
        ("Box<P>", 4),
        ("[{str: (i64, P?)}]", 13),
    ] {
        let decls = "struct P { n: i64 }\nenum E { A }\npub struct Box<T> { v: T }\n";
        assert_eq!(
            found(&format!("{decls}pub fn take(value: {ty}) {{}}\n")),
            [private_at(4, 20 + offset)],
            "parameter {ty}"
        );
        assert_eq!(
            found(&format!(
                "{decls}pub fn give(value: mut {ty}) -> i64 {{ return 1 }}\n"
            )),
            [private_at(4, 24 + offset)],
            "mut parameter {ty}"
        );
        assert_eq!(
            found(&format!(
                "{decls}pub async fn give(f: fn() -> {ty}) -> {ty} {{ return f() }}\n"
            )),
            [private_at(4, 30 + offset)],
            "return {ty}: one report per type and signature"
        );
        assert_eq!(
            found(&format!("{decls}fn take(value: {ty}) {{}}\n")),
            [],
            "private function {ty}"
        );
    }
}

#[test]
fn each_type_and_each_function_is_reported() {
    assert_eq!(
        found(
            "struct A { n: i64 }\nenum B { X }\npub fn f(a: A, b: [B], c: A) -> B { return B.X }\n\
             pub fn g(a: A) {}\n"
        ),
        [private_at(3, 13), private_at(3, 20), private_at(4, 13)]
    );
}

#[test]
fn public_types_type_parameters_and_builtins_are_accepted() {
    assert_eq!(
        found(
            r#"pub struct P { n: i64 }
struct T { n: i64 }
struct Hidden { n: i64 }
pub struct Holder { h: Hidden }
pub fn own(p: P, h: Holder) -> P { return p }
pub fn shadowed<T>(value: T) -> [T] { return [value] }
pub fn std(id: Id<i64>, r: Result<i64, str>) -> i64 { let h = Hidden { n: 1 } return h.n }
impl P {
    pub fn me(self) -> Self { return self }
    fn helper(self) -> Hidden { return Hidden { n: self.n } }
}
"#
        ),
        []
    );
}

#[test]
fn methods_follow_the_visibility_of_their_type_and_trait() {
    // `Open.get` and `Shown.show` are public API; nothing outside can call the others.
    assert_eq!(
        found(
            r#"struct Hidden { n: i64 }
pub struct Open { n: i64 }
pub trait Shown { fn show(self) -> Hidden }
trait Inner { fn inner(self) -> Hidden }
impl Open { pub fn get(self) -> Hidden { return Hidden { n: 1 } } }
impl Hidden { pub fn same(self, o: Hidden) -> Hidden { return o } }
impl Inner for Open { fn inner(self) -> Hidden { return Hidden { n: 2 } } }
"#
        ),
        [private_at(3, 36), private_at(5, 33)]
    );
}

#[test]
fn unresolved_and_imported_private_types_keep_their_own_error() {
    assert!(
        found("struct P { n: i64 }\npub fn f(a: Missing) {}\n")
            .iter()
            .all(|(code, ..)| code != "E4028")
    );

    let lib = SourceFile::new("lib.avo", "struct P { n: i64 }\npub struct Q { n: i64 }\n");
    let main = SourceFile::new(
        "main.avo",
        "use lib\nstruct Q { n: i64 }\npub fn a(p: lib.P) {}\npub fn b(q: lib.Q) {}\n",
    );
    let (lib_ast, main_ast) = (avocet_parser::parse(&lib), avocet_parser::parse(&main));
    let project = avocet_hir::lower_project(&[
        ("lib".to_string(), &lib, &lib_ast.program),
        ("main".to_string(), &main, &main_ast.program),
    ]);
    let codes: Vec<_> = project
        .diagnostics
        .iter()
        .map(|d| d.code.as_str())
        .collect();
    assert_eq!(codes, ["E4011"], "{:?}", project.diagnostics);
}

#[test]
fn either_suggested_change_fixes_the_error() {
    let source = "/// pub struct \n@deprecated(note: \"pub fn \")\nstruct P { n: i64 }\n\
                  /// pub fn \npub async fn get(p: P) -> i64 { return p.n }\n";
    let diagnostics = check(source);
    let [diagnostic] = diagnostics
        .iter()
        .filter(|d| d.code == "E4028")
        .collect::<Vec<_>>()[..]
    else {
        panic!("{diagnostics:?}");
    };
    assert_eq!(diagnostic.spans[1].line, 3);
    assert_eq!(diagnostic.patches.len(), 2);
    for (patch, expected) in diagnostic.patches.iter().zip([
        "pub struct P { n: i64 }",
        "async fn get(p: P) -> i64 { return p.n }",
    ]) {
        assert!(!patch.safe_auto_apply);
        let edit = &patch.edits[0];
        let mut lines: Vec<String> = source.lines().map(str::to_string).collect();
        lines[edit.line_start - 1]
            .replace_range(edit.col_start - 1..edit.col_end - 1, &edit.replacement);
        assert!(lines.iter().any(|l| l == expected), "{lines:?}");
        assert!(
            check(&(lines.join("\n") + "\n"))
                .iter()
                .all(|d| d.code != "E4028")
        );
    }
}
