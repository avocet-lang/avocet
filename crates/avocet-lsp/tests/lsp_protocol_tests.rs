//! Week 35 `avocet-lsp` Protocol Integration Test Suite.
//!
//! Verifies all LSP 3.17 features backed by the shared `salsa` incremental cache:
//! 1. `initialize`, `didOpen`, incremental `didChange`, `publishDiagnostics`
//! 2. AI-JSON patch -> LSP `textDocument/codeAction` (Quick Fix) round-trip
//! 3. `textDocument/hover` (inferred local types, function contracts, struct invariants, methods)
//! 4. `textDocument/definition` (local bindings & cross-module imported symbols)
//! 5. `textDocument/completion` (dot struct/enum/module members + scope locals/keywords)
//! 6. `textDocument/codeLens` & `workspace/executeCommand` (`avocet.runTest` via Cranelift JIT)
//! 7. `textDocument/documentSymbol` & `textDocument/formatting` (`avocet fmt`)

use std::io::Cursor;

use avocet_lsp::{LspServer, read_lsp_message, write_lsp_message};
use serde_json::{Value, json};

#[test]
fn extern_declarations_are_valid_and_extern_is_a_completion_keyword() {
    let mut server = LspServer::new();
    let uri = "file:///workspace/src/native_api.avo";
    let source = "pub extern fn lookup(key: str) -> i64?\n";
    let opened = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": { "uri": uri, "languageId": "avocet", "version": 1, "text": source }
        }
    }));
    let diagnostics = opened[0]["params"]["diagnostics"].as_array().unwrap();
    assert!(
        diagnostics.is_empty(),
        "extern declaration diagnostics: {diagnostics:?}"
    );

    let completion = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "textDocument/completion",
        "params": {
            "textDocument": { "uri": uri },
            "position": { "line": 1, "character": 0 }
        }
    }));
    let labels: Vec<&str> = completion[0]["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap())
        .collect();
    assert!(labels.contains(&"extern"), "completion labels={labels:?}");
}

#[test]
fn lsp_initialize_diagnostics_and_quickfix_code_action_roundtrip() {
    let mut server = LspServer::new();

    // 1. Initialize & check advertised capabilities
    let init_out = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "capabilities": {} }
    }));
    assert_eq!(init_out.len(), 1);
    let caps = &init_out[0]["result"]["capabilities"];
    assert_eq!(caps["hoverProvider"], true);
    assert_eq!(caps["definitionProvider"], true);
    assert_eq!(caps["codeLensProvider"]["resolveProvider"], false);
    assert_eq!(caps["documentFormattingProvider"], true);
    assert_eq!(init_out[0]["result"]["serverInfo"]["name"], "avocet-lsp");

    let uri = "file:///workspace/src/bank.avo";
    let broken_src = r#"#!/example/avocet-script
pub fn withdraw(balance: mut i64, amount: i64) -> i64
    requires amount > 0
    requires balance >= amount
    ensures balance == old(balance) - amount
{
    balance -= amount
    return balance
}

test "withdraw works" {
    let b = 1000
    assert withdraw(b, 400) == 600
    assert b == 600
}
"#;

    // 2. Open broken file (`let b = 1000` missing `mut` -> E2042)
    let open_out = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": {
                "uri": uri,
                "languageId": "avocet",
                "version": 1,
                "text": broken_src
            }
        }
    }));
    assert_eq!(open_out.len(), 1);
    assert_eq!(open_out[0]["method"], "textDocument/publishDiagnostics");
    let diags = open_out[0]["params"]["diagnostics"].as_array().unwrap();
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0]["code"], "E2042");
    assert_eq!(diags[0]["severity"], 1);
    let diag_range = diags[0]["range"].clone();
    assert_eq!(diag_range["start"]["line"], 12);

    // 3. Request Quick Fix Code Actions at the diagnostic range
    let ca_out = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "textDocument/codeAction",
        "params": {
            "textDocument": { "uri": uri },
            "range": diag_range,
            "context": { "diagnostics": diags }
        }
    }));
    let actions = ca_out[0]["result"].as_array().unwrap();
    assert!(
        !actions.is_empty(),
        "expected Quick Fix code action for E2042"
    );
    let fix = &actions[0];
    assert_eq!(fix["kind"], "quickfix");
    assert_eq!(fix["isPreferred"], true);
    let edits = fix["edit"]["changes"][uri].as_array().unwrap();
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0]["newText"], "mut ");

    // 4. Apply Quick Fix via incremental `didChange` -> diagnostics clear to 0!
    let change_out = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didChange",
        "params": {
            "textDocument": { "uri": uri, "version": 2 },
            "contentChanges": [
                {
                    "range": edits[0]["range"],
                    "text": edits[0]["newText"]
                }
            ]
        }
    }));
    let after_diags = change_out[0]["params"]["diagnostics"].as_array().unwrap();
    assert!(
        after_diags.is_empty(),
        "expected 0 diagnostics after applying Quick Fix, got {after_diags:?}"
    );
}

