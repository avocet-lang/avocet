//! RFC-0015: `avocet check`, the MCP tool `avocet_check` and the language server report the same
//! diagnostics for the same project.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use avocet_lsp::LspServer;
use avocet_mcp::McpServer;
use serde_json::{Value, json};

/// A project directory. Every file is below `src`, and the last file is the entry.
struct Fixture {
    root: PathBuf,
    entry: String,
    files: Vec<(String, String)>,
}

impl Fixture {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let root =
            std::env::temp_dir().join(format!("avocet_parity_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let root_text = root.to_string_lossy().replace('\\', "/");
        let mut sources = Vec::new();
        for (path, text) in files {
            let path = format!("{root_text}/{path}");
            fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            if path.ends_with(".avo") {
                sources.push((path, (*text).to_string()));
            }
        }
        let entry = sources.last().unwrap().0.clone();
        Self {
            root,
            entry,
            files: sources,
        }
    }

    fn manifest(&self) -> Option<PathBuf> {
        let manifest = self.root.join("Avocet.toml");
        manifest.is_file().then_some(manifest)
    }

    fn cli(&self) -> Vec<Value> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
        command.args(["check", "--error-format", "ai-json"]);
        match self.manifest() {
            Some(manifest) => command.arg("--manifest-path").arg(manifest),
            None => command.arg(&self.entry),
        };
        let output = command.output().unwrap();
        let report: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            let stderr = String::from_utf8_lossy(&output.stderr);
            panic!("{error}: {stderr}")
        });
        diagnostics(&report)
    }

    fn mcp(&self, server: &mut McpServer) -> Vec<Value> {
        let files: Vec<_> = self
            .files
            .iter()
            .map(|(path, text)| json!({ "path": path, "content": text }))
            .collect();
        let report = server
            .tool_check(json!({ "files": files, "include_patches": true }))
            .unwrap();
        diagnostics(&report)
    }

    /// `code`, `message`, file and start position of each diagnostic that the language server
    /// publishes for the open files. One placed at an import has its location as related
    /// information.
    fn lsp(&self) -> Vec<Location> {
        let mut server = LspServer::new();
        let mut out = Vec::new();
        for (path, text) in &self.files {
            let slash = if path.starts_with('/') { "" } else { "/" };
            let uri = format!("file://{slash}{path}");
            let messages = server.handle_message(&json!({
                "method": "textDocument/didOpen",
                "params": { "textDocument": { "uri": uri, "text": text } }
            }));
            let published = messages
                .iter()
                .find(|m| {
                    m["method"] == "textDocument/publishDiagnostics" && m["params"]["uri"] == uri
                })
                .unwrap_or_else(|| panic!("no diagnostics for {uri}: {messages:?}"));
            for d in published["params"]["diagnostics"].as_array().unwrap() {
                let related = &d["relatedInformation"][0]["location"];
                let line = d["range"]["start"]["line"].as_u64().unwrap();
                let line = text.lines().nth(usize::try_from(line).unwrap());
                let elsewhere = line.is_some_and(|line| line.starts_with("use "));
                let range = if elsewhere {
                    &related["range"]
                } else {
                    &d["range"]
                };
                let place = if elsewhere {
                    related["uri"].as_str().unwrap()
                } else {
                    &uri
                };
                out.push((
                    d["code"].as_str().unwrap().to_string(),
                    d["message"].as_str().unwrap().to_string(),
                    file_name(place),
                    range["start"]["line"].as_u64().unwrap() + 1,
                    range["start"]["character"].as_u64().unwrap() + 1,
                ));
            }
        }
        out.sort();
        out
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

type Location = (String, String, String, u64, u64);

fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap().to_string()
}

