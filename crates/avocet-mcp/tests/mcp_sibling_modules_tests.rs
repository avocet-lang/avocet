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
        {"path":"helper.avo","content":"pub fn value() -> i64 { return 42 }\nfn bad() {\n    let rows: [[i64?]] = [[Some(1)]]\n    println(rows.len)\n}"}
    ]})).unwrap();
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{report}");
    assert_eq!(diagnostics[0]["code"], "E4017", "{report}");
    assert_eq!(diagnostics[0]["spans"][0]["file"], "helper.avo");
    assert_eq!(diagnostics[0]["spans"][0]["line"], 3);
}