#[test]
fn lsp_hover_shows_inferred_types_contracts_and_invariants() {
    let mut server = LspServer::new();
    let uri = "file:///workspace/src/thermo.avo";
    let src = r#"pub struct Temperature {
    pub celsius: f64
    invariant celsius >= -273.15
}

impl Temperature {
    pub fn to_kelvin(self) -> f64
        ensures result >= 0.0
    {
        return self.celsius + 273.15
    }
}

pub fn make_warm(c: f64) -> Temperature
    requires c >= 0.0
{
    let t = Temperature { celsius: c }
    let k = t.to_kelvin()
    return Temperature { celsius: k - 273.15 }
}
"#;

    let _ = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": { "uri": uri, "languageId": "avocet", "version": 1, "text": src }
        }
    }));

    // 1. Hover on `Temperature` (line 16: `    let t = Temperature { celsius: c }`)
    let h_struct = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "textDocument/hover",
        "params": {
            "textDocument": { "uri": uri },
            "position": { "line": 16, "character": 14 }
        }
    }));
    let md_struct = h_struct[0]["result"]["contents"]["value"].as_str().unwrap();
    assert!(
        md_struct.contains("pub struct Temperature"),
        "md={md_struct}"
    );
    assert!(
        md_struct.contains("invariant celsius >= -273.15"),
        "expected invariant in hover: {md_struct}"
    );

    // 2. Hover on local `t` (line 17: `    let k = t.to_kelvin()`)
    let h_local = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "textDocument/hover",
        "params": {
            "textDocument": { "uri": uri },
            "position": { "line": 17, "character": 12 }
        }
    }));
    let md_local = h_local[0]["result"]["contents"]["value"].as_str().unwrap();
    assert!(
        md_local.contains("let t: Temperature"),
        "expected inferred local type in hover: {md_local}"
    );

    // 3. Hover on method `to_kelvin` (`t.to_kelvin()` on line 17)
    let h_method = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 12,
        "method": "textDocument/hover",
        "params": {
            "textDocument": { "uri": uri },
            "position": { "line": 17, "character": 16 }
        }
    }));
    let md_method = h_method[0]["result"]["contents"]["value"].as_str().unwrap();
    assert!(md_method.contains("to_kelvin"), "md={md_method}");
    assert!(
        md_method.contains("ensures result >= 0.0"),
        "expected contract in method hover: {md_method}"
    );
}

#[test]
fn builtin_list_method_hover_handles_string_lists_at_nested_loop_bindings() {
    let mut server = LspServer::new();
    let uri = "file:///workspace/src/nested_enumeration.avo";
    let source = r#"test "nested enumeration" {
    let rows = [["Ada", "Grace"], ["Linus"]]
    for (row_index, row) in rows.enumerate() {
        for (column_index, _) in row.enumerate() {
            assert row_index + column_index >= 0
        }
    }
}
"#;
    let _ = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {"textDocument": {
            "uri": uri, "languageId": "avocet", "version": 1, "text": source
        }}
    }));

    for (id, line) in [(1, 2usize), (2, 3usize)] {
        let character = source.lines().nth(line).unwrap().find("enumerate").unwrap() + 2;
        let response = server.handle_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "textDocument/hover",
            "params": {
                "textDocument": {"uri": uri},
                "position": {"line": line, "character": character}
            }
        }));
        let markdown = response[0]["result"]["contents"]["value"]
            .as_str()
            .unwrap_or_default();
        assert!(
            markdown.contains("fn enumerate(self) -> [(i64, T)]"),
            "line={line}, hover={markdown}"
        );
    }
}

