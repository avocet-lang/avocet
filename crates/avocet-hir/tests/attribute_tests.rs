//! RFC-0020 language attributes: HIR validation, `@inline` metadata and the W4025/W4026
//! warnings for uses of `@deprecated` and `@experimental` declarations, in one module and
//! across modules.

use avocet_diag::{Diagnostic, SourceFile};
use avocet_hir::{ModuleExport, ModuleRegistry, lower_and_check, lower_with_registry};

const SHAPES: &str = r#"
@deprecated(since: "1.2.0", replacement: "area", note: "Units changed.")
pub fn old_area(w: i64) -> i64 {
    return w * w
}

pub fn area(w: i64) -> i64 {
    return w * w
}

@experimental
pub const LIMIT: i64 = 3

@deprecated(since: "1.0.0")
pub enum Kind {
    Round
    Square(i64)
    Box { w: i64 }
}

@experimental(note: "Fields may change.")
pub struct Draft {
    pub x: i64
}

impl Draft {
    @deprecated(replacement: "size")
    pub fn width(self) -> i64 {
        return self.x
    }

    pub fn size(self) -> i64 {
        return self.x
    }
}

pub trait Measure {
    @experimental
    fn measure(self) -> i64
}

impl Measure for Draft {
    fn measure(self) -> i64 {
        return self.x
    }
}
"#;

const MAIN: &str = r#"
use shapes as s

fn total<T: s.Measure>(v: T) -> i64 {
    return v.measure()
}

fn pick(k: s.Kind) -> i64 {
    return match k {
        s.Kind.Round => 1
        s.Kind.Square(n) => n
        s.Kind.Box { w } => w
    }
}

fn main() {
    let a = s.old_area(2)
    let b = s.area(2) + s.LIMIT
    let d = s.Draft { x: a + b }
    let w = d.width() + d.size() + d.measure() + total(d)
    let k = s.Kind.Square(w)
    let j = s.Kind.Box { w: 1 }
    print("{pick(k)} {pick(j)}")
}
"#;

fn shapes_export(span_free: bool) -> ModuleExport {
    let src = SourceFile::new("shapes.avo", SHAPES);
    let parsed = avocet_parser::parse(&src);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = lower_and_check(&src, &parsed.program);
    assert!(
        hir.diagnostics.is_empty(),
        "declarations must not warn about themselves: {:?}",
        hir.diagnostics
    );
    let mut export = ModuleExport::from_hir("shapes", &hir.program);
    if span_free {
        export.strip_spans();
    }
    export
}

fn check_main(span_free: bool) -> Vec<Diagnostic> {
    let mut registry = ModuleRegistry::new();
    registry.register(shapes_export(span_free));
    let src = SourceFile::new("main.avo", MAIN);
    let parsed = avocet_parser::parse(&src);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    lower_with_registry(&src, &parsed.program, &registry).diagnostics
}

fn check_single(source: &str) -> Vec<Diagnostic> {
    let src = SourceFile::new("main.avo", source);
    let parsed = avocet_parser::parse(&src);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    lower_and_check(&src, &parsed.program).diagnostics
}

/// `(code, line, column, message)` of every diagnostic, in order.
fn summary(diags: &[Diagnostic]) -> Vec<(String, usize, usize, String)> {
    diags
        .iter()
        .map(|d| {
            let span = &d.spans[0];
            (d.code.clone(), span.line, span.col_start, d.message.clone())
        })
        .collect()
}

fn expected_cross_module() -> Vec<(String, usize, usize, String)> {
    let row = |code: &str, line, column, message: &str| {
        (code.to_string(), line, column, message.to_string())
    };
    vec![
        row("W4026", 5, 14, "'Measure.measure' is experimental."),
        row("W4025", 8, 12, "'Kind' is deprecated since 1.0.0."),
        row("W4025", 10, 9, "'Kind' is deprecated since 1.0.0."),
        row("W4025", 11, 9, "'Kind' is deprecated since 1.0.0."),
        row("W4025", 12, 9, "'Kind' is deprecated since 1.0.0."),
        row(
            "W4025",
            17,
            13,
            "'old_area' is deprecated since 1.2.0. Units changed. Use 'area' instead.",
        ),
        row("W4026", 18, 25, "'LIMIT' is experimental."),
        row(
            "W4026",
            19,
            13,
            "'Draft' is experimental. Fields may change.",
        ),
        row(
            "W4025",
            20,
            15,
            "'Draft.width' is deprecated. Use 'size' instead.",
        ),
        row("W4026", 20, 38, "'Measure.measure' is experimental."),
        row("W4025", 21, 13, "'Kind' is deprecated since 1.0.0."),
        row("W4025", 22, 13, "'Kind' is deprecated since 1.0.0."),
    ]
}

