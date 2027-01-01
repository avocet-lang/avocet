use std::fs;
use std::path::{Path, PathBuf};

use avocet_diag::SourceFile;
use avocet_parser::{format_program, format_source, parse};

fn comments(source: &SourceFile) -> Vec<&str> {
    avocet_lexer::lex(source)
        .comments
        .into_iter()
        .map(|span| &source.content()[span.start..span.end])
        .collect()
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives under <root>/crates/avocet-parser")
        .to_path_buf()
}

fn collect_avo_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", dir.display()))
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            if path.extension().and_then(|s| s.to_str()) == Some("avo") {
                Some(path)
            } else {
                None
            }
        })
        .collect();
    files.sort();
    files
}

#[test]
fn fmt_is_strictly_idempotent_across_all_passing_and_module_ui_files() {
    let ui_root = workspace_root().join("tests").join("ui");
    let mut files = collect_avo_files(&ui_root.join("pass"));
    files.extend(collect_avo_files(&ui_root.join("modules")));
    assert!(files.len() >= 35, "expected at least 35 valid .avo files");

    for path in &files {
        let content = fs::read_to_string(path).unwrap();
        let rel = path
            .strip_prefix(workspace_root())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");

        let src1 = SourceFile::new(&rel, content);
        let fmt1 = format_source(&src1).unwrap_or_else(|diags| {
            panic!("format_source failed on valid file {rel}: {diags:?}");
        });

        // Re-parsing formatted output must produce zero diagnostics
        let src2 = SourceFile::new(&rel, fmt1.clone());
        assert_eq!(comments(&src1), comments(&src2), "comment changed in {rel}");
        let reparsed = parse(&src2);
        assert!(
            reparsed.diagnostics.is_empty(),
            "formatted output of {rel} failed to re-parse:\n{fmt1}\nDiagnostics: {:?}",
            reparsed.diagnostics
        );

        // Strict idempotence: fmt(fmt(src)) == fmt(src)
        let fmt2 = format_source(&src2).unwrap_or_else(|diags| {
            panic!("second format_source pass failed on {rel}: {diags:?}");
        });
        assert_eq!(
            fmt1, fmt2,
            "formatter is NOT idempotent on {rel}!\n--- Pass 1 ---\n{fmt1}\n--- Pass 2 ---\n{fmt2}"
        );
    }
}

#[test]
fn fmt_preserves_comments_in_collapsed_expressions_and_at_end_of_file() {
    let src = SourceFile::new(
        "comments.avo",
        r#"
// function docs
fn f() -> i64 {
    let xs = [
        1, // first element
        2, // second element
        3, /* block */ /* consecutive */
    ]
    let text = "{xs[0] /* inside interpolation */ + 1}"
    // before return
    return xs[0]
}
// end of file
"#,
    );
    let formatted = format_source(&src).unwrap();
    let result = SourceFile::new("comments.avo", &formatted);
    assert_eq!(comments(&src), comments(&result));
    assert!(formatted.contains("/* inside interpolation */"));
    assert_eq!(format_source(&result).unwrap(), formatted);
    assert_eq!(
        format_program(&parse(&src).program),
        format_program(&parse(&result).program),
    );
}

#[test]
fn fmt_preserves_documentation_comments_and_keeps_them_attached() {
    let source = SourceFile::new(
        "doc_comments.avo",
        r#"/// Computes the requested value.
/**
 * The prose stays attached to the declaration.
 */
pub   fn compute( value:i64)->i64 {value}

pub struct User {
    /// Display name for the user.
    pub   name:str
}
"#,
    );

    let formatted = format_source(&source).unwrap();
    let result = SourceFile::new("doc_comments.avo", &formatted);

    assert_eq!(comments(&source), comments(&result));
    assert!(formatted.contains(
        "/// Computes the requested value.\n/**\n * The prose stays attached to the declaration.\n */\npub fn compute(value: i64) -> i64 {"
    ));
    assert!(formatted.contains("    /// Display name for the user.\n    pub name: str"));
    assert_eq!(format_source(&result).unwrap(), formatted);
}