/// GEN-3: a generic call without type arguments shows the type the expected type inferred,
/// the same one `check` and the MIR use.
#[test]
fn lsp_hover_shows_types_inferred_from_the_expected_type() {
    let mut server = LspServer::new();
    let uri = "file:///workspace/src/view.avo";
    let src = r#"enum Node<M> {
    Text(str)
    Column([Node<M>])
}

enum Msg {
    Inc
}

fn text<M>(s: str) -> Node<M> {
    return Node.Text(s)
}

fn column<M>(kids: [Node<M>]) -> Node<M> {
    return Node.Column(kids)
}

fn page() -> Node<Msg> {
    let root: Node<Msg> = column([text("a")])
    let kids = [root, text("b")]
    return column(kids)
}
"#;
    let opened = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": { "uri": uri, "languageId": "avocet", "version": 1, "text": src }
        }
    }));
    let diagnostics = opened[0]["params"]["diagnostics"].as_array().unwrap();
    assert!(diagnostics.is_empty(), "diagnostics: {diagnostics:?}");

    // Hover on `kids` in `return column(kids)` (line 20).
    let hover = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 20,
        "method": "textDocument/hover",
        "params": {
            "textDocument": { "uri": uri },
            "position": { "line": 20, "character": 19 }
        }
    }));
    let md = hover[0]["result"]["contents"]["value"].as_str().unwrap();
    assert!(md.contains("let kids: [Node<Msg>]"), "md={md}");
}

#[test]
fn lsp_go_to_definition_and_completion_across_imported_modules() {
    let mut server = LspServer::new();
    let domain_uri = "file:///workspace/src/domain.avo";
    let bank_uri = "file:///workspace/src/bank.avo";

    let domain_src = r#"pub struct Wallet {
    pub balance: i64
    invariant balance >= 0
}

pub enum Currency {
    Usd
    Krw
    Eur
}

pub fn calc_fee(amount: i64) -> i64
    requires amount > 0
{
    return amount / 100
}
"#;

    let bank_src = r#"use domain

pub fn charge(w: mut domain.Wallet, amt: i64) -> i64
    requires amt > 0
{
    let fee = domain.calc_fee(amt)
    w.balance -= amt + fee
    return w.balance
}
"#;

    let _ = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": { "textDocument": { "uri": domain_uri, "languageId": "avocet", "version": 1, "text": domain_src } }
    }));
    let open_bank = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": { "textDocument": { "uri": bank_uri, "languageId": "avocet", "version": 1, "text": bank_src } }
    }));
    assert!(
        open_bank[0]["params"]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty(),
        "cross-module open must have 0 diagnostics: {open_bank:?}"
    );

    // 1. Go to Definition on `domain.calc_fee` (line 5: `    let fee = domain.calc_fee(amt)`)
    let def_fee = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 20,
        "method": "textDocument/definition",
        "params": {
            "textDocument": { "uri": bank_uri },
            "position": { "line": 5, "character": 23 }
        }
    }));
    assert_eq!(def_fee[0]["result"]["uri"], domain_uri);
    assert_eq!(def_fee[0]["result"]["range"]["start"]["line"], 11);

    // 2. Go to Definition on local `fee` (line 6: `    w.balance -= amt + fee`) -> line 5
    let def_local = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 21,
        "method": "textDocument/definition",
        "params": {
            "textDocument": { "uri": bank_uri },
            "position": { "line": 6, "character": 28 }
        }
    }));
    assert_eq!(def_local[0]["result"]["uri"], bank_uri);
    assert_eq!(def_local[0]["result"]["range"]["start"]["line"], 5);

    // 3. Dot completion on `domain.` -> returns `Wallet`, `Currency`, `calc_fee`
    let comp_mod = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 22,
        "method": "textDocument/completion",
        "params": {
            "textDocument": { "uri": bank_uri },
            "position": { "line": 5, "character": 21 }
        }
    }));
    let mod_labels: Vec<&str> = comp_mod[0]["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert!(mod_labels.contains(&"Wallet"), "labels={mod_labels:?}");
    assert!(mod_labels.contains(&"calc_fee"), "labels={mod_labels:?}");
    assert!(mod_labels.contains(&"Currency"), "labels={mod_labels:?}");

    // 4. Dot completion on `w.` (line 6: `    w.balance...`, cursor right after `w.`) -> `balance`
    let comp_field = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 23,
        "method": "textDocument/completion",
        "params": {
            "textDocument": { "uri": bank_uri },
            "position": { "line": 6, "character": 6 }
        }
    }));
    let field_labels: Vec<&str> = comp_field[0]["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert!(field_labels.contains(&"balance"), "labels={field_labels:?}");

    // 5. Enum variant completion on `Currency.`
    let enum_uri = "file:///workspace/src/enum_use.avo";
    let enum_src = "use domain\n\nfn demo() {\n    let c = Currency.\n}\n";
    let _ = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": { "textDocument": { "uri": enum_uri, "languageId": "avocet", "version": 1, "text": enum_src } }
    }));
    let comp_enum = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 24,
        "method": "textDocument/completion",
        "params": {
            "textDocument": { "uri": enum_uri },
            "position": { "line": 3, "character": 21 }
        }
    }));
    let enum_labels: Vec<&str> = comp_enum[0]["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert_eq!(enum_labels, vec!["Usd", "Krw", "Eur"]);
}

