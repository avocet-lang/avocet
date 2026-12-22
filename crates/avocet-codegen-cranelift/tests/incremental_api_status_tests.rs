//! RFC-0020 "증분 컴파일과 캐시": in the function-level Cranelift object cache, a change of
//! `@deprecated`/`@experimental` alone recompiles nothing yet reports the new warning, and a
//! change of `@inline` recompiles the hinted function. A module whose only diagnostics are
//! warnings still compiles.

use avocet_codegen_cranelift::IncrementalProject;

fn lib(attrs: &str) -> String {
    format!("{attrs}\npub fn legacy(x: i64) -> i64 {{\n    return x * 3 + 1\n}}\n")
}

const APP: &str = "use lib\n\npub fn run(x: i64) -> i64 {\n    return lib.legacy(x) + 1\n}\n";

fn warnings(report: &avocet_codegen_cranelift::IncrementalBuildReport) -> Vec<String> {
    report
        .diagnostics
        .iter()
        .map(|d| format!("{} {}", d.code, d.message))
        .collect()
}

#[test]
fn status_only_edits_reuse_objects_and_refresh_warnings() {
    let mut project = IncrementalProject::new();
    project.add_module("lib", "src/lib.avo", lib("@deprecated(note: \"aa\")"));
    project.add_module("app", "src/app.avo", APP);
    project.set_dependencies("app", &["lib"]);

    let cold = project.rebuild().unwrap();
    assert!(!cold.has_errors(), "{:?}", cold.diagnostics);
    assert_eq!(
        cold.functions_recompiled, 2,
        "the warned module compiles too"
    );
    assert_eq!(warnings(&cold), ["W4025 'legacy' is deprecated. aa."]);

    // Same length and position, another note: the importer's diagnostics change, no object.
    project.update_module("lib", lib("@deprecated(note: \"bb\")"));
    let status = project.rebuild().unwrap();
    assert_eq!(status.functions_recompiled, 0, "{status:?}");
    assert_eq!(status.functions_cached, 2);
    assert_eq!(warnings(&status), ["W4025 'legacy' is deprecated. bb."]);

    // Another state: still no object, the warning kind follows the source.
    project.update_module("lib", lib("@experimental(note: \"bb\")"));
    let kind = project.rebuild().unwrap();
    assert_eq!(kind.functions_recompiled, 0, "{kind:?}");
    assert_eq!(warnings(&kind), ["W4026 'legacy' is experimental. bb."]);

    // `@inline` is part of the MIR fingerprint: the hinted function is compiled again.
    project.update_module("lib", lib("@experimental(note: \"bb\") @inline"));
    let hinted = project.rebuild().unwrap();
    assert_eq!(hinted.functions_recompiled, 1, "{hinted:?}");
    assert_eq!(hinted.functions_cached, 1);
    assert_eq!(warnings(&hinted), ["W4026 'legacy' is experimental. bb."]);
}
