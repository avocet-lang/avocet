use std::cell::RefCell;
use std::io::Cursor;
use std::sync::Once;

use avocet_diag::validate_v1_schema;
use avocet_mcp::{COMPACT_SPEC, COMPACT_SPEC_URI, McpServer};
use serde_json::{Value, json};

fn extract_tool_json(resp: &Value) -> Value {
    assert_eq!(
        resp["result"]["isError"],
        Value::Bool(false),
        "unexpected MCP tool error: {resp}"
    );
    let text = resp["result"]["content"][0]["text"]
        .as_str()
        .expect("MCP tool result must carry text content");
    serde_json::from_str(text).expect("tool content must be valid JSON")
}

thread_local! {
    /// The salsa queries executed on this thread while [`executed_queries`] runs.
    static EXECUTED: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

/// Process-wide subscriber that records salsa's `WillExecute` events for threads inside
/// [`executed_queries`]. salsa 0.18's `DatabaseImpl` reports each query event through
/// `tracing::debug!` as `salsa_event(Event { .. })`. It is the global default rather than a
/// scoped one: with a single scoped dispatcher, tracing caches a callsite's interest from
/// whichever thread reaches it first, so a parallel test could disable it for this one.
struct QueryLog;

struct Message(String);

impl tracing::field::Visit for Message {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}

impl tracing::Subscriber for QueryLog {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        if !EXECUTED.with_borrow(Option::is_some) {
            return;
        }
        // Format before borrowing mutably: the event's `Debug` may emit nested events.
        let mut message = Message(String::new());
        event.record(&mut message);
        let marker = "WillExecute { database_key: ";
        if message.0.starts_with("salsa_event(")
            && let Some(start) = message.0.find(marker)
        {
            let rest = &message.0[start + marker.len()..];
            let name = rest.split('(').next().unwrap_or(rest).to_string();
            EXECUTED.with_borrow_mut(|log| log.as_mut().map(|log| log.push(name)));
        }
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// Runs `f` and returns the names of the salsa queries it executed, in order. A memoized
/// result that salsa reuses is not listed, so the list shows the work a request did.
fn executed_queries<R>(f: impl FnOnce() -> R) -> (R, Vec<String>) {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        tracing::subscriber::set_global_default(QueryLog)
            .expect("no other global tracing subscriber in this test binary");
    });
    EXECUTED.set(Some(Vec::new()));
    let result = f();
    let queries = EXECUTED.take().expect("capture is active");
    (result, queries)
}

/// Asserts that a cold check of one buffer runs the front end exactly once.
fn assert_one_front_end_pass(queries: &[String]) {
    for query in [
        "parse_virtual_file",
        "analyze_virtual_file",
        "check_virtual_file",
    ] {
        assert_eq!(
            queries.iter().filter(|q| *q == query).count(),
            1,
            "{query} must run once per changed buffer: {queries:?}"
        );
    }
}

#[test]
fn mcp_stdio_handshake_lists_tools_and_serves_embedded_compact_spec() {
    let input = [
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "test-agent", "version": "1.0" }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list",
            "params": {}
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "resources/list",
            "params": {}
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "resources/read",
            "params": { "uri": COMPACT_SPEC_URI }
        }),
    ]
    .iter()
    .map(|v| serde_json::to_string(v).unwrap())
    .collect::<Vec<_>>()
    .join("\n")
        + "\n";

    let mut server = McpServer::new();
    let mut output = Vec::new();
    server
        .serve_stdio(Cursor::new(input.as_bytes()), &mut output)
        .unwrap();

    let lines: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();

    // Notification produces no response -> exactly 4 responses for IDs 1..=4
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "avocet-mcp");

    let tools = lines[1]["result"]["tools"].as_array().unwrap();
    let tool_names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        tool_names,
        vec![
            "avocet_check",
            "avocet_apply_patch",
            "avocet_query_symbol",
            "avocet_run_tests",
            "avocet_slice_context",
            "avocet_profile_hal",
        ]
    );

    let resources = lines[2]["result"]["resources"].as_array().unwrap();
    assert_eq!(resources[0]["uri"], COMPACT_SPEC_URI);

    let spec_text = lines[3]["result"]["contents"][0]["text"].as_str().unwrap();
    assert_eq!(spec_text, COMPACT_SPEC);
    assert!(spec_text.contains("Avocet Language Compact Specification"));
}

#[test]
fn branch_type_patch_casts_the_tail_and_preserves_the_block() {
    let mut server = McpServer::new();
    let file = "branch_cast.avo";
    let source = r#"fn choose(use_rate: bool, rate: f64, count: i64) -> f64 {
    return if use_rate {
        rate
    } else {
        let fallback = count + 1
        fallback
    }
}