#[test]
fn lsp_codelens_execute_test_document_symbols_formatting_and_framing() {
    let uri = "file:///workspace/src/math.avo";
    let messy_src = "pub fn double(x: i64) -> i64 {\nreturn x * 2\n}\n\ntest \"double positive\" {\n    assert double(21) == 42\n}\n\ntest \"double zero\" {\n    assert double(0) == 0\n}\n";

    // Exercise actual `Content-Length` stdio framing through `LspServer::serve_stdio`!
    let requests = [
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "capabilities": {} }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": { "textDocument": { "uri": uri, "languageId": "avocet", "version": 1, "text": messy_src } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/codeLens",
            "params": { "textDocument": { "uri": uri } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "workspace/executeCommand",
            "params": {
                "command": "avocet.runTest",
                "arguments": [uri, "double positive"]
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "textDocument/documentSymbol",
            "params": { "textDocument": { "uri": uri } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "textDocument/formatting",
            "params": { "textDocument": { "uri": uri }, "options": { "tabSize": 4, "insertSpaces": true } }
        }),
        json!({ "jsonrpc": "2.0", "id": 6, "method": "shutdown" }),
        json!({ "jsonrpc": "2.0", "method": "exit" }),
    ];

    let mut input = Vec::new();
    for r in &requests {
        write_lsp_message(&mut input, r).unwrap();
    }

    let mut server = LspServer::new();
    let mut output = Vec::new();
    server
        .serve_stdio(Cursor::new(input), &mut output)
        .expect("serve_stdio");

    let mut reader = Cursor::new(output);
    let mut messages: Vec<Value> = Vec::new();
    while let Some(msg) = read_lsp_message(&mut reader).unwrap() {
        messages.push(msg);
    }

    // Check CodeLens (id 2): 2 inline tests with `avocet.runTest` command
    let lens_resp = messages
        .iter()
        .find(|m| m.get("id") == Some(&json!(2)))
        .unwrap();
    let lenses = lens_resp["result"].as_array().unwrap();
    assert_eq!(lenses.len(), 2);
    assert_eq!(lenses[0]["command"]["command"], "avocet.runTest");
    assert_eq!(
        lenses[0]["command"]["arguments"],
        json!([uri, "double positive"])
    );
    assert_eq!(
        lenses[1]["command"]["arguments"],
        json!([uri, "double zero"])
    );

    // Check `workspace/executeCommand` (id 3): ran Cranelift JIT test natively!
    let run_resp = messages
        .iter()
        .find(|m| m.get("id") == Some(&json!(3)))
        .unwrap();
    assert_eq!(run_resp["result"]["status"], "ok");
    assert_eq!(run_resp["result"]["passed"], 1);
    assert_eq!(run_resp["result"]["failed"], 0);

    // Check `documentSymbol` (id 4): function + 2 tests
    let sym_resp = messages
        .iter()
        .find(|m| m.get("id") == Some(&json!(4)))
        .unwrap();
    let sym_names: Vec<&str> = sym_resp["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert!(sym_names.contains(&"double"));
    assert!(sym_names.contains(&"test \"double positive\""));
    assert!(sym_names.contains(&"test \"double zero\""));

    // Check `formatting` (id 5): canonically indents `return x * 2`
    let fmt_resp = messages
        .iter()
        .find(|m| m.get("id") == Some(&json!(5)))
        .unwrap();
    let fmt_edits = fmt_resp["result"].as_array().unwrap();
    assert_eq!(fmt_edits.len(), 1);
    assert!(
        fmt_edits[0]["newText"]
            .as_str()
            .unwrap()
            .contains("    return x * 2")
    );
}

#[test]
fn native_rejection_points_to_the_unsupported_binding() {
    let mut server = LspServer::new();
    let opened = server.handle_message(&json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": {"textDocument": {
            "uri": "file:///workspace/src/rejected.avo", "languageId": "avocet", "version": 1,
            "text": "fn main() {\n    let rows: {i64: fn({u8: i64}) -> ()} = {:}\n    println(rows.len)\n}"
        }}
    }));
    let diag = &opened[0]["params"]["diagnostics"][0];
    assert_eq!(diag["code"], "E4017", "{opened:?}");
    assert_eq!(diag["range"]["start"], json!({"line":1, "character":4}));
}

