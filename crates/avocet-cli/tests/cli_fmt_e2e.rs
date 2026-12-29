use std::fs;
use std::process::Command;

#[test]
fn cli_fmt_check_stdout_and_inplace_idempotence() {
    let bin = env!("CARGO_BIN_EXE_avocet");
    let tmp_dir = std::env::temp_dir().join(format!("avocet_fmt_e2e_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();

    let file_path = tmp_dir.join("sample.avo");
    let messy = "pub  fn  add( x : i64 , y : i64 ) -> i64 { return x+y }\n";
    fs::write(&file_path, messy).unwrap();

    // 1. `--check` fails with exit code 1 on unformatted input
    let check_before = Command::new(bin)
        .args(["fmt", "--check"])
        .arg(&file_path)
        .output()
        .expect("failed to execute avocet fmt --check");
    assert_eq!(check_before.status.code(), Some(1));

    // 2. `--stdout` prints canonical output without modifying file
    let stdout_run = Command::new(bin)
        .args(["fmt", "--stdout"])
        .arg(&file_path)
        .output()
        .expect("failed to execute avocet fmt --stdout");
    assert!(stdout_run.status.success());
    let formatted_stdout = String::from_utf8(stdout_run.stdout).unwrap();
    assert_eq!(
        formatted_stdout,
        "pub fn add(x: i64, y: i64) -> i64 {\n    return x + y\n}\n"
    );
    assert_eq!(fs::read_to_string(&file_path).unwrap(), messy);

    // 3. In-place format rewrites file canonically
    let inplace = Command::new(bin)
        .arg("fmt")
        .arg(&file_path)
        .output()
        .expect("failed to execute avocet fmt");
    assert!(inplace.status.success());
    assert_eq!(fs::read_to_string(&file_path).unwrap(), formatted_stdout);

    // 4. `--check` now succeeds with exit code 0 (idempotent)
    let check_after = Command::new(bin)
        .args(["fmt", "--check"])
        .arg(&file_path)
        .output()
        .expect("failed to execute avocet fmt --check after formatting");
    assert!(check_after.status.success());

    // 5. Broken syntax file fails cleanly with AI-JSON and is untouched
    let broken_path = tmp_dir.join("broken.avo");
    let broken_src = "fn bad(x) { let y = 1 + }\n";
    fs::write(&broken_path, broken_src).unwrap();
    let broken_run = Command::new(bin)
        .args(["fmt", "--error-format", "ai-json"])
        .arg(&broken_path)
        .output()
        .expect("failed to execute avocet fmt on broken file");
    assert_eq!(broken_run.status.code(), Some(1));
    assert_eq!(fs::read_to_string(&broken_path).unwrap(), broken_src);
    let json: serde_json::Value =
        serde_json::from_slice(&broken_run.stdout).expect("valid AI-JSON output");
    assert_eq!(json["status"], "error");

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cli_fmt_accepts_and_preserves_documentation_comments() {
    let bin = env!("CARGO_BIN_EXE_avocet");
    let file_path = std::env::temp_dir().join(format!(
        "avocet_fmt_doc_comments_{}.avo",
        std::process::id()
    ));
    let source =
        "/// Public API description.\n/** More details. */\npub   fn   value( x:i64)->i64 {x}\n";
    fs::write(&file_path, source).unwrap();

    let output = Command::new(bin)
        .args(["fmt", "--stdout"])
        .arg(&file_path)
        .output()
        .expect("failed to execute avocet fmt with documentation comments");
    let _ = fs::remove_file(&file_path);

    assert!(output.status.success());
    let formatted = String::from_utf8(output.stdout).unwrap();
    assert!(formatted.contains(
        "/// Public API description.\n/** More details. */\npub fn value(x: i64) -> i64 {"
    ));
}

#[test]
fn multiline_diagnostic_spans_agree_with_lsp_and_mcp() {
    use serde_json::{Value, json};

    let source = "pub fn main() {\r\n    let value = \"\"\"\r\n    한글";
    let path = std::env::temp_dir().join(format!(
        "avocet_week76_diagnostic_{}.avo",
        std::process::id()
    ));
    std::fs::write(&path, source).unwrap();
    let check = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(["check", "--error-format=ai-json"])
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(!check.status.success(), "{check:?}");
    let cli: Value = serde_json::from_slice(&check.stdout).unwrap();
    let primary = |report: &Value| {
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|diag| diag["code"] == "E1002")
            .expect("unterminated multiline literal diagnostic")["spans"][0]
            .clone()
    };
    let cli_span = primary(&cli);
    assert_eq!(cli_span["line"], 2);
    assert_eq!(cli_span["col_start"], 17);

    let mut lsp = avocet_lsp::LspServer::new();
    let published = lsp.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": { "textDocument": {
            "uri": "file:///workspace/week76.avo", "languageId": "avocet", "version": 1,
            "text": source
        } }
    }));
    let diagnostic = published[0]["params"]["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|diagnostic| diagnostic["code"] == "E1002")
        .unwrap();
    assert_eq!(
        diagnostic["range"]["start"],
        json!({"line": 1, "character": 16})
    );

    let mut mcp = avocet_mcp::McpServer::new();
    mcp.handle_request(&json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": "2024-11-05", "capabilities": {} }
    }));
    let checked = mcp
        .handle_request(&json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "avocet_check", "arguments": {
                "files": [{ "path": "week76.avo", "content": source }]
            } }
        }))
        .unwrap();
    let mcp_report: Value =
        serde_json::from_str(checked["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let mcp_span = primary(&mcp_report);
    for field in ["line", "col_start", "col_end", "snippet"] {
        assert_eq!(mcp_span[field], cli_span[field], "{field}");
    }
}

#[test]
fn string_concatenation_requires_two_strings() {
    let path = std::env::temp_dir().join(format!("avocet_week76_mixed_{}.avo", std::process::id()));
    std::fs::write(&path, "pub fn main() { println(\"abc\" + 1) }\n").unwrap();
    let checked = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(["check", "--error-format=ai-json"])
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(!checked.status.success(), "{checked:?}");
    let json: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
    let diagnostics = json["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics[0]["code"], "E4001");
    assert!(
        diagnostics[0]["message"]
            .as_str()
            .unwrap()
            .contains("string concatenation")
    );
}

#[test]
fn cli_fmt_check_accepts_its_own_output_for_crlf_and_mixed_files() {
    let bin = env!("CARGO_BIN_EXE_avocet");
    let path = std::env::temp_dir().join(format!("avocet_fmt_crlf_{}.avo", std::process::id()));
    let run = |args: &[&str]| {
        let output = Command::new(bin).args(args).arg(&path).output();
        output.expect("failed to execute avocet fmt").status.code()
    };
    let source = "/* outer\r\n   comment */\r\nfn   f() -> str {\r\n    return \"\"\"\r\nvalue\"\"\"\r\n}\r\n";
    let mixed = source.replace("{\r\n", "{\n");
    for text in [source, mixed.as_str()] {
        fs::write(&path, text).unwrap();
        assert_eq!(run(&["fmt", "--check"]), Some(1));
        assert_eq!(run(&["fmt"]), Some(0));
        assert_eq!(run(&["fmt", "--check"]), Some(0));
        let formatted = fs::read_to_string(&path).unwrap();
        assert!(formatted.contains("fn f() -> str {"));
        assert!(formatted.contains("\"\"\"\r\nvalue\"\"\""));
        if text == source {
            assert_eq!(formatted, source.replace("fn   f", "fn f"));
        }
    }
    fs::remove_file(&path).unwrap();
}
