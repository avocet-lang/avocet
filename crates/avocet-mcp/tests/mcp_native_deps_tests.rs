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
    fs::remove_dir_all(dir).unwrap();
}