/// RFC-0020: a use of a deprecated declaration is tagged, completion marks the declaration,
/// hover shows its status, and the declaration in another file is located in that file's
/// UTF-16 columns.
#[test]
fn deprecated_api_is_tagged_in_diagnostics_completion_and_hover() {
    let mut server = LspServer::new();
    let domain_uri = "file:///workspace/src/domain.avo";
    let bank_uri = "file:///workspace/src/bank.avo";
    // The emoji is two UTF-16 units: the name starts at character 16, not 15.
    let domain_src = "@deprecated(note: \"Use fee.\")\n/* \u{1F600} */ pub fn old_fee(amount: i64) -> i64 {\n    return amount / 100\n}\n";
    let bank_src =
        "use domain\n\nfn charge(amt: i64) -> i64 {\n    return domain.old_fee(amt)\n}\n";
    let _ = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": { "textDocument": { "uri": domain_uri, "languageId": "avocet", "version": 1, "text": domain_src } }
    }));
    let opened = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": { "textDocument": { "uri": bank_uri, "languageId": "avocet", "version": 1, "text": bank_src } }
    }));
    let diagnostics = opened[0]["params"]["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    let warning = &diagnostics[0];
    assert_eq!(warning["code"], "W4025");
    assert_eq!(warning["severity"], 2);
    assert_eq!(warning["tags"], json!([2]));
    let declaration = &warning["relatedInformation"][0]["location"];
    assert_eq!(declaration["uri"], domain_uri);
    assert_eq!(
        declaration["range"],
        json!({ "start": { "line": 1, "character": 16 }, "end": { "line": 1, "character": 23 } })
    );

    let completion = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "textDocument/completion",
        "params": {
            "textDocument": { "uri": bank_uri },
            "position": { "line": 3, "character": 18 }
        }
    }));
    let items = completion[0]["result"]["items"].as_array().unwrap();
    let old_fee = items
        .iter()
        .find(|item| item["label"] == "old_fee")
        .unwrap_or_else(|| panic!("{items:?}"));
    assert_eq!(old_fee["tags"], json!([1]));

    let hover = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "textDocument/hover",
        "params": {
            "textDocument": { "uri": bank_uri },
            "position": { "line": 3, "character": 21 }
        }
    }));
    let markdown = hover[0]["result"]["contents"]["value"].as_str().unwrap();
    assert!(markdown.contains("**Deprecated** Use fee."), "{markdown}");
}