test "keeps both branch values" {
    assert choose(true, 1.5, 3) == 1.5
    assert choose(false, 1.5, 3) == 4.0
}
"#;
    let check = server
        .tool_check(json!({"files": [{"path":file, "content":source}]}))
        .unwrap();
    let diagnostics = check["diagnostics"].as_array().unwrap();
    let mismatch = diagnostics
        .iter()
        .find(|diag| diag["code"] == "E4001")
        .unwrap();
    let patch = &mismatch["patches"][0];
    assert_eq!(patch["edits"][0]["replacement"], "f64(fallback)");
    let id = format!(
        "{}:{}",
        mismatch["id"].as_str().unwrap(),
        patch["patch_id"].as_str().unwrap()
    );
    let response = server
        .tool_apply_patch(json!({"file":file, "patch_id":id, "run_tests":true}))
        .unwrap();
    assert_eq!(response["check"]["status"], "ok", "{response}");
    assert_eq!(response["tests"]["passed"], 1, "{response}");
}

/// GEN-4: MCP reports an uninferred type parameter by name with the patch `check` gives, and
/// accepts the call once the expected type binds it.
#[test]
fn uninferred_type_parameters_carry_an_explicit_type_argument_patch() {
    let mut server = McpServer::new();
    let file = "infer.avo";
    let decls = "enum Node<M> {\n    Text(str)\n}\n\nenum Msg {\n    Inc\n}\n\nfn text<M>(s: str) -> Node<M> {\n    return Node.Text(s)\n}\n\n";
    let check = server
        .tool_check(json!({
            "files": [{"path": file, "content": format!("{decls}fn main() {{\n    let a = text(\"x\")\n}}\n")}],
            "include_patches": true
        }))
        .unwrap();
    let diag = &check["diagnostics"][0];
    assert_eq!(diag["code"], "E4001", "{check}");
    assert_eq!(
        diag["message"],
        "Cannot infer type parameter 'M' of 'text' from the arguments or the expected type."
    );
    let patch = &diag["patches"][0];
    assert_eq!(patch["strategy"], "explicit_type_arguments", "{check}");
    assert_eq!(patch["edits"][0]["replacement"], "text<M>", "{check}");

    let check = server
        .tool_check(json!({
            "files": [{"path": file, "content": format!("{decls}fn main() {{\n    let a: Node<Msg> = text(\"x\")\n}}\n")}]
        }))
        .unwrap();
    assert_eq!(check["status"], "ok", "{check}");
}

#[test]
fn self_healing_loop_completes_within_2_iterations_with_one_front_end_pass_per_edit() {
    let mut server = McpServer::new();

    // Code with 2 distinct mistakes: forbidden semicolon (E1010) + immutable variable (E2042)
    let broken_src = r#"pub fn withdraw(balance: mut i64, amount: i64) -> i64
    requires amount > 0
    requires balance >= amount
    ensures  balance == old(balance) - amount
    ensures  result == balance
{
    balance -= amount;
    return balance
}

test "withdraw updates balance" {
    let b = 1000
    assert withdraw(b, 400) == 600
    assert b == 600
}
"#;

    // Iteration 1: avocet_check detects E1010 (semicolon) in one front-end pass. The bound is
    // the queries the check executes, not wall-clock time, which the scheduler can stretch.
    let (check_resp, queries) = executed_queries(|| {
        server.handle_request(&json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "avocet_check",
                "arguments": {
                    "files": [{ "path": "virtual/bank.avo", "content": broken_src }],
                    "include_patches": true
                }
            }
        }))
    });
    let check_resp = check_resp.unwrap();
    assert_one_front_end_pass(&queries);

    let check_payload = extract_tool_json(&check_resp);
    assert_eq!(validate_v1_schema(&check_payload), Ok(()));
    assert_eq!(check_payload["status"], "error");
    assert_eq!(check_payload["diagnostics"][0]["code"], "E1010");
    assert_eq!(
        check_payload["diagnostics"][0]["patches"][0]["safe_auto_apply"],
        true
    );

    // Apply patch 1 (`p1` removes `;`) -> re-check automatically reveals E2042
    let (patch1_resp, queries) = executed_queries(|| {
        server.handle_request(&json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "avocet_apply_patch",
                "arguments": {
                    "file": "virtual/bank.avo",
                    "patch_id": "p1",
                    "run_tests": false
                }
            }
        }))
    });
    let patch1_resp = patch1_resp.unwrap();
    assert_one_front_end_pass(&queries);
    let patch1_payload = extract_tool_json(&patch1_resp);
    assert_eq!(patch1_payload["applied"], true);
    assert_eq!(patch1_payload["check"]["status"], "error");
    assert_eq!(patch1_payload["check"]["diagnostics"][0]["code"], "E2042");
    assert_eq!(
        patch1_payload["check"]["diagnostics"][0]["patches"][0]["safe_auto_apply"],
        true
    );

    // Iteration 2: Apply patch 2 (`p1` adds `mut ` to `let b = 1000`) with `run_tests: true`
    let patch2_resp = server
        .handle_request(&json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "avocet_apply_patch",
                "arguments": {
                    "file": "virtual/bank.avo",
                    "patch_id": "p1",
                    "run_tests": true
                }
            }
        }))
        .unwrap();
    let patch2_payload = extract_tool_json(&patch2_resp);
    assert_eq!(patch2_payload["applied"], true);
    assert_eq!(patch2_payload["check"]["status"], "ok");
    assert_eq!(patch2_payload["tests"]["status"], "ok");
    assert_eq!(patch2_payload["tests"]["passed"], 1);
    assert_eq!(patch2_payload["tests"]["failed"], 0);

    // Explicitly verify avocet_run_tests against the healed virtual buffer
    let run_resp = server
        .handle_request(&json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "avocet_run_tests",
                "arguments": {
                    "target_files": ["virtual/bank.avo"]
                }
            }
        }))
        .unwrap();
    let run_payload = extract_tool_json(&run_resp);
    assert_eq!(run_payload["status"], "ok");
    assert_eq!(run_payload["summary"]["passed"], 1);
    assert_eq!(run_payload["summary"]["failed"], 0);
}

