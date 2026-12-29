//! DESIGN-FE-003 "Structural equality lowering": a generated equality function is an
//! ordinary MIR function in the RFC-0020 function-level object cache. Its name depends on the
//! compared type alone and its fingerprint on the compared structure, so an unrelated edit
//! keeps its object, a field change recompiles it, and the same source always yields the
//! same object.

use avocet_codegen_cranelift::IncrementalProject;
use avocet_hir::Ty;
use avocet_mir::value_eq_glue::eq_function_name;

fn source(second_field: &str, other_body: &str) -> String {
    format!(
        "pub struct P {{\n    a: i64\n    b: {second_field}\n}}\n\n\
         pub fn same(x: P, y: P) -> bool {{\n    return x == y\n}}\n\n\
         pub fn other(x: i64) -> i64 {{\n    return {other_body}\n}}\n"
    )
}

fn eq_key() -> String {
    let p = Ty::Named {
        name: "P".to_string(),
        args: Vec::new(),
    };
    format!("fn:{}", eq_function_name(&p))
}

fn eq_object(project: &IncrementalProject) -> Vec<u8> {
    project
        .cached_object_bytes("app", &eq_key())
        .unwrap_or_else(|| panic!("no cached object for '{}'", eq_key()))
        .to_vec()
}

#[test]
fn generated_equality_functions_follow_the_compared_structure() {
    let mut project = IncrementalProject::new();
    project.add_module("app", "src/app.avo", source("str", "x + 1"));

    let cold = project.rebuild().unwrap();
    assert!(!cold.has_errors(), "{:?}", cold.diagnostics);
    assert_eq!(cold.total_functions, 3, "same, other and the function of P");
    assert_eq!(cold.functions_recompiled, 3);
    let str_object = eq_object(&project);

    // An edit that does not touch P keeps the generated function's object.
    project.update_module("app", source("str", "x + 2"));
    let unrelated = project.rebuild().unwrap();
    assert_eq!(unrelated.functions_recompiled, 1, "{unrelated:?}");
    assert_eq!(unrelated.functions_cached, 2);
    assert_eq!(eq_object(&project), str_object);

    // A field type change keeps the name and recompiles the comparison. The caller's MIR
    // still calls the same function by name; its fingerprint covers the layout of `P`, its
    // parameter type, so it is compiled again too. `other` keeps its object.
    project.update_module("app", source("i64", "x + 2"));
    let changed = project.rebuild().unwrap();
    assert!(!changed.has_errors(), "{:?}", changed.diagnostics);
    assert_eq!(changed.functions_recompiled, 2, "{changed:?}");
    assert_eq!(changed.functions_cached, 1);
    assert_ne!(eq_object(&project), str_object);

    // Back to the first shape: the same source compiles to the same object.
    project.update_module("app", source("str", "x + 2"));
    let restored = project.rebuild().unwrap();
    assert_eq!(restored.functions_recompiled, 2, "{restored:?}");
    assert_eq!(eq_object(&project), str_object);

    let mut fresh = IncrementalProject::new();
    fresh.add_module("app", "src/app.avo", source("str", "x + 2"));
    assert!(!fresh.rebuild().unwrap().has_errors());
    assert_eq!(
        eq_object(&fresh),
        str_object,
        "names and objects are deterministic"
    );
}

/// An invariant is a function of its own, and the functions that build the record call it.
#[test]
fn a_new_invariant_recompiles_the_functions_that_check_it() {
    let source = |invariants: &str| {
        format!(
            "pub struct P {{\n    a: i64\n{invariants}}}\n\n\
             pub fn make(x: i64) -> i64 {{\n    let p = P {{ a: x }}\n    return p.a\n}}\n\n\
             pub fn other(x: i64) -> i64 {{\n    return x + 1\n}}\n"
        )
    };
    let mut project = IncrementalProject::new();
    project.add_module("app", "src/app.avo", source("    invariant a > 0\n"));
    let cold = project.rebuild().unwrap();
    assert!(!cold.has_errors(), "{:?}", cold.diagnostics);
    assert_eq!(cold.total_functions, 3, "make, other and the invariant");

    // Another condition: only the invariant's function changes.
    project.update_module("app", source("    invariant a > 1\n"));
    let changed = project.rebuild().unwrap();
    assert!(!changed.has_errors(), "{:?}", changed.diagnostics);
    assert_eq!(changed.functions_cached, 1, "{changed:?}");

    // One more invariant: its function and `make`, which calls it.
    project.update_module("app", source("    invariant a > 1\n    invariant a < 9\n"));
    let added = project.rebuild().unwrap();
    assert_eq!(added.functions_recompiled, 2, "{added:?}");
    assert_eq!(added.functions_cached, 2);
}