#[test]
fn shebang_preserves_its_first_line_without_changing_source_positions() {
    for ending in ["\n", "\r\n"] {
        let directive = "#!/bin/avocet # 한글\t ";
        let text = format!("{directive}{ending}pub   fn main() {{ print(\"#! literal\") }}\n");
        let source = SourceFile::new("script.avo", text);
        let lexed = avocet_lexer::lex(&source);
        assert!(lexed.diagnostics.is_empty());
        assert_eq!(lexed.tokens[0].span.start, directive.len() + ending.len());
        assert!(lexed.tokens[0].leading_newline);

        let formatted = format_source(&source).unwrap();
        assert_eq!(formatted.lines().next(), Some(directive));
        assert_eq!(
            format_source(&SourceFile::new("script.avo", &formatted)).unwrap(),
            formatted
        );
    }
    let only_line = SourceFile::new("script.avo", "#!opaque \t\r");
    assert_eq!(format_source(&only_line).unwrap(), only_line.content());
    for prefix in [" ", "\n", "\u{feff}"] {
        let source = SourceFile::new("script.avo", format!("{prefix}#!invalid\n"));
        assert!(format_source(&source).is_err());
    }
}

#[test]
fn fmt_preserves_operator_precedence_and_string_interpolation() {
    let messy = r#"
use   std.io
use std.fs   as   f

pub   fn   calc( a:i64 ,  b :  mut  i64 ) -> i64
requires a > 0
ensures result == (a+b)*2
{
  let x = (a + b) * (a - (b - 1))
  let y = not (a == 0 and b == 0)
  let msg = "val={{ok}} {x:.2} {y}"
  let m: {str: i64} = {"a":1,"b":2}
  let empty: {str: i64} = {:}
  b += x
  return (a + b) * 2
}
"#;

    let src1 = SourceFile::new("messy.avo", messy);
    let fmt1 = format_source(&src1).expect("messy input should parse and format");
    let src2 = SourceFile::new("messy.avo", fmt1.clone());
    let fmt2 = format_source(&src2).expect("formatted output should re-parse and format");

    assert_eq!(fmt1, fmt2, "fmt(fmt(src)) != fmt(src)");
    assert!(
        fmt1.contains("(a + b) * (a - (b - 1))"),
        "precedence lost:\n{fmt1}"
    );
    assert!(
        fmt1.contains("not (a == 0 and b == 0)"),
        "unary precedence lost:\n{fmt1}"
    );
    assert!(
        fmt1.contains("\"val={{ok}} {x:.2} {y}\""),
        "interp/escape lost:\n{fmt1}"
    );
    assert!(fmt1.contains("{:}"), "empty map lost:\n{fmt1}");
}

#[test]
fn fmt_refuses_to_mangle_broken_syntax_files() {
    let fail_dir = workspace_root()
        .join("tests")
        .join("ui")
        .join("fail_syntax");
    let files = collect_avo_files(&fail_dir);
    assert!(files.len() >= 30);

    for path in &files {
        let content = fs::read_to_string(path).unwrap();
        let src = SourceFile::new("broken.avo", content);
        let res = format_source(&src);
        assert!(
            res.is_err(),
            "format_source should return Err on broken syntax file {}",
            path.display()
        );
    }
}

#[test]
fn fmt_keeps_multiline_string_bytes_and_interpolation() {
    for ending in ["\n", "\r\n"] {
        let literal = format!("\"\"\"{ending}  left \"quote\" {{name}}{ending}{ending}\"\"\"");
        let source = SourceFile::new(
            "multiline.avo",
            format!("pub   fn example(name:str)->str {{ return ({literal}) }}\n"),
        );
        let formatted = format_source(&source).unwrap();
        assert!(formatted.contains(&literal), "{formatted:?}");
        let formatted_source = SourceFile::new("multiline.avo", formatted.clone());
        assert_eq!(format_source(&formatted_source).unwrap(), formatted);
        assert_eq!(
            format_program(&parse(&source).program),
            format_program(&parse(&formatted_source).program),
        );
    }
}