#[test]
fn repeat_error_triggers_escalation_guardrail_from_the_salsa_cache() {
    let mut server = McpServer::new();
    let alias_src = r#"pub fn transfer(from: mut i64, to: mut i64, amount: i64) -> i64
    requires amount > 0
{
    from -= amount
    to += amount
    return to
}

fn demo() {
    let mut acc = 1000
    let _r = transfer(acc, acc, 300)
}
"#;

    // 1st check: E2041 without escalation
    let (first, queries) = executed_queries(|| {
        server.tool_check(json!({
            "files": [{ "path": "src/bank.avo", "content": alias_src }],
            "include_patches": true
        }))
    });
    let first = first.unwrap();
    assert_one_front_end_pass(&queries);
    assert_eq!(first["diagnostics"][0]["code"], "E2041");
    assert!(first.get("escalation_recommended").is_none());

    // 2nd identical check: salsa reuses every memo (no query executes) and the escalation
    // guardrail still fires on the repeated diagnostic.
    let (second, queries) = executed_queries(|| {
        server.tool_check(json!({
            "files": [{ "path": "src/bank.avo", "content": alias_src }],
            "include_patches": true
        }))
    });
    let second = second.unwrap();
    assert!(
        queries.is_empty(),
        "an unchanged buffer must be served from the salsa cache, executed {queries:?}"
    );
    assert_eq!(second["escalation_recommended"], true);
}

#[test]
fn forbidden_syntax_safe_auto_apply_patches_round_trip_to_clean_code() {
    let mut server = McpServer::new();
    let src = r#"pub fn check_all(a: bool, b: bool, c: bool, x: &mut i64) -> bool {
    let opt: str? = null;
    if a && !b || c {
        x += 1;
        return true;
    }
    return false
}

test "healed forbidden syntax runs natively" {
    let mut n = 10
    assert check_all(true, false, false, n)
    assert n == 11
}
"#;

    let mut current = src.to_string();
    // Apply every safe_auto_apply patch sequentially until 0 diagnostics remain.
    for step in 0..12 {
        let report = server
            .tool_check(json!({
                "files": [{ "path": "virtual/forbidden_roundtrip.avo", "content": current }],
                "include_patches": true
            }))
            .unwrap();
        assert_eq!(validate_v1_schema(&report), Ok(()));
        if report["status"] == "ok" {
            break;
        }
        let diag = &report["diagnostics"][0];
        assert!(
            diag["code"].as_str().unwrap().starts_with("E1"),
            "step {step}: expected E1xxx forbidden syntax diagnostic, got {diag}"
        );
        let patch = &diag["patches"][0];
        assert_eq!(
            patch["safe_auto_apply"], true,
            "step {step}: expected safe_auto_apply patch on {diag}"
        );
        let applied = server
            .tool_apply_patch(json!({
                "file": "virtual/forbidden_roundtrip.avo",
                "patch_id": format!("{}:{}", diag["id"].as_str().unwrap(), patch["patch_id"].as_str().unwrap()),
                "run_tests": false
            }))
            .unwrap();
        assert_eq!(applied["applied"], true);
        current = applied["content"].as_str().unwrap().to_string();
    }

    // Final check + native Cranelift JIT test must pass!
    let final_run = server
        .tool_run_tests(json!({
            "target_files": ["virtual/forbidden_roundtrip.avo"]
        }))
        .unwrap();
    assert_eq!(
        final_run["status"], "ok",
        "final code:\n{current}\nrun: {final_run}"
    );
    assert_eq!(final_run["summary"]["passed"], 1);
    assert_eq!(final_run["summary"]["failed"], 0);
}

