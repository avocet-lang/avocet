//! The declarations of `stdlib/std` in programs, commands and tools (RFC-0026).

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use avocet_hir::stdlib::catalog;
use serde_json::{Value, json};
use support::backends;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("avocet_std_{name}_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, file: &str, text: &str) -> PathBuf {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn avocet(args: &[&str], path: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(args)
        .arg(path)
        .output()
        .unwrap()
}

/// A struct that the runtime builds has the layout of one that the program builds, so both can
/// be compared, copied, stored and released together.
#[test]
fn runtime_and_program_build_the_same_records() {
    let source = r#"
use std.json
use std.url

struct Link {
    name: str
    target: url.Url
}

fn parsed(text: str) -> url.Url {
    return url.parse(text) ?? url.Url {
        scheme: "none", host: none, port: none, path: "", query: none, fragment: none,
    }
}

fn show(u: url.Url) -> str {
    return "{u.scheme}|{u.host ?? "-"}|{u.port ?? 0}|{u.path}|{u.query ?? "-"}|{u.fragment ?? "-"}"
}

pub fn main() {
    let made = url.Url {
        scheme: "http", host: "a.org", port: 8080, path: "/x", query: "q=1", fragment: none,
    }
    let read = parsed("http://a.org:8080/x?q=1")
    println(show(read))
    println("{show(made) == show(read)}")

    // Copies in containers stay independent.
    let mut links = [Link { name: "one", target: read }, Link { name: "two", target: made }]
    let before = links
    links[0].target.path = "/y"
    links[1].target = parsed("bad url")
    for link in links {
        println("{link.name} {show(link.target)}")
    }
    println("{before[0].target.path} {before[1].target.scheme}")

    let mut by_name: {str: url.Url} = {"a": read}
    by_name["b"] = parsed("https://b.org/#top")
    println(show(by_name["b"]))
    println("{by_name.get("c") == none}")

    let wrong: Result<Link, json.JsonError> = Err(json.JsonError { msg: "made", line: 1, column: 2 })
    match wrong {
        Ok(_) => println("ok"),
        Err(e) => println("{e.msg} {e.line} {e.column}"),
    }
}
"#;
    backends::check(
        "records",
        source,
        "http|a.org|8080|/x|q=1|-\ntrue\none http|a.org|8080|/y|q=1|-\n\
         two none|-|0||-|-\n/x http\nhttps|b.org|0|/|-|top\ntrue\nmade 1 2\n",
        None,
        true,
    );

    let source = r#"
use std.json

pub fn main() {
    let mut problems = [json.JsonError { msg: "made", line: 1, column: 2 }]
    match json.decode<[i64]>("[1,") {
        Ok(_) => println("ok"),
        Err(e) => problems.push(e),
    }
    let copy = problems
    problems[0].line = 5
    println("{problems.len} {copy[0].line} {copy[1].msg.len > 0} {copy[1].line} {problems[0].line}")
}
"#;
    backends::check("json_error", source, "2 1 true 1 5\n", None, false);
}

/// The elements of `[u8]` are bytes for the program and for the implementation of `std.fs`.
#[test]
fn byte_lists_cross_the_library_unchanged() {
    let dir = TempDir::new("bytes");
    let source = r#"
use std.fs

pub fn main() {
    let mut made: [u8] = []
    for i in 0..300 {
        made.push(u8(i % 256))
    }
    println("{fs.write_bytes("bytes.bin", made) == Ok(())}")
    match fs.read_bytes("bytes.bin") {
        Ok(read) => {
            let mut more = read
            more.push(7)
            println("{read == made} {read.len} {more.len} {read[255]} {more[300]}")
        }
        Err(problem) => println(problem),
    }
}
"#;
    let file = dir.write("main.avo", source);
    let expected = "true\ntrue 300 301 255 7\n";
    let bytes: Vec<u8> = (0..300).map(|i| (i % 256) as u8).collect();
    let judge = |backend: &str, output: Output| {
        let text = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
        assert_eq!(text, expected, "{backend}: {output:?}");
        assert_eq!(
            fs::read(dir.0.join("bytes.bin")).unwrap(),
            bytes,
            "{backend}"
        );
        fs::remove_file(dir.0.join("bytes.bin")).unwrap();
    };
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_avocet"))
            .args(args)
            .arg(&file)
            .current_dir(&dir.0)
            .output()
            .unwrap()
    };
    judge("JIT", run(&["run"]));
    let release = run(&["run", "--release"]);
    if !String::from_utf8_lossy(&release.stderr).contains("LLVM compiler unavailable") {
        judge("Release", release);
    }
    let built = run(&["build", "--target=wasm32-wasip2", "-o", "main.wasm"]);
    assert!(built.status.success(), "{built:?}");
    let wasm = Command::new("wasmtime")
        .args(["run", "-C", "cache=n", "--dir", ".", "main.component.wasm"])
        .current_dir(&dir.0)
        .output();
    match wasm {
        Ok(output) => judge("WASM", output),
        Err(error) => support::missing_dependency(&format!("wasmtime: {error}")),
    }
}

