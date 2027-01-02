//! Standard library declaration mode (`stdlib/std/*.avo`) in `avocet-lsp`.

use std::fs;
use std::path::{Path, PathBuf};

use avocet_lsp::{LspServer, path_to_uri};
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/avocet-lsp has a workspace root")
        .to_path_buf()
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_lsp_std_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn open(server: &mut LspServer, path: &Path) -> Vec<Value> {
    let out = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": {
                "uri": path_to_uri(path),
                "languageId": "avocet",
                "version": 1,
                "text": fs::read_to_string(path).unwrap(),
            }
        }
    }));
    out[0]["params"]["diagnostics"].as_array().unwrap().clone()
}

fn change(server: &mut LspServer, path: &Path, version: u32, text: &str) -> Vec<Value> {
    let out = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didChange",
        "params": {
            "textDocument": { "uri": path_to_uri(path), "version": version },
            "contentChanges": [{ "text": text }],
        }
    }));
    out[0]["params"]["diagnostics"].as_array().unwrap().clone()
}

fn position_of(text: &str, needle: &str) -> (u32, u32) {
    let offset = text
        .find(needle)
        .unwrap_or_else(|| panic!("missing '{needle}'"));
    let prefix = &text[..offset];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() as u32;
    let col = prefix
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .encode_utf16()
        .count() as u32;
    (line, col)
}

#[test]
fn all_repo_stdlib_declaration_files_produce_no_diagnostics() {
    let std_dir = repo_root().join("stdlib/std");
    let mut server = LspServer::new();
    let mut checked = 0usize;
    for entry in fs::read_dir(&std_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("avo") {
            continue;
        }
        let diagnostics = open(&mut server, &path);
        assert!(
            diagnostics.is_empty(),
            "{} reported diagnostics: {diagnostics:?}",
            path.display()
        );
        checked += 1;
    }
    assert!(checked >= 16, "expected all stdlib/std/*.avo files");
}

