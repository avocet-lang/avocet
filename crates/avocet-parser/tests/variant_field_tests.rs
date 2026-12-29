//! RFC-0028: a variant field takes no `pub`; a struct field does.

use avocet_diag::SourceFile;
use avocet_parser::{EnumVariantKind, Item, format_source, parse};

#[test]
fn pub_on_a_variant_field_is_one_error_with_a_safe_patch() {
    let source = "pub enum Shape {\n    Rect { pub w: i64, h: i64 = 1 }\n    Dot { pub  /* x */ x: i64\n        y: i64 }\n}\n";
    let file = SourceFile::new("shape.avo", source);
    let parsed = parse(&file);
    let found = &parsed.diagnostics;
    assert_eq!(found.len(), 2, "{found:?}");
    let mut fixed = source.to_string();
    for (diagnostic, (line, col)) in found.iter().zip([(2, 12), (3, 11)]).rev() {
        assert_eq!(diagnostic.code, "E1020");
        let span = &diagnostic.spans[0];
        assert_eq!((span.line, span.col_start), (line, col));
        let patch = &diagnostic.patches[0];
        assert!(patch.safe_auto_apply);
        let edit = &patch.edits[0];
        let at = |line: usize, col: usize| {
            let start: usize = source
                .split_inclusive('\n')
                .take(line - 1)
                .map(str::len)
                .sum();
            start + col - 1
        };
        let range = at(edit.line_start, edit.col_start)..at(edit.line_end, edit.col_end);
        fixed.replace_range(range, &edit.replacement);
    }
    assert_eq!(
        fixed,
        "pub enum Shape {\n    Rect { w: i64, h: i64 = 1 }\n    Dot { /* x */ x: i64\n        y: i64 }\n}\n"
    );
    assert!(
        parse(&SourceFile::new("shape.avo", fixed.as_str()))
            .diagnostics
            .is_empty()
    );

    // Every field is still read.
    let Item::Enum(shape) = &parsed.program.items[0] else {
        panic!("{:?}", parsed.program.items)
    };
    let EnumVariantKind::Struct(fields) = &shape.variants[0].kind else {
        panic!("{:?}", shape.variants)
    };
    let names: Vec<_> = fields.iter().map(|f| f.name.name.as_str()).collect();
    assert_eq!(names, ["w", "h"]);

    let refused = format_source(&file).unwrap_err();
    assert_eq!(refused.len(), 2, "the formatter reports the same errors");
}

#[test]
fn pub_on_a_struct_field_is_kept() {
    let source = "pub struct Point {\n    pub x: i64\n    y: i64 = 0\n}\n";
    let file = SourceFile::new("point.avo", source);
    assert!(parse(&file).diagnostics.is_empty());
    assert_eq!(format_source(&file).unwrap(), source);
}