/// `cargo xtask std verify-bindings` finds the runtime functions of each target in tables. Code
/// that the compiler generates has no table, so this compiles one call of each such function.
#[test]
fn generated_functions_support_the_declared_targets() {
    use avocet_hir::stdlib::bindings::{Api, BINDINGS, Implementation};

    let calls = [
        ("std.http.get_json", "await http.get_json<i64>(\"u\")"),
        ("std.io.print", "io.print(\"x\")"),
        ("std.io.println", "io.println(\"x\")"),
        ("std.json.encode", "json.encode(1)"),
        ("std.json.decode", "json.decode<i64>(\"1\")"),
        ("std.math.sqrt", "math.sqrt(2.0)"),
        ("std.par.map", "par.map([1.0], |x| x + 1.0)"),
        ("std.par.zip_map", "par.zip_map([1.0], [2.0], |x, y| x + y)"),
        ("std.par.reduce", "par.reduce([1.0], 0.0, |a, x| a + x)"),
        ("std.time.sec", "time.sec(1)"),
        ("std.time.ms", "time.ms(1)"),
        ("std.time.us", "time.us(1)"),
        ("std.time.ns", "time.ns(1)"),
        ("std.time.secs_f64", "time.secs_f64(1.0)"),
    ];
    let dir = TempDir::new("targets");
    let generated = BINDINGS
        .iter()
        .filter(|b| b.api == Api::Function && b.native == Implementation::Intrinsic);
    for binding in generated {
        let (_, call) = calls
            .iter()
            .find(|(name, _)| *name == binding.name)
            .unwrap_or_else(|| panic!("no call of {}", binding.name));
        let module = binding.name.rsplit_once('.').unwrap().0;
        let main = if call.starts_with("await") {
            "pub async fn main()"
        } else {
            "pub fn main()"
        };
        let file = dir.write(
            "main.avo",
            &format!("use {module}\n\n{main} {{\n    let _value = {call}\n}}\n"),
        );
        for (target, supported) in [(None, true), (Some("wasm32-wasip2"), binding.wasi)] {
            let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
            command.arg("check");
            if let Some(target) = target {
                command.args(["--target", target]);
            }
            let output = command.arg(&file).output().unwrap();
            assert_eq!(
                output.status.success(),
                supported,
                "{} for {target:?}: {output:?}",
                binding.name
            );
        }
    }
}

/// Properties of built-in types, and the operations that the declarations do not take away.
#[test]
fn built_in_types_keep_their_operations() {
    let source = r#"
use std.arena
use std.time

struct Slot {
    id: Id<str>
    wait: time.Duration
}

pub fn main() {
    let mut names = Pool.new<str>()
    let a = names.insert("a")
    let b = names.insert("b")
    println("{names.len} {names.len()} {a.index} {b.index} {a.generation == b.generation}")
    println("{a == a} {a == b}")
    let slots = [Slot { id: a, wait: time.ms(5) }, Slot { id: b, wait: time.sec(1) }]
    let mut copy = slots
    copy[0].wait = copy[1].wait
    println("{slots[0].wait == time.ms(5)} {copy[0].wait > slots[0].wait}")
    println("{names.get(slots[1].id) ?? "gone"}")
    let _old = names.remove(a)
    let c = names.insert("c")
    println("{c.index == a.index} {c.generation == a.generation} {names.contains(a)}")
}
"#;
    backends::check(
        "builtin_types",
        source,
        "2 2 0 1 true\ntrue false\ntrue true\nb\ntrue false false\n",
        None,
        true,
    );
}

#[test]
fn check_and_build_reject_the_same_programs() {
    let dir = TempDir::new("rejected");
    for (code, source) in [
        // Not declared.
        (
            "E4002",
            "use std.par\n\npub fn main() {\n    println(\"{par.no_such_fn([1])}\")\n}\n",
        ),
        (
            "E4002",
            "use std.json\n\npub fn main() {\n    println(json.stringify(1))\n}\n",
        ),
        // Values of a built-in type come from the library and do not change by field.
        (
            "E4037",
            "use std.arena\n\npub fn main() {\n    let id = Id<i64> { index: 0, generation: 0 }\n    println(\"{id.index}\")\n}\n",
        ),
        (
            "E4037",
            "use std.arena\n\npub fn main() {\n    let mut p = Pool.new<i64>()\n    p.len = 3\n}\n",
        ),
        (
            "E4037",
            "use std.time\n\npub fn main() {\n    match time.now() {\n        time.Instant { nanos } => println(\"x\"),\n        _ => println(\"y\"),\n    }\n}\n",
        ),
        (
            "E4008",
            "use std.net\n\nfn f(s: net.Stream) -> i64 {\n    return s.fd\n}\n\npub fn main() {}\n",
        ),
        // Only the library declares built-in types.
        ("E4036", "pub extern struct Handle {}\n\npub fn main() {}\n"),
    ] {
        let file = dir.write("main.avo", source);
        for command in ["check", "build"] {
            let output = avocet(&[command, "--error-format=ai-json"], &file);
            let report: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(!output.status.success(), "{command}: {source}");
            assert_eq!(
                report["diagnostics"][0]["code"], code,
                "{command} {source}{report}"
            );
        }
    }
}

