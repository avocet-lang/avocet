//! A binding whose initializer leaves its type open (`let out = none`, `Ok(x)`, `Err(e)`, `[]`,
//! `{:}`) learns the type of the first use that expects one, and the bindings copied from it
//! learn it too (0.1.6-w7).

use avocet_diag::SourceFile;
use avocet_hir::{HirFn, Ty};

fn lower(source: &str) -> avocet_hir::HirResult {
    let file = SourceFile::new("open_bindings.avo", source.to_string());
    let ast = avocet_parser::parse(&file);
    assert!(ast.diagnostics.is_empty(), "{:?}", ast.diagnostics);
    avocet_hir::lower_and_check(&file, &ast.program)
}

fn local_ty(function: &HirFn, name: &str) -> String {
    function
        .locals
        .iter()
        .find(|local| local.name == name)
        .unwrap_or_else(|| panic!("no local '{name}' in '{}'", function.sig.name))
        .ty
        .to_string()
}

fn function<'a>(result: &'a avocet_hir::HirResult, name: &str) -> &'a HirFn {
    result
        .program
        .functions
        .iter()
        .find(|f| f.sig.name == name)
        .unwrap_or_else(|| panic!("no function '{name}'"))
}

const SOURCE: &str = r#"
struct Item { value: i64 }
enum Slot { Held(Id<Item>?) }

fn returned() -> Id<Item>? {
    let out = none
    return out
}

fn tail() -> Result<Id<Item>, str> {
    let out = Err("e")
    out
}

fn annotated() -> i64 {
    let out = none
    let held: Id<Item>? = out
    return 0
}

fn element(id: Id<Item>) -> (Id<Item>?, i64) {
    let out = none
    return (out, 1)
}

fn payload() -> Slot {
    let out = none
    return Slot.Held(out)
}

fn branch(id: Id<Item>) -> i64 {
    let out = none
    let picked = if true { out } else { Some(id) }
    return 0
}

fn copies() -> Id<Item>? {
    let out = none
    let copy = out
    let again = copy
    return out
}

fn containers() -> ([Id<Item>?], {i64: Id<Item>?}) {
    let list = []
    let map = {:}
    return (list, map)
}

fn unused() -> i64 {
    let out = none
    return 0
}
"#;

#[test]
fn open_bindings_learn_the_type_their_use_expects() {
    let result = lower(SOURCE);
    assert!(!result.has_errors(), "{:?}", result.diagnostics);
    let id_opt = "std.arena.Id<Item>?";
    for (func, local, expected) in [
        ("returned", "out", id_opt),
        ("tail", "out", "Result<std.arena.Id<Item>, str>"),
        ("annotated", "out", id_opt),
        ("element", "out", id_opt),
        ("payload", "out", id_opt),
        ("branch", "out", id_opt),
        ("branch", "picked", id_opt),
        ("copies", "out", id_opt),
        ("copies", "copy", id_opt),
        ("copies", "again", id_opt),
        ("containers", "list", "[std.arena.Id<Item>?]"),
        ("containers", "map", "{i64: std.arena.Id<Item>?}"),
    ] {
        assert_eq!(
            local_ty(function(&result, func), local),
            expected,
            "{func}: {local}"
        );
    }
    // Nothing expects a type here, so the binding stays open as before.
    assert_eq!(
        function(&result, "unused").locals[0].ty,
        Ty::Optional(Box::new(Ty::Error))
    );
}

#[test]
fn a_value_boxed_into_an_optional_slot_learns_the_payload_type() {
    // The slot boxes `r` as `Some(r)` (P13), so `r` learns the payload, not the optional.
    let result = lower(
        r#"
fn wrap() -> Result<i64, str>? {
    let r = Err("e")
    return r
}
"#,
    );
    assert!(!result.has_errors(), "{:?}", result.diagnostics);
    assert_eq!(local_ty(function(&result, "wrap"), "r"), "Result<i64, str>");
}
