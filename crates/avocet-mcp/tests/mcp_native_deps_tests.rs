//! Week 90 (NAT-4): MCP tools read a package's `[native]` table: `use c` headers are found in
//! its `include-dirs`, and `avocet_query_symbol` reports the libraries a build links.

use std::fs;
use std::path::Path;

use avocet_mcp::McpServer;
use serde_json::json;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn native_tables_drive_header_search_and_link_reports() {
    let dir = std::env::temp_dir().join(format!("avocet_mcp_native_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    write(
        &dir.join("sys/include/mathx.h"),
        "#include <stdint.h>\nint64_t mathx_add(int64_t a, int64_t b);\n",
    );
    write(
        &dir.join("sys/Avocet.toml"),
        "[package]\nname = \"mathx-sys\"\nversion = \"0.1.0\"\n\n[native]\nlibs = [\"mathximpl\"]\ninclude-dirs = [\"include\"]\n",
    );
    let lib = dir.join("sys/src/lib.avo");
    // Too few arguments: an error only once the header is found.
    let src = "use c \"mathx.h\" as m\n\npub fn add(a: i64, b: i64) -> i64 {\n    return ffi { m.mathx_add(a) }\n}\n";
    write(&lib, src);

    let mut server = McpServer::new();
    let check = server
        .tool_check(json!({ "files": [{ "path": lib.to_string_lossy(), "content": src }] }))
        .unwrap();
    assert_eq!(check["status"], "error", "{check}");
    assert!(check.to_string().contains("mathx_add"), "{check}");

    let symbol = server
        .tool_query_symbol(json!({ "query": "c:mathx.h:mathx_add" }))
        .unwrap();
    assert_eq!(symbol["found"], true, "{symbol}");
    // `libs` replaces the `mathx` library the header name implies.
    assert_eq!(
        symbol["link"],
        json!([{ "library": "mathximpl", "package": "mathx-sys" }]),
        "{symbol}"
    );

    // A warm project index must notice a manifest edit and refresh the cached workspace.
    write(
        &dir.join("sys/Avocet.toml"),
        "[package]\nname = \"mathx-sys\"\nversion = \"0.1.0\"\n\n[native]\nlibs = [\"mathxnext\"]\ninclude-dirs = [\"include\"]\n",
    );
    let updated_symbol = server
        .tool_query_symbol(json!({ "query": "c:mathx.h:mathx_add" }))
        .unwrap();
    assert_eq!(
        updated_symbol["link"],
        json!([{ "library": "mathxnext", "package": "mathx-sys" }]),
        "workspace cache returned stale manifest data: {updated_symbol}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn package_import_cache_notices_module_file_added_to_disk() {
    let dir = std::env::temp_dir().join(format!("avocet_mcp_module_cache_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let lib = dir.join("src/lib.avo");
    let src = "use later\n\npub fn call() -> i64 {\n    return later.value()\n}\n";
    write(
        &dir.join("Avocet.toml"),
        "[package]\nname = \"cache-probe\"\nversion = \"0.1.0\"\n",
    );
    write(&lib, src);

    let mut server = McpServer::new();
    let check = server
        .tool_check(json!({ "files": [{ "path": lib.to_string_lossy(), "content": src }] }))
        .unwrap();
    assert_eq!(
        check["status"], "error",
        "missing import should fail: {check}"
    );

    write(
        &dir.join("src/later.avo"),
        "pub fn value() -> i64 {\n    return 7\n}\n",
    );
    let found = server
        .tool_query_symbol(json!({ "query": "value" }))
        .unwrap();
    assert_eq!(
        found["status"], "ok",
        "stale import cache hid new module: {found}"
    );
    assert!(!found["matches"].as_array().unwrap().is_empty(), "{found}");

    fs::remove_file(dir.join("src/later.avo")).unwrap();
    let removed = server
        .tool_query_symbol(json!({ "query": "value" }))
        .unwrap();
    assert_eq!(
        removed["status"], "not_found",
        "deleted module remained in the project index: {removed}"
    );

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn workspace_rescan_removes_deleted_virtual_modules() {
    let dir = std::env::temp_dir().join(format!(
        "avocet_mcp_workspace_rescan_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    write(
        &dir.join("Avocet.toml"),
        "[package]\nname = \"rescan-probe\"\nversion = \"0.1.0\"\n",
    );
    write(
        &dir.join("src/lib.avo"),
        "pub fn keep() -> i64 {\n    return 1\n}\n",
    );
    write(
        &dir.join("src/extra.avo"),
        "pub fn disappear() -> i64 {\n    return 2\n}\n",
    );

    let mut server = McpServer::new();
    server.load_workspace_dir(&dir).unwrap();
    let before = server
        .tool_query_symbol(json!({ "query": "disappear" }))
        .unwrap();
    assert_eq!(before["status"], "ok", "{before}");

    fs::remove_file(dir.join("src/extra.avo")).unwrap();
    server.load_workspace_dir(&dir).unwrap();
    let after = server
        .tool_query_symbol(json!({ "query": "disappear" }))
        .unwrap();
    assert_eq!(
        after["status"], "not_found",
        "deleted workspace file remained indexed: {after}"
    );

    fs::remove_dir_all(dir).unwrap();
}
