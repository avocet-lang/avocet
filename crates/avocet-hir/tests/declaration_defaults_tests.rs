//! Week 86 (GEN-2): another module's declared defaults.
//!
//! The defining module exports one function per default, and an importer that omits the
//! argument or field calls it. The importer needs only the defining module's export surface,
//! including the span-free one that incremental checking (LSP, MCP) registers.

use avocet_diag::SourceFile;
use avocet_hir::{
    HirCallee, HirExpr, HirExprKind, HirProgram, HirStmt, ModuleExport, ModuleRegistry,
    lower_and_check, lower_with_registry,
};

const WIDGETS: &str = r#"
const BASE: i64 = 10

fn base_size() -> i64 {
    return BASE + 2
}

pub fn text(s: str, size: i64 = base_size()) -> str {
    return "{s}:{size}"
}

pub struct Panel {
    pub title: str = "t"
    pub items: [i64] = [BASE]
}
"#;

const MAIN: &str = r#"
use widgets

fn base_size() -> i64 {
    return 999
}

fn main() {
    let a = widgets.text("a")
    let p = widgets.Panel {}
}
"#;

fn widgets_export(span_free: bool) -> ModuleExport {
    let src = SourceFile::new("widgets.avo", WIDGETS);
    let parsed = avocet_parser::parse(&src);
    let hir = lower_and_check(&src, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let mut export = ModuleExport::from_hir("widgets", &hir.program);
    if span_free {
        export.strip_spans();
    }
    export
}

fn lower_main(export: ModuleExport) -> HirProgram {
    let mut registry = ModuleRegistry::new();
    registry.register(export);
    let src = SourceFile::new("main.avo", MAIN);
    let parsed = avocet_parser::parse(&src);
    let hir = lower_with_registry(&src, &parsed.program, &registry);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    hir.program
}

/// Names of the other-module functions `expr` calls, in evaluation order.
fn imported_calls(expr: &HirExpr, out: &mut Vec<String>) {
    match &expr.kind {
        HirExprKind::Call { callee, args } => {
            for arg in args {
                imported_calls(arg, out);
            }
            if let HirCallee::ImportedFunction { module, name, .. } = callee {
                out.push(format!("{module}.{name}"));
            }
        }
        HirExprKind::StructLit { fields, .. } => {
            for field in fields {
                imported_calls(&field.value, out);
            }
        }
        _ => {}
    }
}

#[test]
fn defining_module_exports_a_function_per_public_default() {
    let export = widgets_export(false);
    for name in [
        "text$default$size",
        "Panel$field$title",
        "Panel$field$items",
    ] {
        let (is_pub, sig) = &export.functions[name];
        assert!(
            !is_pub && sig.is_default_thunk() && sig.params.is_empty(),
            "{name}"
        );
    }
}

#[test]
fn omitted_arguments_and_fields_call_the_defining_modules_defaults() {
    for span_free in [false, true] {
        let program = lower_main(widgets_export(span_free));
        let main = program
            .functions
            .iter()
            .find(|f| f.sig.name == "main")
            .unwrap();
        let mut calls = Vec::new();
        for stmt in &main.body.stmts {
            if let HirStmt::Let { value, .. } = stmt {
                imported_calls(value, &mut calls);
            }
        }
        assert_eq!(
            calls,
            [
                "widgets.text$default$size",
                "widgets.text",
                "widgets.Panel$field$title",
                "widgets.Panel$field$items",
            ],
            "span_free={span_free}"
        );
    }
}
