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