/// Neither files beside the program nor a package can replace a module of the library.
#[test]
fn programs_cannot_replace_the_library() {
    let dir = TempDir::new("shadow");
    let fake = "pub fn join(a: str, b: str) -> str {\n    return \"fake\"\n}\n\npub fn extra() -> i64 {\n    return 1\n}\n";
    for place in ["std/path.avo", "stdlib/std/path.avo", "path.avo"] {
        dir.write(place, fake);
    }
    let main = dir.write(
        "main.avo",
        "use std.path\n\npub fn main() {\n    println(path.join(\"a\", \"b\").replace(\"\\\\\", \"/\"))\n}\n",
    );
    let output = avocet(&["run"], &main);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "a/b",
        "{output:?}"
    );
    let main = dir.write(
        "main.avo",
        "use std.path\n\npub fn main() {\n    println(\"{path.extra()}\")\n}\n",
    );
    let output = avocet(&["check", "--error-format=ai-json"], &main);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["diagnostics"][0]["code"], "E4002", "{report}");

    // A file that looks like the library gets no access to implementations.
    let extern_fn = dir.write(
        "std/fs.avo",
        "extern fn read_text(path: str) -> Result<str, str>\n\npub fn main() {\n    println(read_text(\"x\") ?? \"none\")\n}\n",
    );
    let output = avocet(&["check", "--error-format=ai-json"], &extern_fn);
    assert!(!output.status.success(), "{output:?}");

    dir.write(
        "package/Avocet.toml",
        "[package]\nname = \"std\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    );
    dir.write("package/src/main.avo", "pub fn main() {}\n");
    let output = avocet(
        &["check", "--manifest-path"],
        &dir.0.join("package/Avocet.toml"),
    );
    let text = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        !output.status.success() && text.contains("'std' is reserved for the standard library"),
        "{output:?}"
    );
}

fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `avocet doc --stdlib`, the MCP server and the LSP show each function with its declaration.
#[test]
fn tools_show_the_declared_signatures() {
    let dir = TempDir::new("tools");
    let output = avocet(&["doc", "--stdlib", "-o"], &dir.0);
    assert!(output.status.success(), "{output:?}");
    let docs = squeeze(&fs::read_to_string(dir.0.join("llms.txt")).unwrap());

    let functions: Vec<_> = catalog()
        .modules()
        .iter()
        .flat_map(|m| &m.functions)
        .collect();
    let mut problems = Vec::new();
    let mut mcp = avocet_mcp::McpServer::new();
    let mut lsp = avocet_lsp::LspServer::new();
    let mut lines = String::new();
    for f in &functions {
        let name = f.qualified_name();
        let signature = squeeze(&f.signature);
        if f.is_pub != docs.contains(&format!("### `{name}`")) {
            problems.push(format!("doc: {name}"));
        }
        if f.is_pub && !docs.contains(&signature) {
            problems.push(format!("doc: no '{signature}'"));
        }
        let response = mcp
            .handle_request(&json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "avocet_query_symbol", "arguments": { "query": name } },
            }))
            .expect("a response");
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        let found: Value = serde_json::from_str(text).unwrap_or_default();
        if f.is_pub != squeeze(&found.to_string()).contains(&signature) {
            problems.push(format!("mcp: {name}: {found}"));
        }
        lines.push_str(&format!("    {name}()\n"));
    }
    let uri = "file:///tools/main.avo";
    lsp.handle_message(&json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": { "textDocument": {
            "uri": uri, "languageId": "avocet", "version": 1,
            "text": format!("fn all() {{\n{lines}}}\n"),
        } },
    }));
    for (line, f) in functions.iter().enumerate() {
        let name = f.qualified_name();
        let response = lsp.handle_message(&json!({
            "jsonrpc": "2.0", "id": 2, "method": "textDocument/hover",
            "params": {
                "textDocument": { "uri": uri },
                "position": { "line": line + 1, "character": 4 + name.len() - 1 },
            },
        }));
        let text = response[0]["result"]["contents"]["value"]
            .as_str()
            .unwrap_or_default();
        if f.is_pub != squeeze(text).contains(&squeeze(&f.signature)) {
            problems.push(format!("lsp: {name}: {text}"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