#[test]
fn imported_uses_warn_once_per_path_with_the_declaration_status() {
    let diags = check_main(false);
    let mut got = summary(&diags);
    got.sort();
    let mut want = expected_cross_module();
    want.sort();
    assert_eq!(got, want, "{diags:#?}");
    let first = diags.iter().find(|d| d.code == "W4025").unwrap();
    assert!(
        first.spans.iter().any(|s| s.file == "shapes.avo"),
        "the declaration is shown as a secondary span: {first:#?}"
    );
}

#[test]
fn span_free_exports_still_warn() {
    let mut got = summary(&check_main(true));
    got.sort();
    let mut want = expected_cross_module();
    want.sort();
    assert_eq!(got, want);
}

#[test]
fn local_uses_warn_and_declarations_do_not() {
    let diags = check_single(
        r#"
@deprecated(note: "Gone soon.")
fn legacy() -> i64 {
    return 1
}

@experimental
enum Mode {
    A
    B
}

fn use_mode(m: Mode) -> i64 {
    return match m {
        Mode.A => legacy()
        Mode.B => 2
    }
}

fn main() {
    let f = legacy
    print("{f() + use_mode(Mode.B)}")
}
"#,
    );
    let got: Vec<_> = summary(&diags)
        .into_iter()
        .map(|(code, line, col, _)| (code, line, col))
        .collect();
    let row = |code: &str, line, col| (code.to_string(), line, col);
    assert_eq!(
        got,
        vec![
            row("W4025", 15, 19),
            row("W4025", 21, 13),
            row("W4026", 13, 16),
            row("W4026", 15, 9),
            row("W4026", 16, 9),
            row("W4026", 22, 28),
        ],
        "{diags:#?}"
    );
}

#[test]
fn trait_impl_methods_take_status_only_from_the_trait() {
    let diags = check_single(
        r#"
trait Show {
    fn show(self) -> i64
}

struct P {
    x: i64
}

impl Show for P {
    @deprecated
    @inline
    fn show(self) -> i64 {
        return self.x
    }
}
"#,
    );
    let codes: Vec<_> = diags.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes, vec!["E4022"], "{diags:#?}");
    assert!(
        diags[0].message.contains("trait implementation method"),
        "{diags:#?}"
    );
}

#[test]
fn function_equality_is_rejected_at_the_operand_with_a_type_error() {
    let src = SourceFile::new(
        "unsupported-equality.avo",
        "fn same(a: fn() -> i64, b: fn() -> i64) -> bool {\n    return a == b\n}\n",
    );
    let parsed = avocet_parser::parse(&src);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = lower_and_check(&src, &parsed.program);
    let diagnostic = hir
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "E4001")
        .expect("function equality must be rejected during HIR checking");
    assert!(
        diagnostic.message.contains("Equality operator '==' is not supported")
            && diagnostic.message.contains("fn() -> i64"),
        "{diagnostic:#?}"
    );
    assert_eq!(diagnostic.spans[0].line, 2, "{diagnostic:#?}");
}

#[test]
fn inline_sets_the_signature_hint() {
    let src = SourceFile::new(
        "main.avo",
        r#"
@inline
fn fast(x: i64) -> i64 {
    return x + 1
}

fn slow(x: i64) -> i64 {
    return x + 2
}

struct P {
    x: i64
}

impl P {
    @inline
    fn get(self) -> i64 {
        return self.x
    }
}
"#,
    );
    let parsed = avocet_parser::parse(&src);
    let hir = lower_and_check(&src, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let hint = |name: &str| {
        hir.program
            .functions
            .iter()
            .map(|f| &f.sig)
            .chain(
                hir.program
                    .impls
                    .iter()
                    .flat_map(|i| i.methods.iter().map(|m| &m.sig)),
            )
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("no function {name}"))
            .inline_hint
    };
    assert!(hint("fast"));
    assert!(!hint("slow"));
    assert!(hint("get"));
}

#[test]
fn invalid_attributes_have_no_effect() {
    let diags = check_single(
        r#"
@deprecated(since: "")
fn a() -> i64 {
    return 1
}

fn main() {
    print("{a()}")
}
"#,
    );
    let codes: Vec<_> = diags.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes, vec!["E4021"], "{diags:#?}");
}