/// The diagnostics of a report without their place in it (`id`), with file names in place of
/// paths, and with every fraction as the `f32` it is in the compiler: the tools spell the same
/// path and the same number in different ways.
fn diagnostics(report: &Value) -> Vec<Value> {
    fn normalize(value: &mut Value) {
        match value {
            Value::Array(items) => items.iter_mut().for_each(normalize),
            Value::Object(fields) => {
                for (key, value) in fields {
                    match value {
                        Value::String(path) if key == "file" => *path = file_name(path),
                        Value::Number(number) if number.is_f64() => {
                            let number = number.to_string().parse::<f32>().unwrap();
                            *value = Value::String(number.to_string());
                        }
                        _ => normalize(value),
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = report["diagnostics"].as_array().unwrap().clone();
    for diagnostic in &mut out {
        diagnostic.as_object_mut().unwrap().remove("id");
        normalize(diagnostic);
    }
    out.sort_by_key(ToString::to_string);
    out
}

fn locations(diagnostics: &[Value]) -> Vec<Location> {
    let mut out: Vec<_> = diagnostics
        .iter()
        .map(|d| {
            let span = &d["spans"][0];
            (
                d["code"].as_str().unwrap().to_string(),
                d["message"].as_str().unwrap().to_string(),
                span["file"].as_str().unwrap().to_string(),
                span["line"].as_u64().unwrap(),
                span["col_start"].as_u64().unwrap(),
            )
        })
        .collect();
    out.sort();
    out
}

/// Checks a project with all three and compares the codes with `expected`, by file.
fn assert_agree(name: &str, files: &[(&str, &str)], expected: &[(&str, &str)]) {
    let fixture = Fixture::new(name, files);
    let cli = fixture.cli();
    let mut found: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (code, _, file, _, _) in locations(&cli) {
        *found.entry((code, file)).or_default() += 1;
    }
    let found: Vec<_> = found
        .keys()
        .map(|(c, f)| (c.as_str(), f.as_str()))
        .collect();
    assert_eq!(found, expected, "{name}: {cli:#?}");

    let mut server = McpServer::new();
    assert_eq!(fixture.mcp(&mut server), cli, "{name}: MCP");
    assert_eq!(fixture.mcp(&mut server), cli, "{name}: MCP, repeated");
    assert_eq!(fixture.lsp(), locations(&cli), "{name}: LSP");
}

const UNSUPPORTED: &str = "    let rows: {i64: fn({u8: i64}) -> ()} = {:}\n    println(rows.len)\n";

const SHAPES: &str = "pub trait Shape {\n    fn area(self) -> i64\n}\npub fn twice<T: Shape>(t: T) -> i64 { return t.area() * 2 }\npub fn id<T>(v: T) -> T { return v }\n";

#[test]
fn generic_functions_of_other_modules_are_supported_alike() {
    assert_agree(
        "generic",
        &[
            ("src/shapes.avo", SHAPES),
            (
                "src/wrap.avo",
                "use shapes\npub fn wrap<T>(v: T) -> T { return shapes.id(v) }\n",
            ),
            (
                "src/main.avo",
                "use shapes\nuse wrap\nstruct Sq { n: i64 }\nimpl shapes.Shape for Sq {\n    fn area(self) -> i64 { return self.n * self.n }\n}\npub fn main() {\n    println(shapes.twice(Sq { n: 3 }))\n    println(wrap.wrap(\"x\"))\n}\n",
            ),
        ],
        &[],
    );
}

#[test]
fn owned_parameters_of_other_modules_are_supported_alike() {
    assert_agree(
        "owned",
        &[
            (
                "src/bag.avo",
                "pub struct Bag {\n    pub xs: [i64]\n}\nimpl Bag {\n    pub fn grow(self) -> Bag {\n        let mut ys = self.xs\n        ys.push(1)\n        return Bag { xs: ys }\n    }\n}\n",
            ),
            (
                "src/main.avo",
                "use bag\npub fn main() {\n    println(bag.Bag { xs: [1] }.grow().xs.len)\n}\n",
            ),
        ],
        &[],
    );
}

#[test]
fn an_error_in_an_instance_has_one_place_in_every_tool() {
    assert_agree(
        "instance",
        &[
            (
                "src/lib_eq.avo",
                "pub fn same<T>(a: T, b: T) -> bool { return a == b }\n",
            ),
            (
                "src/main.avo",
                "use lib_eq\npub fn main() {\n    let f = |x: i64| x + 1\n    println(lib_eq.same(f, f))\n}\n",
            ),
        ],
        &[("E4001", "lib_eq.avo")],
    );
}

#[test]
fn unsupported_bodies_and_their_callers_are_reported_alike() {
    let leaf = format!("pub fn f(n: i64) -> i64 {{\n{UNSUPPORTED}    return n\n}}\n");
    assert_agree(
        "unsupported",
        &[
            ("src/leaf.avo", &leaf),
            (
                "src/left.avo",
                "use leaf\npub fn f(n: i64) -> i64 { return leaf.f(n) }\n",
            ),
            (
                "src/main.avo",
                "use left\nuse leaf\npub fn main() { println(left.f(1) + leaf.f(2)) }\n",
            ),
        ],
        &[
            ("E4017", "leaf.avo"),
            ("E4017", "left.avo"),
            ("E4017", "main.avo"),
        ],
    );
    let lib = format!(
        "{SHAPES}pub fn bad<T: Shape>(t: T) -> i64 {{\n{UNSUPPORTED}    return t.area()\n}}\n"
    );
    assert_agree(
        "unsupported_generic",
        &[
            ("src/shapes.avo", &lib),
            (
                "src/main.avo",
                "use shapes\nstruct Sq { n: i64 }\nimpl shapes.Shape for Sq {\n    fn area(self) -> i64 { return self.n }\n}\npub fn main() {\n    println(shapes.bad(Sq { n: 3 }))\n}\n",
            ),
        ],
        &[("E4017", "main.avo"), ("E4017", "shapes.avo")],
    );
}

#[test]
fn warnings_and_patches_are_reported_alike() {
    let main =
        format!("use lib_old\npub fn main() {{\n    println(lib_old.legacy())\n{UNSUPPORTED}}}\n");
    assert_agree(
        "warning",
        &[
            (
                "src/lib_old.avo",
                "@deprecated(note: \"x\")\npub fn legacy() -> i64 { return 1 }\n",
            ),
            ("src/main.avo", &main),
        ],
        &[("E4017", "main.avo"), ("W4025", "main.avo")],
    );
    assert_agree(
        "patches",
        &[
            (
                "src/lib_mut.avo",
                "pub fn f() -> i64 {\n    let n = 1\n    n += 1\n    return n\n}\n",
            ),
            (
                "src/main.avo",
                "use lib_mut\npub fn main() {\n    let k = lib_mut.f()\n    k += 1\n    println(k)\n}\n",
            ),
        ],
        &[("E2042", "lib_mut.avo"), ("E2042", "main.avo")],
    );
}

#[test]
fn packages_are_checked_alike() {
    let package = |name: &str, rest: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n{rest}")
    };
    let bad = format!("{SHAPES}pub fn bad(n: i64) -> i64 {{\n{UNSUPPORTED}    return n\n}}\n");
    for (name, lib, expected) in [
        ("package", SHAPES, &[][..]),
        ("package_unsupported", &bad, &[("E4017", "lib.avo")][..]),
    ] {
        assert_agree(
            name,
            &[
                (
                    "Avocet.toml",
                    "[workspace]\nmembers = [\"core\", \"app\"]\ndefault-member = \"app\"\n",
                ),
                ("core/Avocet.toml", &package("core", "")),
                ("core/src/lib.avo", lib),
                (
                    "app/Avocet.toml",
                    &package("app", "\n[dependencies]\ncore = { path = \"../core\" }\n"),
                ),
                (
                    "app/src/main.avo",
                    "use core\nstruct Sq { n: i64 }\nimpl core.Shape for Sq {\n    fn area(self) -> i64 { return self.n }\n}\npub fn main() {\n    println(core.twice(Sq { n: 3 }))\n    println(core.id(\"x\"))\n}\n",
                ),
            ],
            expected,
        );
    }
}