#[test]
fn e4001_type_conversion_and_result_patches_self_heal_via_mcp() {
    let mut server = McpServer::new();
    let src = r#"pub fn compute(n: i64, res: Result<i64, str>) -> Result<f64, str> {
    let v: i64 = res
    let f: f64 = n
    return f + f64(v)
}
"#;

    let mut current = src.to_string();
    for step in 0..6 {
        let report = server
            .tool_check(json!({
                "files": [{ "path": "virtual/type_heal.avo", "content": current }],
                "include_patches": true
            }))
            .unwrap();
        assert_eq!(validate_v1_schema(&report), Ok(()));
        if report["status"] == "ok" {
            break;
        }
        let diag = &report["diagnostics"][0];
        assert_eq!(
            diag["code"], "E4001",
            "step {step}: expected E4001, got {diag}"
        );
        let patch = &diag["patches"][0];
        assert_eq!(
            patch["safe_auto_apply"], true,
            "step {step}: expected safe_auto_apply patch on {diag}"
        );
        let applied = server
            .tool_apply_patch(json!({
                "file": "virtual/type_heal.avo",
                "patch_id": format!("{}:{}", diag["id"].as_str().unwrap(), patch["patch_id"].as_str().unwrap()),
                "run_tests": false
            }))
            .unwrap();
        assert_eq!(applied["applied"], true);
        current = applied["content"].as_str().unwrap().to_string();
    }

    let final_check = server
        .tool_check(json!({
            "files": [{ "path": "virtual/type_heal.avo", "content": current }],
            "include_patches": true
        }))
        .unwrap();
    assert_eq!(
        final_check["status"], "ok",
        "expected healed code to pass with 0 errors:\n{current}\nreport: {final_check}"
    );
    assert!(
        current.contains("res?"),
        "expected '?' patch in:\n{current}"
    );
    assert!(
        current.contains("f64(n)"),
        "expected 'f64(n)' patch in:\n{current}"
    );
    assert!(
        current.contains("Ok(f + f64(v))"),
        "expected 'Ok(...)' patch in:\n{current}"
    );
}

#[test]
fn e4012_non_exhaustive_match_safe_auto_apply_self_heals_via_mcp() {
    let mut server = McpServer::new();
    let src = r#"pub enum Unit {
    Celsius
    Fahrenheit
    Kelvin
}

pub enum ConfigError {
    NotFound(str)
    ParseFailed(str)
    InvalidPort(i32)
}

pub fn unit_offset(u: Unit) -> f64 {
    return match u {
        Unit.Celsius => 0.0
        Unit.Fahrenheit => 32.0
    }
}

pub fn handle_cfg(res: Result<i64, ConfigError>) -> i64 {
    return match res {
        Ok(v) => v
        Err(ConfigError.NotFound(_)) => -1
    }
}
"#;

    let mut current = src.to_string();
    for step in 0..4 {
        let report = server
            .tool_check(json!({
                "files": [{ "path": "virtual/match_heal.avo", "content": current }],
                "include_patches": true
            }))
            .unwrap();
        assert_eq!(validate_v1_schema(&report), Ok(()));
        if report["status"] == "ok" {
            break;
        }
        let diag = &report["diagnostics"][0];
        assert_eq!(
            diag["code"], "E4012",
            "step {step}: expected E4012, got {diag}"
        );
        let patch = &diag["patches"][0];
        assert_eq!(
            patch["strategy"], "insert_missing_match_arms",
            "step {step}: expected insert_missing_match_arms patch"
        );
        assert_eq!(
            patch["safe_auto_apply"], true,
            "step {step}: expected safe_auto_apply patch on {diag}"
        );
        let applied = server
            .tool_apply_patch(json!({
                "file": "virtual/match_heal.avo",
                "patch_id": format!("{}:{}", diag["id"].as_str().unwrap(), patch["patch_id"].as_str().unwrap()),
                "run_tests": false
            }))
            .unwrap();
        assert_eq!(applied["applied"], true);
        current = applied["content"].as_str().unwrap().to_string();
    }

    let final_check = server
        .tool_check(json!({
            "files": [{ "path": "virtual/match_heal.avo", "content": current }],
            "include_patches": true
        }))
        .unwrap();
    assert_eq!(
        final_check["status"], "ok",
        "expected healed match code to pass with 0 errors:\n{current}\nreport: {final_check}"
    );
    assert!(
        current.contains("Unit.Kelvin => 0.0"),
        "expected inserted Unit.Kelvin arm in:\n{current}"
    );
    assert!(
        current.contains("Err(ConfigError.ParseFailed(_)) => 0"),
        "expected inserted ConfigError.ParseFailed arm in:\n{current}"
    );
    assert!(
        current.contains("Err(ConfigError.InvalidPort(_)) => 0"),
        "expected inserted ConfigError.InvalidPort arm in:\n{current}"
    );
}