#[test]
fn interface_hash_tracks_attributes_and_declaration_origin() {
    let hash = |text: &str| {
        let db = salsa::DatabaseImpl::default();
        let file = avocet_hir::SourceModule::new(
            &db,
            "m".to_string(),
            "m.avo".to_string(),
            text.to_string(),
        );
        avocet_hir::module_interface(&db, file).interface_hash
    };
    let plain = hash("pub fn f() -> i64 {\n    return 1\n}\n");
    let body = hash("pub fn f() -> i64 {\n    return 2\n}\n");
    let deprecated = hash("@deprecated\npub fn f() -> i64 {\n    return 1\n}\n");
    let noted = hash("@deprecated(note: \"x\")\npub fn f() -> i64 {\n    return 1\n}\n");
    let moved = hash("\n@deprecated\npub fn f() -> i64 {\n    return 1\n}\n");
    let inline = hash("@inline\npub fn f() -> i64 {\n    return 1\n}\n");
    let both = hash("@inline @deprecated\npub fn f() -> i64 {\n    return 1\n}\n");
    let swapped = hash("@deprecated @inline\npub fn f() -> i64 {\n    return 1\n}\n");
    assert_eq!(plain, body, "a body edit keeps the interface");
    let distinct = [plain, deprecated, noted, moved, inline, both];
    for (i, a) in distinct.iter().enumerate() {
        for b in &distinct[i + 1..] {
            assert_ne!(a, b, "{distinct:?}");
        }
    }
    assert_eq!(both, swapped, "attribute order does not matter");
}

/// Codes of the parser diagnostics of `source`, or of its HIR check when it parses cleanly.
fn front_codes(source: &str) -> Vec<String> {
    let src = SourceFile::new("main.avo", source);
    let parsed = avocet_parser::parse(&src);
    let diags = if parsed.diagnostics.is_empty() {
        lower_and_check(&src, &parsed.program).diagnostics
    } else {
        parsed.diagnostics
    };
    diags.into_iter().map(|d| d.code).collect()
}