#[test]
fn stdlib_declaration_mode_validates_edits_contracts_and_live_siblings() {
    let dir = scratch("edits");
    let http = dir.join("stdlib/std/http.avo");
    let json_mod = dir.join("stdlib/std/json.avo");
    let par = dir.join("stdlib/std/par.avo");
    let http_orig = include_str!("../../../stdlib/std/http.avo");
    let json_orig = include_str!("../../../stdlib/std/json.avo");
    let par_orig = include_str!("../../../stdlib/std/par.avo");
    write(&http, http_orig);
    write(&json_mod, json_orig);
    write(&par, par_orig);

    let mut server = LspServer::new();
    assert!(open(&mut server, &http).is_empty());
    assert!(open(&mut server, &par).is_empty());

    // 1. Standard library function bodies are valid since RFC-0026 stage 2.
    let diags = change(
        &mut server,
        &http,
        2,
        &format!("{http_orig}\npub fn legal_body() -> i64 {{ return 1 }}\n"),
    );
    assert!(
        diags.is_empty(),
        "expected a valid stdlib function body: {diags:?}"
    );

    // A body is still type checked; allowing a body does not allow an invalid return.
    let diags = change(
        &mut server,
        &http,
        3,
        &format!("{http_orig}\npub fn bad_body() -> i64 {{ return \"not an integer\" }}\n"),
    );
    assert!(
        diags.iter().any(|d| d["code"] == "E4001"),
        "expected a type mismatch for the invalid function body: {diags:?}"
    );

    // 2. Undefined type inside a stdlib declaration file reports E4036.
    let diags = change(
        &mut server,
        &http,
        4,
        &format!("{http_orig}\npub extern fn broken(x: NoSuchType) -> str\n"),
    );
    assert!(
        diags.iter().any(|d| d["code"] == "E4036"
            && d["message"]
                .as_str()
                .is_some_and(|m| m.contains("NoSuchType"))),
        "expected E4036 for undefined type: {diags:?}"
    );

    // 3. Editing a sibling buffer (`json.avo`) makes a new trait visible immediately in `http.avo`.
    assert!(open(&mut server, &json_mod).is_empty());
    let json_with_trait = format!("{json_orig}\n/// Custom marker.\npub trait LiveCodec {{}}\n");
    assert!(change(&mut server, &json_mod, 2, &json_with_trait).is_empty());
    let diags = change(
        &mut server,
        &http,
        5,
        &format!(
            "{http_orig}\npub extern fn decode_live<T: LiveCodec>(s: str) -> Result<T, str>\n"
        ),
    );
    assert!(
        diags.is_empty(),
        "expected live sibling trait to resolve cleanly: {diags:?}"
    );

    // 4. Invalid contract clause in `par.avo` is diagnosed on `par.avo`.
    let bad_par = par_orig.replace("requires a.len == b.len", "requires missing_arg == b.len");
    let diags = change(&mut server, &par, 2, &bad_par);
    assert!(
        diags.iter().any(|d| d["message"]
            .as_str()
            .is_some_and(|m| m.contains("missing_arg"))),
        "expected contract error on par.avo: {diags:?}"
    );

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn stdlib_path_inside_user_package_still_reports_e4036() {
    let dir = scratch("user_pkg");
    write(
        &dir.join("Avocet.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n",
    );
    let fake = dir.join("stdlib/std/http.avo");
    write(&fake, "pub extern struct Request {}\n");

    let mut server = LspServer::new();
    let diags = open(&mut server, &fake);
    assert!(
        diags.iter().any(|d| d["code"] == "E4036"
            && d["message"]
                .as_str()
                .is_some_and(|m| m.contains("outside the standard library"))),
        "expected user package file to keep reporting E4036: {diags:?}"
    );

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn stdlib_declaration_mode_supports_symbols_hover_completion_and_definition() {
    let http = repo_root().join("stdlib/std/http.avo");
    let arena = repo_root().join("stdlib/std/arena.avo");
    let http_text = fs::read_to_string(&http).unwrap();
    let arena_text = fs::read_to_string(&arena).unwrap();

    let mut server = LspServer::new();
    assert!(open(&mut server, &http).is_empty());
    assert!(open(&mut server, &arena).is_empty());

    // 1. Document symbols include extern structs and extern functions.
    let syms_resp = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "textDocument/documentSymbol",
        "params": { "textDocument": { "uri": path_to_uri(&http) } }
    }));
    let names: Vec<&str> = syms_resp[0]["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert!(names.contains(&"Server"), "{names:?}");
    assert!(names.contains(&"Request"), "{names:?}");
    assert!(names.contains(&"get_text"), "{names:?}");
    assert!(names.contains(&"accept"), "{names:?}");

    // 2. Hover on `Request` in `http.avo` and on `index` field of `extern struct Id<T>` in `arena.avo`.
    let (req_line, req_col) = position_of(&http_text, "Request, str>");
    let hover_req = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "textDocument/hover",
        "params": {
            "textDocument": { "uri": path_to_uri(&http) },
            "position": { "line": req_line, "character": req_col + 1 }
        }
    }));
    let req_md = hover_req[0]["result"]["contents"]["value"]
        .as_str()
        .unwrap_or_default();
    assert!(
        req_md.contains("pub extern struct Request"),
        "{hover_req:?}"
    );

    let (idx_line, idx_col) = position_of(&arena_text, "index: u32");
    let hover_field = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "textDocument/hover",
        "params": {
            "textDocument": { "uri": path_to_uri(&arena) },
            "position": { "line": idx_line, "character": idx_col + 1 }
        }
    }));
    let field_md = hover_field[0]["result"]["contents"]["value"]
        .as_str()
        .unwrap_or_default();
    assert!(field_md.contains("pub index: u32"), "{hover_field:?}");
    assert!(
        field_md.contains("Zero-based slot index"),
        "{hover_field:?}"
    );

    // 3. Go-to-definition on `Request` jumps to `pub extern struct Request` in `http.avo`.
    let def_req = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "textDocument/definition",
        "params": {
            "textDocument": { "uri": path_to_uri(&http) },
            "position": { "line": req_line, "character": req_col + 1 }
        }
    }));
    let (decl_line, _) = position_of(&http_text, "pub extern struct Request");
    assert_eq!(
        def_req[0]["result"]["range"]["start"]["line"], decl_line,
        "{def_req:?}"
    );

    // 4. Go-to-definition on `Deserialize` in `get_json<T: Deserialize>` jumps to `stdlib/std/json.avo`.
    let (de_line, de_col) = position_of(&http_text, "Deserialize>");
    let def_de = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "textDocument/definition",
        "params": {
            "textDocument": { "uri": path_to_uri(&http) },
            "position": { "line": de_line, "character": de_col + 1 }
        }
    }));
    let de_uri = def_de[0]["result"]["uri"].as_str().unwrap_or_default();
    assert!(de_uri.ends_with("stdlib/std/json.avo"), "{def_de:?}");

    // 5. Completion includes live `extern struct` types from the same stdlib file.
    let comp = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "textDocument/completion",
        "params": {
            "textDocument": { "uri": path_to_uri(&http) },
            "position": { "line": req_line, "character": req_col + 3 }
        }
    }));
    let labels: Vec<&str> = comp[0]["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["label"].as_str())
        .collect();
    assert!(labels.contains(&"Request"), "{labels:?}");
}
