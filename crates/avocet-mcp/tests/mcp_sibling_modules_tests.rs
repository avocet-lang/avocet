//! LANG-5: `avocet_run_tests` resolves a file's sibling modules from disk and runs its tests
//! with cross-module calls, records and methods.

use avocet_mcp::McpServer;
use serde_json::json;

#[test]
fn run_tests_resolves_sibling_modules() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/ui/modules");
    let mut server = McpServer::new();
    let result = server
        .tool_run_tests(json!({ "target_files": [format!("{root}/main_ok.avo")] }))
        .unwrap();
    assert_eq!(result["status"], "ok", "{result}");
    assert_eq!(result["summary"]["passed"], 1, "{result}");
    assert_eq!(result["summary"]["failed"], 0, "{result}");
}

#[test]
fn check_reports_rejected_imported_bodies_once_in_their_own_file() {
    let mut server = McpServer::new();
    let report = server.tool_check(json!({"files":[
        {"path":"main.avo","content":"use helper\nfn main() { println(helper.value()) }"},
        {"path":"helper.avo","content":"pub fn value() -> i64 { return 42 }\nfn bad() {\n    let rows: {i64: fn({u8: i64}) -> ()} = {:}\n    println(rows.len)\n}"}
    ]})).unwrap();
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{report}");
    assert_eq!(diagnostics[0]["code"], "E4017", "{report}");
    assert_eq!(diagnostics[0]["spans"][0]["file"], "helper.avo");
    assert_eq!(diagnostics[0]["spans"][0]["line"], 3);
}

#[test]
fn native_selection_summary_does_not_reuse_old_diagnostic_spans() {
    let mut server = McpServer::new();
    let first = server
        .tool_check(json!({"files":[{"path":"main.avo","content":
            "fn main() {\n    let rows: {i64: fn({u8: i64}) -> ()} = {:}\n    println(rows.len)\n}"}],
            "include_patches": false}))
        .unwrap();
    let first_diagnostic = first["diagnostics"][0].clone();
    assert_eq!(first_diagnostic["code"], "E4017", "{first}");
    assert_eq!(first_diagnostic["spans"][0]["line"], 2, "{first}");

    let edited = server
        .tool_check(json!({"files":[{"path":"main.avo","content":
            "fn main() {\n\n    let rows: {i64: fn({u8: i64}) -> ()} = {:}\n    println(rows.len)\n}"}],
            "include_patches": false}))
        .unwrap();
    let edited_diagnostic = &edited["diagnostics"][0];
    assert_eq!(edited_diagnostic["code"], "E4017", "{edited}");
    assert_eq!(edited_diagnostic["spans"][0]["line"], 3, "{edited}");
}

#[test]
fn native_selection_summary_propagates_dependency_export_changes() {
    let mut server = McpServer::new();
    let check = |server: &mut McpServer, helper: &str| {
        server
            .tool_check(json!({"files":[
                {"path":"main.avo","content":
                    "use helper\npub fn main() -> i64 { return helper.value() }"},
                {"path":"helper.avo","content":helper}
            ], "include_patches": false}))
            .unwrap()
    };
    let native = check(&mut server, "pub fn value() -> i64 { return 42 }");
    assert_eq!(native["status"], "ok", "{native}");

    let unsupported = check(
        &mut server,
        "pub fn value() -> i64 {\n    let rows: {i64: fn({u8: i64}) -> ()} = {:}\n    println(rows.len)\n    return 42\n}",
    );
    assert_eq!(unsupported["status"], "error", "{unsupported}");
    assert!(
        unsupported["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| { d["code"] == "E4017" && d["spans"][0]["file"] == "main.avo" }),
        "{unsupported}"
    );

    let restored = check(&mut server, "pub fn value() -> i64 { return 42 }");
    assert_eq!(restored["status"], "ok", "{restored}");
}

/// Importers are checked against span-free exports, which once dropped the `invariant` clauses:
/// a JIT test built or changed another module's record without checking it.
#[test]
fn jit_tests_check_invariants_of_imported_structs() {
    let library = "// Offsets differ from the importer's.\npub struct Plain {\n    pub n: i64\n    invariant n >= 0\n}\n";
    for (body, line) in [
        ("let c = lib.Plain { n: 0 - 1 }\n    assert c.n < 0", 4),
        (
            "let mut c = lib.Plain { n: 0 }\n    c.n = 0 - 5\n    assert c.n < 0",
            5,
        ),
    ] {
        let mut server = McpServer::new();
        let main = format!("use lib\n\ntest \"invalid\" {{\n    {body}\n}}\n");
        let check = server
            .tool_check(json!({ "files": [
                { "path": "lib.avo", "content": library },
                { "path": "main.avo", "content": main },
            ] }))
            .unwrap();
        assert_eq!(check["status"], "ok", "{check:#}");
        let run = server
            .tool_run_tests(json!({ "target_files": ["main.avo"] }))
            .unwrap();
        assert_eq!(run["summary"]["failed"], 1, "{run:#}");
        let diag = &run["results"][0]["diagnostics"]["diagnostics"][0];
        assert_eq!(diag["code"], "E3014", "{run:#}");
        assert_eq!(diag["spans"][0]["file"], "main.avo", "{run:#}");
        assert_eq!(diag["spans"][0]["line"], line, "{run:#}");
        assert_eq!(diag["spans"][1]["file"], "lib.avo", "{run:#}");
        assert_eq!(diag["spans"][1]["line"], 4, "{run:#}");
    }
}

/// The importer's exports are compared without spans, so a changed value alone must reach it.
#[test]
fn a_changed_imported_constant_is_checked_again() {
    let mut server = McpServer::new();
    let mut check = |divisor: i64| {
        server
            .tool_check(json!({"files":[
                {"path":"main.avo","content":
                    "use helper\nconst Q: i64 = 10 / helper.N\npub fn main() { println(Q) }"},
                {"path":"helper.avo","content":format!("pub const N: i64 = {divisor}")}
            ], "include_patches": false}))
            .unwrap()
    };
    assert_eq!(check(2)["status"], "ok");
    let zero = check(0);
    assert_eq!(zero["diagnostics"][0]["code"], "E3020", "{zero}");
    assert_eq!(zero["diagnostics"][0]["spans"][0]["file"], "main.avo");
    assert_eq!(check(5)["status"], "ok");
}