#[test]
fn private_types_in_public_signatures_carry_both_visibility_patches() {
    let mut server = McpServer::new();
    let mut check = |content: &str| {
        server
            .tool_check(json!({
                "files": [{"path": "api.avo", "content": content}],
                "include_patches": true
            }))
            .unwrap()
    };
    let report = check("struct P { n: i64 }\npub fn get(p: P) -> i64 { return p.n }\n");
    assert_eq!(
        report["diagnostics"].as_array().unwrap().len(),
        1,
        "{report}"
    );
    let diag = &report["diagnostics"][0];
    assert_eq!(diag["code"], "E4028", "{report}");
    assert_eq!(diag["patches"][0]["strategy"], "add_pub_modifier");
    assert_eq!(diag["patches"][1]["strategy"], "remove_pub_modifier");
    let report = check("pub struct P { n: i64 }\npub fn get(p: P) -> i64 { return p.n }\n");
    assert_eq!(report["status"], "ok", "{report}");
}

#[test]
fn cyclic_import_edit_does_not_recheck_unrelated_module() {
    let mut server = McpServer::new();
    let unrelated = "pub fn double(x: i64) -> i64 { return x * 2 }\n";
    let a_clean = "pub fn fa(n: i64) -> i64 { return n + 1 }\n";
    let a_cyclic = "use b\npub fn fa(n: i64) -> i64 { return b.fb(n) }\n";
    let b_src = "use a\npub fn fb(n: i64) -> i64 { return a.fa(n) }\n";

    let initial = server
        .tool_check(json!({ "files": [
            { "path": "unrelated.avo", "content": unrelated },
            { "path": "a.avo", "content": a_clean },
            { "path": "b.avo", "content": b_src },
        ], "include_patches": false }))
        .unwrap();
    assert_eq!(initial["status"], "ok", "{initial:#}");

    // Introduce a cycle between `a.avo` and `b.avo`, then re-check `unrelated.avo`.
    let cyclic = server
        .tool_check(json!({ "files": [
            { "path": "a.avo", "content": a_cyclic },
        ], "include_patches": false }))
        .unwrap();
    assert_eq!(cyclic["status"], "error", "{cyclic:#}");
    assert_eq!(cyclic["diagnostics"][0]["code"], "E4002", "{cyclic:#}");

    let (unrelated_after_cycle, queries_after_cycle) = executed_queries(|| {
        server
            .tool_check(json!({ "files": [
                { "path": "unrelated.avo", "content": unrelated },
            ], "include_patches": false }))
            .unwrap()
    });
    assert_eq!(unrelated_after_cycle["status"], "ok");
    assert!(
        queries_after_cycle.is_empty(),
        "unrelated module must stay cached when another pair forms a cycle: {queries_after_cycle:?}"
    );

    // Break the cycle and verify `unrelated.avo` still stays cached.
    let healed = server
        .tool_check(json!({ "files": [
            { "path": "a.avo", "content": a_clean },
            { "path": "b.avo", "content": b_src },
        ], "include_patches": false }))
        .unwrap();
    assert_eq!(healed["status"], "ok", "{healed:#}");

    let (unrelated_after_fix, queries_after_fix) = executed_queries(|| {
        server
            .tool_check(json!({ "files": [
                { "path": "unrelated.avo", "content": unrelated },
            ], "include_patches": false }))
            .unwrap()
    });
    assert_eq!(unrelated_after_fix["status"], "ok");
    assert!(
        queries_after_fix.is_empty(),
        "unrelated module must stay cached when another pair breaks a cycle: {queries_after_fix:?}"
    );
}