/// Week 87 (FN-3): `ident<i64>` ending an expression is an instantiated generic function
/// value, while a spaced `<` and a `>` followed by an operand stay comparisons.
#[test]
fn instantiated_generic_function_values_parse_and_format() {
    let source = SourceFile::new(
        "instantiate.avo",
        "fn f(a: i64, b: i64) -> bool {\n    let g = id<i64>\n    let h = apply(ui.text<Msg>, id<str>)\n    let c = a < b\n    return a<b == c\n}\n",
    );
    let parsed = parse(&source);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let formatted = format_source(&source).unwrap();
    assert!(formatted.contains("let g = id<i64>\n"), "{formatted}");
    assert!(
        formatted.contains("apply(ui.text<Msg>, id<str>)"),
        "{formatted}"
    );
    assert!(formatted.contains("let c = a < b\n"), "{formatted}");
    assert!(formatted.contains("return a < b == c"), "{formatted}");
    let formatted_source = SourceFile::new("instantiate.avo", formatted.clone());
    assert_eq!(format_source(&formatted_source).unwrap(), formatted);
}

/// Week 88 (FN-2): `(T)` groups a type, as `(x)` groups an expression, so an optional function
/// value is `(fn(i64) -> i64)?`; `(T,)` is a one-element tuple.
#[test]
fn parenthesized_types_group_and_format() {
    let source = SourceFile::new(
        "group.avo",
        "fn f(a: (fn(i64) -> i64)?, b: (i64,), c: ((i64)), d: fn(i64) -> i64?, e: (i64?)?) {\n}\n",
    );
    let parsed = parse(&source);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let formatted = format_source(&source).unwrap();
    assert!(
        formatted.contains("a: (fn(i64) -> i64)?, b: (i64,), c: i64, d: fn(i64) -> i64?"),
        "{formatted}"
    );
    assert!(formatted.contains("e: (i64?)?"), "{formatted}");
    let formatted_source = SourceFile::new("group.avo", formatted.clone());
    assert_eq!(format_source(&formatted_source).unwrap(), formatted);
}

#[test]
fn fmt_sorts_attributes_and_arguments_into_canonical_order() {
    let source = SourceFile::new(
        "attributes.avo",
        r#"/// Parses a value.
@inline
@deprecated( note: "Use the faster parser",since:"0.2.0" , replacement: "parse_fast" )
pub fn parse(input: str) -> i64 { 1 }

impl Parser {
    @inline
    @experimental(note: "unstable", since: "0.1.5")
    fn run(self) -> i64 { 2 }
}

trait Shape {
    @deprecated
    fn area(self) -> f64
}
"#,
    );
    let formatted = format_source(&source).unwrap();
    assert!(formatted.contains(
        "/// Parses a value.\n@deprecated(since: \"0.2.0\", replacement: \"parse_fast\", note: \"Use the faster parser\")\n@inline\npub fn parse(input: str) -> i64 {"
    ), "{formatted}");
    assert!(
        formatted.contains(
            "    @experimental(since: \"0.1.5\", note: \"unstable\")\n    @inline\n    fn run(self) -> i64 {"
        ),
        "{formatted}"
    );
    assert!(
        formatted.contains("    @deprecated\n    fn area(self) -> f64"),
        "{formatted}"
    );
    let result = SourceFile::new("attributes.avo", &formatted);
    assert_eq!(format_source(&result).unwrap(), formatted);
    assert_eq!(
        format_program(&parse(&source).program),
        format_program(&parse(&result).program),
    );
}

#[test]
fn fmt_keeps_attribute_comments_duplicates_and_spelling() {
    let source = SourceFile::new(
        "attribute_comments.avo",
        r#"// leading comment
@inline // why inline
// before deprecated
@deprecated(
    // why removed
    note: "old \u{41}PI", // the reason
    since: "0.2.0",
)
@inline
fn f() -> i64 { 1 }
"#,
    );
    let formatted = format_source(&source).unwrap();
    let result = SourceFile::new("attribute_comments.avo", &formatted);
    let mut before = comments(&source);
    let mut after = comments(&result);
    before.sort_unstable();
    after.sort_unstable();
    assert_eq!(before, after);
    assert_eq!(formatted.matches("@inline").count(), 2, "{formatted}");
    assert!(
        formatted.contains("note: \"old \\u{41}PI\", // the reason"),
        "{formatted}"
    );
    assert!(
        formatted.contains(
            "// leading comment\n// before deprecated\n@deprecated(\n    since: \"0.2.0\",\n    // why removed\n    note:"
        ),
        "{formatted}"
    );
    assert!(
        formatted.contains("@inline // why inline\n@inline\nfn f()"),
        "{formatted}"
    );
    assert_eq!(format_source(&result).unwrap(), formatted);
}

