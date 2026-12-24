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
        {"path":"helper.avo","content":"pub fn value() -> i64 { return 42 }\nfn bad() {\n    let rows: {i64: TaskHandle<i64>} = {:}\n    println(rows.len)\n}"}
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
            "fn main() {\n    let rows: {i64: TaskHandle<i64>} = {:}\n    println(rows.len)\n}"}],
            "include_patches": false}))
        .unwrap();
    let first_diagnostic = first["diagnostics"][0].clone();
    assert_eq!(first_diagnostic["code"], "E4017", "{first}");
    assert_eq!(first_diagnostic["spans"][0]["line"], 2, "{first}");

    let edited = server
        .tool_check(json!({"files":[{"path":"main.avo","content":
            "fn main() {\n\n    let rows: {i64: TaskHandle<i64>} = {:}\n    println(rows.len)\n}"}],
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
        "pub fn value() -> i64 {\n    let rows: {i64: TaskHandle<i64>} = {:}\n    println(rows.len)\n    return 42\n}",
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