#[test]
fn private_type_in_a_public_signature_is_reported_and_cleared_by_its_quick_fix() {
    let mut server = LspServer::new();
    let uri = "file:///workspace/src/api.avo";
    let opened = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": {
                "uri": uri,
                "languageId": "avocet",
                "version": 1,
                "text": "struct P { n: i64 }\npub fn get(p: P) -> i64 { return p.n }\n"
            }
        }
    }));
    let diagnostics = opened[0]["params"]["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0]["code"], "E4028");
    assert_eq!(
        diagnostics[0]["range"]["start"],
        json!({ "line": 1, "character": 14 })
    );
    let actions = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "textDocument/codeAction",
        "params": {
            "textDocument": { "uri": uri },
            "range": diagnostics[0]["range"],
            "context": { "diagnostics": diagnostics }
        }
    }));
    let actions = actions[0]["result"].as_array().unwrap();
    assert_eq!(actions.len(), 2, "{actions:?}");
    let edit = &actions[0]["edit"]["changes"][uri][0];
    let changed = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didChange",
        "params": {
            "textDocument": { "uri": uri, "version": 2 },
            "contentChanges": [{ "range": edit["range"], "text": edit["newText"] }]
        }
    }));
    assert_eq!(changed[0]["params"]["diagnostics"], json!([]));
}

#[test]
fn contract_clause_calls_with_side_effects_are_diagnosed() {
    let mut server = LspServer::new();
    let source = "fn noisy(n: i64) -> bool {\n    println(n)\n    return n > 0\n}\n\
                  fn f(n: i64)\n    requires noisy(n)\n{}\n";
    let opened = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": { "textDocument": {
            "uri": "file:///workspace/src/clause.avo",
            "languageId": "avocet", "version": 1, "text": source
        } }
    }));
    let diagnostics = opened[0]["params"]["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0]["code"], "E4030", "{diagnostics:?}");
    assert_eq!(
        diagnostics[0]["range"]["start"]["line"], 5,
        "{diagnostics:?}"
    );
}

#[test]
fn completion_lists_functions_on_the_type_and_methods_on_a_value() {
    let mut server = LspServer::new();
    let mut complete = |name: &str, source: &str| -> Vec<String> {
        let uri = format!("file:///workspace/src/{name}.avo");
        let _ = server.handle_message(&json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": { "textDocument": { "uri": uri, "languageId": "avocet", "version": 1, "text": source } }
        }));
        let Some(offset) = source.find("@") else {
            return Vec::new();
        };
        let line = source[..offset].matches('\n').count();
        let character = offset - source[..offset].rfind('\n').map_or(0, |n| n + 1);
        let found = server.handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "textDocument/completion",
            "params": { "textDocument": { "uri": uri }, "position": { "line": line, "character": character } }
        }));
        let items = found[0]["result"]["items"].as_array().unwrap();
        items
            .iter()
            .map(|i| i["label"].as_str().unwrap().to_string())
            .collect()
    };
    let point = "pub struct Point { x: i64 }\nimpl Point {\n    pub fn origin() -> Point { return Point { x: 0 } }\n    pub fn moved(self) -> Point { return self }\n}\n";
    complete("shapes", point);
    let own = format!("{point}fn f(p: Point) {{\n    let a = Point.@\n}}\n");
    assert_eq!(complete("own", &own), ["origin"]);
    let value = format!("{point}fn f(p: Point) {{\n    let a = p.@\n}}\n");
    assert_eq!(complete("value", &value), ["x", "moved"]);
    let other = "use shapes as sh\nfn f() {\n    let a = sh.Point.@\n}\n";
    assert_eq!(complete("other", other), ["origin"]);
    // Another module is not offered a private field (RFC-0028).
    let mixed = "pub struct Mixed { x: i64, pub y: i64 }\nimpl Mixed { pub fn sum(self) -> i64 { return self.x + self.y } }\n";
    complete("mixed", mixed);
    let user = "use mixed\nfn f(m: mixed.Mixed) {\n    let a = m.@\n}\n";
    assert_eq!(complete("user", user), ["y", "sum"]);
}