#[test]
fn fmt_breaks_long_attribute_argument_lists() {
    let note = "x".repeat(90);
    let source = SourceFile::new(
        "long_attribute.avo",
        format!("@deprecated(note: \"{note}\", since: \"1.0.0\")\nfn f() {{}}\n"),
    );
    let formatted = format_source(&source).unwrap();
    assert!(
        formatted.starts_with(&format!(
            "@deprecated(\n    since: \"1.0.0\",\n    note: \"{note}\",\n)\nfn f() {{}}"
        )),
        "{formatted}"
    );
    let result = SourceFile::new("long_attribute.avo", &formatted);
    assert_eq!(format_source(&result).unwrap(), formatted);
}

#[test]
fn fmt_writes_ranges_without_spaces_around_the_dots() {
    let body = |ranges: &[&str]| {
        let loops: String = ranges
            .iter()
            .map(|range| format!("    for i in {range} {{\n        println(i)\n    }}\n"))
            .collect();
        format!("fn f(n: i64, xs: [i64]) {{\n{loops}}}\n")
    };
    let expected = body(&[
        "0..LIMIT",
        "LIMIT..n",
        "0..n + 1",
        "0..-n",
        "0..xs.len",
        "0..n by 2",
    ]);
    for input in [
        expected.clone(),
        body(&[
            "0.. LIMIT",
            "LIMIT ..n",
            "0 .. (n + 1)",
            "0.. -n",
            "0 .. xs.len",
            "0.. n by 2",
        ]),
    ] {
        let source = SourceFile::new("ranges.avo", input);
        assert_eq!(format_source(&source).unwrap(), expected);
    }
}

#[test]
fn fmt_keeps_crlf_line_endings_with_multiline_comments_and_strings() {
    let messy = "/* outer\n   comment */\nfn   f() -> str {\n    let x = \"\"\"\nfirst\n  second\"\"\"\n    return   x\n}\n";
    let expected = format_source(&SourceFile::new("lf.avo", messy)).unwrap();
    assert!(!expected.contains('\r'));

    let crlf = SourceFile::new("crlf.avo", messy.replace('\n', "\r\n"));
    let formatted = format_source(&crlf).unwrap();
    assert_eq!(formatted, expected.replace('\n', "\r\n"));
    let again = SourceFile::new("crlf.avo", formatted.clone());
    assert_eq!(format_source(&again).unwrap(), formatted);

    // With mixed endings, the string keeps its value and the code uses LF.
    let mixed = SourceFile::new("mixed.avo", messy.replace("first\n", "first\r\n"));
    assert_eq!(
        format_source(&mixed).unwrap(),
        expected.replace("first\n", "first\r\n")
    );
}

/// Formats `input`, checks that a second pass changes nothing, and returns the result.
fn format_twice(input: &str) -> String {
    let formatted = format_source(&SourceFile::new("comments.avo", input)).unwrap();
    let again = SourceFile::new("comments.avo", &formatted);
    assert_eq!(format_source(&again).unwrap(), formatted);
    formatted
}

#[test]
fn fmt_keeps_line_comments_beside_their_delimited_items() {
    let canonical = r#"enum E {
    A(
        i64, // count
        str,
    )
    B {
        // position
        x: i64,
    }
}