/// RFC-0020 "적용 대상": every row of the target table with each attribute. `A` is where the
/// attribute goes; `-` allows it and `E4022` rejects it ("금지" and "제외" alike). Modules have
/// no declaration syntax, so they have no row.
#[test]
fn every_target_accepts_or_rejects_each_attribute_as_the_table_says() {
    const ROWS: &[(&str, &str, [&str; 3])] = &[
        (
            "function",
            "A\nfn f() -> i64 {\n    return 1\n}\n",
            ["-", "-", "-"],
        ),
        (
            "async function",
            "A\nasync fn f() -> i64 {\n    return 1\n}\n",
            ["-", "-", "-"],
        ),
        (
            "inherent method",
            "struct S {\n    x: i64\n}\nimpl S {\n    A\n    fn m(self) -> i64 {\n        return self.x\n    }\n}\n",
            ["-", "-", "-"],
        ),
        (
            "trait method declaration",
            "trait T {\n    A\n    fn m(self) -> i64\n}\n",
            ["E4022", "-", "-"],
        ),
        (
            "trait implementation method",
            "trait T {\n    fn m(self) -> i64\n}\nstruct S {\n    x: i64\n}\nimpl T for S {\n    A\n    fn m(self) -> i64 {\n        return self.x\n    }\n}\n",
            ["-", "E4022", "E4022"],
        ),
        (
            "extern fn",
            "A\npub extern fn ext(x: i64) -> i64\n",
            ["E4022", "-", "-"],
        ),
        (
            "struct",
            "A\nstruct S {\n    x: i64\n}\n",
            ["E4022", "-", "-"],
        ),
        ("enum", "A\nenum E {\n    A\n}\n", ["E4022", "-", "-"]),
        (
            "trait",
            "A\ntrait T {\n    fn m(self) -> i64\n}\n",
            ["E4022", "-", "-"],
        ),
        ("const", "A\nconst C: i64 = 1\n", ["E4022", "-", "-"]),
        (
            "field",
            "struct S {\n    A\n    x: i64\n}\n",
            ["E4022", "E4022", "E4022"],
        ),
        (
            "enum variant",
            "enum E {\n    A\n    V\n}\n",
            ["E4022", "E4022", "E4022"],
        ),
        (
            "parameter",
            "fn f(A x: i64) -> i64 {\n    return x\n}\n",
            ["E4022", "E4022", "E4022"],
        ),
        (
            "local variable",
            "fn f() -> i64 {\n    A\n    let x = 1\n    return x\n}\n",
            ["E4022", "E4022", "E4022"],
        ),
        (
            "lambda",
            "fn f() -> i64 {\n    let g = A |x: i64| x + 1\n    return g(1)\n}\n",
            ["E4022", "E4022", "E4022"],
        ),
        (
            "expression",
            "fn f() -> i64 {\n    return A 1 + 2\n}\n",
            ["E4022", "E4022", "E4022"],
        ),
        ("use", "A\nuse std.fs\n", ["E4022", "E4022", "E4022"]),
        (
            "impl",
            "struct S {\n    x: i64\n}\nA\nimpl S {\n    fn m(self) -> i64 {\n        return self.x\n    }\n}\n",
            ["E4022", "E4022", "E4022"],
        ),
        (
            "test",
            "A\ntest \"t\" {\n    assert true\n}\n",
            ["E4022", "E4022", "E4022"],
        ),
    ];
    let mut wrong = Vec::new();
    for (target, template, expected) in ROWS {
        for (attr, want) in ["@inline", "@deprecated", "@experimental"]
            .iter()
            .zip(expected)
        {
            let source = format!("{}fn main() {{\n}}\n", template.replacen('A', attr, 1));
            let got = front_codes(&source).join(",");
            let got = if got.is_empty() { "-".to_string() } else { got };
            if got != *want {
                wrong.push(format!("{target} {attr}: want {want}, got {got}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// RFC-0020 argument rules: only string literals, no interpolation, escapes and triple quotes
/// allowed, known names only, `since` checked for form but not compared with any version.
#[test]
fn attribute_arguments_follow_the_value_rules() {
    let cases: &[(&str, &[&str])] = &[
        ("@deprecated(note: 1 + 2)", &["E4021"]),
        ("@deprecated(note: C)", &["E4021"]),
        ("@deprecated(note: \"n{C}\")", &["E4021"]),
        ("@deprecated(note: \"tab\\tand \\\"quote\\\"\")", &[]),
        ("@deprecated(note: \"\"\"two\nlines\"\"\")", &[]),
        ("@deprecated(replacement: \"\")", &["E4021"]),
        ("@deprecated(reason: \"x\")", &["E4021"]),
        ("@experimental(replacement: \"g\")", &["E4021"]),
        ("@inline(always: \"yes\")", &["E4021"]),
        ("@inline()", &["E4021"]),
        ("@deprecated()", &["E4021"]),
        ("@deprecated(since: \"one two\")", &["E4021"]),
        ("@deprecated(since: \"\")", &["E4021"]),
        ("@deprecated(since: \"..\")", &["E4021"]),
        // Larger than any package version: allowed, `since` is never compared.
        ("@deprecated(since: \"99.0.0-rc.1+build\")", &[]),
        ("@experimental(since: \"0.1.5\", note: \"n\")", &[]),
        ("@deprecated(note: \"a\", note: \"b\")", &["E4024"]),
        ("@deprecated\n@deprecated", &["E4023"]),
        ("@Deprecated", &["E4020"]),
    ];
    let mut wrong = Vec::new();
    for (attrs, want) in cases {
        let source = format!(
            "const C: i64 = 1\n\n{attrs}\nfn f() -> i64 {{\n    return 1\n}}\n\nfn main() {{\n}}\n"
        );
        let got = front_codes(&source);
        if got != *want {
            wrong.push(format!("{attrs:?}: want {want:?}, got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A declaration with both states warns once per kind at each use; `@inline async fn` is
/// accepted without a diagnostic and keeps its hint (the MIR inliner ignores it).
#[test]
fn both_states_warn_separately_and_async_inline_is_silent() {
    let diags = check_single(
        r#"
@deprecated(since: "1.0.0")
@experimental(note: "Both.")
fn twin() -> i64 {
    return 2
}

@inline
async fn later() -> i64 {
    return 1
}

fn main() {
    print("{twin()} {twin()}")
}
"#,
    );
    let got: Vec<_> = summary(&diags)
        .into_iter()
        .map(|(code, line, col, message)| (code, line, col, message))
        .collect();
    let row = |code: &str, col, message: &str| (code.to_string(), 14, col, message.to_string());
    assert_eq!(
        got,
        vec![
            row("W4025", 13, "'twin' is deprecated since 1.0.0."),
            row("W4025", 22, "'twin' is deprecated since 1.0.0."),
            row("W4026", 13, "'twin' is experimental. Both."),
            row("W4026", 22, "'twin' is experimental. Both."),
        ],
        "{diags:#?}"
    );
}
