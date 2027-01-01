//! Parsing of declaration attributes (RFC-0020). Names, targets, and argument values are
//! validated by HIR; the parser only reports malformed syntax and statement/parameter targets.

use avocet_diag::SourceFile;
use avocet_parser::{AttrValue, Item, parse};

fn codes(src: &str) -> Vec<String> {
    parse(&SourceFile::new("attrs.avo", src))
        .diagnostics
        .iter()
        .map(|d| d.code.clone())
        .collect()
}

#[test]
fn attributes_attach_to_every_declaration_kind() {
    let src = r#"
@a use std.fs
@b const C: i64 = 1
@c pub struct S { @d x: i64 }
@e enum E { @f A }
@g trait T { @h fn m(self) -> i64 }
@i impl T for S { @j pub fn m(self) -> i64 { 1 } }
@k pub extern fn ext() -> i64
@l test "t" {}
@n pub extern struct Out { @o pub code: i64 }
@m(since: "1.0", note: "n{{x}}", bad: 1 + 2, interp: "{C}") pub async fn f() {}
"#;
    let parsed = parse(&SourceFile::new("attrs.avo", src));
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let names = |attrs: &[avocet_parser::Attribute]| -> Vec<String> {
        attrs.iter().map(|a| a.name.name.clone()).collect()
    };
    let items = &parsed.program.items;
    let Item::Use(u) = &items[0] else { panic!() };
    assert_eq!(names(&u.attrs), ["a"]);
    let Item::Struct(s) = &items[2] else { panic!() };
    assert_eq!(names(&s.attrs), ["c"]);
    assert_eq!(names(&s.fields[0].attrs), ["d"]);
    let Item::Enum(e) = &items[3] else { panic!() };
    assert_eq!(names(&e.variants[0].attrs), ["f"]);
    let Item::Trait(t) = &items[4] else { panic!() };
    assert_eq!(names(&t.methods[0].attrs), ["h"]);
    let Item::Impl(i) = &items[5] else { panic!() };
    assert_eq!(names(&i.attrs), ["i"]);
    assert_eq!(names(&i.methods[0].attrs), ["j"]);
    let Item::ExternFn(x) = &items[6] else {
        panic!()
    };
    assert_eq!(names(&x.signature.attrs), ["k"]);
    let Item::ExternStruct(out) = &items[8] else {
        panic!()
    };
    assert_eq!(names(&out.attrs), ["n"]);
    assert_eq!(names(&out.fields[0].attrs), ["o"]);
    let Item::Fn(f) = &items[9] else { panic!() };
    assert!(f.attrs[0].has_parens);
    let values: Vec<_> = f.attrs[0].args.iter().map(|a| a.value.clone()).collect();
    assert_eq!(
        values,
        [
            AttrValue::Str("1.0".into()),
            AttrValue::Str("n{x}".into()),
            AttrValue::Invalid,
            AttrValue::Interpolated,
        ]
    );
    // The declaration span still starts at its first keyword so diagnostics keep their place.
    assert_eq!(&src[f.span.start..f.span.start + 3], "pub");
}

#[test]
fn malformed_attribute_syntax_uses_existing_syntax_codes() {
    assert_eq!(codes("@ fn f() {}"), ["E1021"]);
    assert_eq!(codes("@deprecated(since = \"1\") fn f() {}"), ["E1021"]);
    assert_eq!(codes("@deprecated(since: ) fn f() {}"), ["E1023"]);
    assert!(codes("@deprecated(since: \"1\" fn f() {}").contains(&"E1025".to_string()));
    assert!(codes("@inline() fn f() {}").is_empty());
}

#[test]
fn attributes_on_parameters_statements_and_invariants_are_unsupported_targets() {
    assert_eq!(codes("fn f(@inline x: i64) -> i64 { x }"), ["E4022"]);
    assert_eq!(
        codes("fn f() -> i64 {\n    @inline\n    let x = 1\n    return x\n}"),
        ["E4022"]
    );
    assert_eq!(
        codes("struct S {\n    x: i64\n    @deprecated invariant x > 0\n}"),
        ["E4022"]
    );
    // An expression, a lambda included, is an unsupported target too; the expression after
    // the attribute still parses, so no syntax error follows.
    assert_eq!(
        codes("fn f() -> i64 {\n    let g = @inline |x: i64| x + 1\n    return g(1)\n}"),
        ["E4022"]
    );
    assert_eq!(
        codes("fn f() -> i64 {\n    return @deprecated(note: \"x\") 1 + 2\n}"),
        ["E4022"]
    );
}