fn f(
    a: i64, // first
    b: i64,
) -> i64 {
    let report = Ok(Report {
        // before mask
        mask: stack(masks, 0)?, // after mask
        slices: [
            1, // one
            2,
        ],
        // last
    })
    let names = {
        "a": 1, // map
        "b": 2,
    }
    let single = (
        1, // tuple
    )
    let empty = [
        // nothing
    ]
    call(
        a, // argument
        b,
    )
    match e {
        E.A(
            count, // bound
            _,
        ) => 1
        E.B {
            x, // field
        } => 2
    }
    return a
}
"#;
    assert_eq!(format_twice(canonical), canonical);

    // The input's own line breaks do not matter.
    let messy = "fn f() { let p = P { x: 1, // one\n y: 2 // two\n }\n}\n";
    assert_eq!(
        format_twice(messy),
        "fn f() {\n    let p = P {\n        x: 1, // one\n        y: 2, // two\n    }\n}\n"
    );
}

#[test]
fn fmt_keeps_inline_block_comments_without_splitting_the_line() {
    let canonical = "fn f(/* a */ x: i64, y: i64 /* b */) {\n    g(/* axis */ 1, /* keep */ 2 /* two */)\n    let t = (1 /* one */,)\n}\n";
    assert_eq!(format_twice(canonical), canonical);
}

#[test]
fn fmt_splits_only_the_innermost_list_that_holds_a_comment() {
    let canonical = "fn f() {\n    h([1, 2], |v: i64| {\n        // inside\n        v\n    }, 3)\n    let p = P { x: 1, y: 2 } // after\n}\n";
    assert_eq!(format_twice(canonical), canonical);

    // A comment inside an operand stays with that item.
    let formatted = format_twice("fn f() {\n    g(a // left\n        + b, c)\n}\n");
    assert_eq!(
        formatted,
        "fn f() {\n    g(\n        a + b, // left\n        c,\n    )\n}\n"
    );
}

#[test]
fn fmt_ignores_outside_comments_for_empty_parameter_lists() {
    let canonical = "// before (all)\nfn f() {\n    // inside (body)\n    g()\n}\n\nfn h(\n    // no parameters :)\n) {\n    g()\n}\n";
    assert_eq!(format_twice(canonical), canonical);
}

#[test]
fn fmt_keeps_comments_beside_contract_clauses() {
    let canonical = "fn f(a: i64) -> i64\n    // why\n    requires a > 0 // positive\n    ensures result > 0\n{\n    return a\n}\n";
    assert_eq!(format_twice(canonical), canonical);
}

#[test]
fn fmt_keeps_the_grouping_of_consecutive_use_and_const_declarations() {
    let canonical = r#"use std.fs
use std.io

// Standard input
use std.json

const MODEL_FILE: str = "out/digits.ckpt" // path
const EPOCHS: i64 = 5
// Batch size
const BATCH: i64 = 32

/// Learning rate.
pub const RATE: f64 = 0.1

@deprecated(since: "0.2.0", note: "use RATE")
pub const OLD_RATE: f64 = 0.1

fn f() {}
"#;
    assert_eq!(format_twice(canonical), canonical);

    // Extra blank lines collapse, and other declarations are always separated.
    let messy = "use std.io\nconst A: i64 = 1\n\n\n\nconst B: i64 = 2\n/* a\n\n b */\nconst C: i64 = 3\nfn f() {}\nfn g() {}\n";
    assert_eq!(
        format_twice(messy),
        "use std.io\n\nconst A: i64 = 1\n\nconst B: i64 = 2\n/* a\n\n b */\nconst C: i64 = 3\n\nfn f() {}\n\nfn g() {}\n"
    );
}

#[test]
fn fmt_keeps_one_blank_line_around_comments() {
    let canonical = r#"// Run: avocet run -- train
//      avocet run -- predict

use dataset
// Attached to the next import
use model

// Section

/// Documented.
struct P {
    // position
    x: i64 // horizontal

    // vertical {

    y: i64
}

fn f() {
    // setup

    let x = 1 // one

    let y = 2

    // first note

    // second note
    let p = P {
        // group

        x: 1,

        // other
        y: 2,
    }
    match x {
        1 => a

        // rest

        _ => b
    }

    // done
}

// end of file
"#;
    assert_eq!(format_twice(canonical), canonical);
    assert_eq!(
        format_twice(&canonical.replace("\n\n", "\n\n\n\n")),
        canonical
    );
    let crlf = canonical.replace('\n', "\r\n");
    assert_eq!(format_twice(&crlf), crlf);
}

#[test]
fn fmt_removes_blank_lines_inside_delimiters_and_after_documentation_comments() {
    let messy = "\n\n// header\n/// Documented.\n\nfn f(\n\n    a: i64, // first\n\n) {\n\n    // body\n    g([\n\n        // item\n        1,\n        // last\n\n    ])\n    // done\n\n}\n";
    assert_eq!(
        format_twice(messy),
        "// header\n/// Documented.\nfn f(\n    a: i64, // first\n) {\n    // body\n    g([\n        // item\n        1,\n        // last\n    ])\n    // done\n}\n"
    );
}

#[test]
fn fmt_splits_delimited_items_on_lines_over_100_columns() {
    let canonical = r#"fn volume(
    masks: [Tensor],
    depth: f64,
    height: f64,
    width: f64,
    threshold: f64,
    label: str,
) -> Result<Report, str> {
    let e = value.first_method_name(100000).second_method_name(
        argument_one,
        argument_two,
        argument_three_long,
    ).last(1)
    let nested = outer(
        inner_one(
            aaaaaaaaaaaaaaaaaaaaaaaaaaaaa,
            bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb,
            ccccccccccccccccccccccccc,
        ),
        2,
    )
    let names = [
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "cccccccccccccccccccccc",
    ]
    return Ok(Report {
        mask: ml.stack(masks, 0)?,
        volume_ml: f64(voxels) * depth * height * width / 1000.0,
        slices_with_lesion: positive_slices,
    })
}
"#;
    assert_eq!(format_twice(canonical), canonical);

    // The result does not depend on the line breaks of the input.
    let one_line: String = canonical
        .replace(",\n    )", ")")
        .replace(",\n        )", ")")
        .replace(",\n    ]", "]")
        .replace(",\n    }", "}");
    let joined = one_line.lines().fold(String::new(), |text, line| {
        let open = text.ends_with(['(', '[', ',']) || text.ends_with("Report {");
        text + if open { " " } else { "\n" } + line.trim_start()
    });
    assert!(joined.lines().any(|line| line.len() > 140), "{joined}");
    assert_eq!(format_twice(&joined), canonical);
}

#[test]
fn fmt_measures_code_up_to_exactly_100_columns() {
    let call = |width: usize| {
        let name = "x".repeat(width - "    f(a, )".len());
        format!("fn t() {{\n    f(a, {name})\n}}\n")
    };
    assert_eq!(format_twice(&call(100)), call(100));
    assert!(format_twice(&call(101)).contains("    f(\n        a,\n"));

    // Wide characters count once, and a trailing comment does not count.
    let korean = format!("fn t() {{\n    f(a, \"{}\")\n}}\n", "가".repeat(88));
    assert_eq!(format_twice(&korean), korean);
    let comment = format!("fn t() {{\n    f(a, b) // {}\n}}\n", "x".repeat(120));
    assert_eq!(format_twice(&comment), comment);
}

#[test]
fn fmt_leaves_long_lines_that_splitting_cannot_shorten() {
    let long = "x".repeat(110);
    let canonical = format!(
        "fn t() {{\n    print(\"{long}\")\n    print(\"{long} {{f(a, b)}}\")\n    let y = {long} + 1\n}}\n"
    );
    assert_eq!(format_twice(&canonical), canonical);
    let text = "x".repeat(88);
    assert_eq!(
        format_twice(&format!("fn t() {{\n    print_line(\"{text}\")\n}}\n")),
        format!("fn t() {{\n    print_line(\n        \"{text}\",\n    )\n}}\n")
    );
}

/// Hotfix 11z: the time to look for a list to split doubled with each level around a line that
/// the closing delimiters alone make too long.
#[test]
fn fmt_finishes_for_deeply_nested_calls() {
    let nested = format!("{}1{}", "[1].map(|x| ".repeat(120), ")".repeat(120));
    let code = format!("fn t() {{\n    let v = {nested}\n}}\n");
    let once = avocet_diag::stack::with_compiler_stack(|| format_twice(&code));
    assert!(once.contains(&")".repeat(110)), "{once}");
}

/// Without its parentheses, the brace of a struct literal starts the block or ends the clause.
#[test]
fn fmt_keeps_parentheses_around_struct_literals_before_a_block() {
    let source = "struct P {
    x: i64
}

fn f(a: P) -> i64
    requires a == (P { x: 1 })
{
    if a == (P { x: 1 }) and (P { x: 2 }).x == 2 {
        return 1
    }
    while a == (P { x: 1 }) {
        return 2
    }
    for i in 0..(P { x: 3 }).x {
        return i
    }
    let b = if same(P { x: 1 }, [P { x: 1 }]) {
        P { x: 4 }
    } else {
        P { x: 5 }
    }
    if (P { x: 1 }, 2) == (a, 2) {
        return 3
    }
    match (P { x: 1 }) {
        p => {
            return P { x: 6 }.x
        }
    }
}
";
    let file = SourceFile::new("block.avo", source.to_string());
    assert!(parse(&file).diagnostics.is_empty());
    assert_eq!(format_source(&file).unwrap(), source);
}

/// A brace at the start of the expression would be read as the block.
#[test]
fn fmt_keeps_parentheses_around_a_leading_brace_before_a_block() {
    let source = "fn f(m: {str: i64}) {
    for (k, v) in ({\"a\": 1}) {
        println(\"{k}{v}\")
    }
    for (i, _) in ({\"a\": 1}).enumerate() {
        println(i)
    }
    for x in ({
        [1]
    }) {
        println(x)
    }
    for i in ({
        1
    })..{
        3
    } {
        println(i)
    }
    if ({\"a\": 1}).len == {\"a\": 1}.len {
        println(1)
    }
    while ({
        false
    }) {
        println(2)
    }
    match ({
        1
    }) {
        _ => {
            println(3)
        }
    }
}
";
    let file = SourceFile::new("leading.avo", source.to_string());
    assert!(parse(&file).diagnostics.is_empty());
    assert_eq!(format_source(&file).unwrap(), source);
}

/// `..` binds more tightly than these operators.
#[test]
fn fmt_keeps_parentheses_around_range_bounds() {
    let source = "fn f(n: i64?, k: i64) {
    for i in (n ?? 9)..(n ?? 5) by (n ?? 1) {
        println(i)
    }
    for i in (k | 1)..(k & 3) by (k << 1) {
        println(i)
    }
    for i in k + 1..k * 2 by -k {
        println(i)
    }
}
";
    let file = SourceFile::new("bounds.avo", source.to_string());
    assert!(parse(&file).diagnostics.is_empty());
    assert_eq!(format_source(&file).unwrap(), source);
}

/// Hotfix 12u: `mut` before a parameter of a function type.
#[test]
fn a_function_type_keeps_mut_on_its_parameters() {
    let source = SourceFile::new("mut.avo", "fn f(step: fn( mut i64,str) -> bool) {}\n");
    let parsed = parse(&source);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let formatted = format_source(&source).unwrap();
    assert_eq!(formatted, "fn f(step: fn(mut i64, str) -> bool) {}\n");
}

#[test]
fn extern_structs_keep_their_form() {
    let text = "/// Result.\npub extern struct Output<T> {\n    /// Status.\n    pub code: i64\n    value: [T]?\n}\n\nextern struct Handle {}\n";
    let format = |text: &str| format_source(&SourceFile::new("t.avo", text)).unwrap();
    assert_eq!(format(text), text);
    let loose = "/// Result.\npub  extern struct Output<T>{\n/// Status.\npub code:i64, value:[T]?}\nextern struct Handle{}\n";
    assert_eq!(format(loose), text);
}

#[test]
fn extern_structs_have_fields_only() {
    for source in [
        "extern struct S { fn f(self) {} }",
        "extern struct S { x: i64 invariant x > 0 }",
        "extern struct { x: i64 }",
        "extern enum E { A }",
    ] {
        let parsed = parse(&SourceFile::new("t.avo", source));
        assert!(!parsed.diagnostics.is_empty(), "{source}");
    }
}
