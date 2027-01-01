//! `use` of a dependency package declared in `Avocet.toml` and of a sibling module file,
//! resolved by the language server the way `avocet build` resolves them.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use avocet_lsp::protocol::uri_to_normalized_path;
use avocet_lsp::{LspServer, path_to_uri};
use serde_json::{Value, json};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_lsp_pkg_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// Removes a workspace that has package snapshots, whose folders are read-only.
fn remove_workspace(dir: &Path) {
    #[cfg(unix)]
    fn make_writable(dir: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                make_writable(&entry.path());
            }
        }
    }
    #[cfg(unix)]
    make_writable(dir);
    fs::remove_dir_all(dir).unwrap();
}

fn manifest(name: &str, deps: &[(&str, &str)]) -> String {
    let mut out = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n");
    if !deps.is_empty() {
        out.push_str("\n[dependencies]\n");
        for (dep, path) in deps {
            out.push_str(&format!("{dep} = {{ path = \"{path}\" }}\n"));
        }
    }
    out
}

fn open(server: &mut LspServer, path: &Path) -> Vec<Value> {
    let out = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": { "textDocument": {
            "uri": path_to_uri(path),
            "languageId": "avocet",
            "version": 1,
            "text": fs::read_to_string(path).unwrap(),
        } }
    }));
    out[0]["params"]["diagnostics"].as_array().unwrap().clone()
}

fn definition(server: &mut LspServer, path: &Path, line: u32, character: u32) -> Value {
    let out = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "textDocument/definition",
        "params": {
            "textDocument": { "uri": path_to_uri(path) },
            "position": { "line": line, "character": character }
        }
    }));
    out[0]["result"].clone()
}

fn init_git_repo(repo: &Path) {
    write(
        &repo.join("Avocet.toml"),
        &manifest("shared", &[]).replace(
            "version = \"0.1.0\"",
            "version = \"0.1.0\"\nentry = \"src/lib.avo\"",
        ),
    );
    write(
        &repo.join("src/lib.avo"),
        "pub fn value() -> i64 { return 42 }\n",
    );
    let run = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(&["init", "--quiet", "--initial-branch=main"]);
    run(&["config", "user.email", "ci@avocet.dev"]);
    run(&["config", "user.name", "Avocet CI"]);
    run(&["add", "."]);
    run(&["commit", "--quiet", "-m", "initial"]);
    run(&["tag", "v0.1.0"]);
}

const SHARED: &str = "pub struct Acc {\n    pub hits: i64\n}\n\npub fn make(n: i64) -> Acc {\n    return Acc { hits: n }\n}\n";
const UTIL: &str = "pub fn twice(n: i64) -> i64 {\n    return n * 2\n}\n";
const APP: &str = "use shared\nuse text_util\n\npub fn main() {\n    let a = shared.make(20)\n    print(\"{a.hits} {text_util.twice(a.hits)}\")\n}\n";

#[test]
fn workspace_symbol_search_includes_private_declarations_in_all_roots() {
    let dir = scratch("workspace_symbols");
    let first = dir.join("first/src/main.avo");
    let second = dir.join("second/src/main.avo");
    write(&first, "\nfn get_total() -> i64 { return 1 }\n");
    write(&second, "fn get_total() -> i64 { return 2 }\n");

    let mut server = LspServer::new();
    let init = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "rootUri": path_to_uri(&dir.join("first")),
            "workspaceFolders": [
                { "uri": path_to_uri(&dir.join("first")), "name": "first" },
                { "uri": path_to_uri(&dir.join("second")), "name": "second" },
            ],
        }
    }));
    assert_eq!(
        init[0]["result"]["capabilities"]["workspaceSymbolProvider"],
        true
    );

    let search = |server: &mut LspServer, query: &str| {
        let response = server.handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "workspace/symbol",
            "params": { "query": query },
        }));
        response[0]["result"].as_array().unwrap().clone()
    };
    for query in ["get_total", "GtTl", ""] {
        let symbols = search(&mut server, query);
        assert_eq!(symbols.len(), 2, "{symbols:?}");
        for (file, line) in [(&first, 1), (&second, 0)] {
            let expected = uri_to_normalized_path(&path_to_uri(file));
            let symbol = symbols
                .iter()
                .find(|symbol| {
                    symbol["location"]["uri"]
                        .as_str()
                        .is_some_and(|uri| uri_to_normalized_path(uri) == expected)
                })
                .unwrap();
            assert_eq!(symbol["name"], "get_total");
            assert_eq!(symbol["kind"], 12);
            assert_eq!(
                symbol["location"]["range"]["start"],
                json!({"line": line, "character": 3})
            );
        }
    }
    assert!(search(&mut server, "no_such_symbol").is_empty());

    // Workspace searches see unsaved edits through the shared index.
    let uri = path_to_uri(&first);
    server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didChange",
        "params": {
            "textDocument": { "uri": uri, "version": 2 },
            "contentChanges": [{ "text": "fn renamed_total() -> i64 { return 1 }\n" }],
        },
    }));
    assert_eq!(search(&mut server, "get_total").len(), 1);
    let renamed = search(&mut server, "renamed_total");
    assert_eq!(renamed[0]["location"]["uri"], uri);
    fs::remove_dir_all(dir).unwrap();
}

/// Two dependencies whose entries are both `src/lib.avo`, one outside the opened folder:
/// each is the module its package name gives (`text-util` → `text_util`).
#[test]
fn dependencies_of_the_manifest_resolve_by_package_name() {
    let dir = scratch("deps");
    write(
        &dir.join("app/Avocet.toml"),
        &manifest(
            "app",
            &[("shared", "../shared"), ("text-util", "../text-util")],
        ),
    );
    write(&dir.join("app/src/main.avo"), APP);
    write(&dir.join("shared/Avocet.toml"), &manifest("shared", &[]));
    write(&dir.join("shared/src/lib.avo"), SHARED);
    write(
        &dir.join("text-util/Avocet.toml"),
        &manifest("text-util", &[]),
    );
    write(&dir.join("text-util/src/lib.avo"), UTIL);

    // The editor opened only `app/`: the dependencies live beside it.
    let mut server = LspServer::new();
    server.load_workspace_dir(&dir.join("app")).unwrap();
    let main = dir.join("app/src/main.avo");
    let diagnostics = open(&mut server, &main);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");

    // `shared.make` (line 4) goes to the dependency's entry file.
    let target = definition(&mut server, &main, 4, 19);
    let uri = target["uri"].as_str().unwrap_or_default();
    assert!(uri.ends_with("shared/src/lib.avo"), "{target}");
    assert_eq!(target["range"]["start"]["line"], 4);

    // The import itself resolves to the package even with a same-named function indexed.
    let shadow = dir.join("app/tests/shadow.avo");
    write(&shadow, "pub fn shared() -> i64 {\n    return 0\n}\n");
    open(&mut server, &shadow);
    let target = definition(&mut server, &main, 0, 5);
    assert_eq!(target["uri"], path_to_uri(&dir.join("shared/src/lib.avo")));
    assert_eq!(target["range"]["start"]["line"], 0);
    let target = definition(&mut server, &main, 4, 19);
    assert_eq!(target["uri"], path_to_uri(&dir.join("shared/src/lib.avo")));
    assert_eq!(target["range"]["start"]["line"], 4);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unresolved_git_dependencies_remain_limited_and_read_only() {
    for (case, manifest_tag, lock_tag) in [
        ("missing", "v0.1.0", None),
        ("stale", "v0.2.0", Some("v0.1.0")),
        ("cache_miss", "v0.1.0", Some("v0.1.0")),
        ("legacy", "", Some("v0.1.0")),
    ] {
        let dir = scratch(case);
        let repo = dir.join("shared-repo");
        let app = dir.join("app");
        init_git_repo(&repo);
        assert!(
            Command::new("git")
                .args(["tag", "v0.2.0"])
                .current_dir(&repo)
                .status()
                .unwrap()
                .success()
        );
        if case == "legacy" {
            write(
                &repo.join("src/lib.avo"),
                "pub fn value() -> i64 { return 43 }\n",
            );
            for args in [
                &["add", "."][..],
                &["commit", "--quiet", "-m", "untagged"][..],
            ] {
                assert!(
                    Command::new("git")
                        .args(args)
                        .current_dir(&repo)
                        .status()
                        .unwrap()
                        .success()
                );
            }
        }
        let revision = String::from_utf8(
            Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&repo)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned();
        let git_url = repo.to_string_lossy().replace('\\', "/");
        let tag_field = if manifest_tag.is_empty() {
            String::new()
        } else {
            format!(", tag = \"{manifest_tag}\"")
        };
        write(
            &app.join("Avocet.toml"),
            &format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\nshared = {{ git = \"{git_url}\"{tag_field} }}\n"
            ),
        );
        let main = app.join("src/main.avo");
        write(
            &main,
            "use shared\nuse absent\nfn main() { println(shared.value()) }\n",
        );
        if let Some(tag) = lock_tag {
            let version = if case == "legacy" { 2 } else { 3 };
            let tag_line = if case == "legacy" {
                String::new()
            } else {
                format!("tag = \"{tag}\"\n")
            };
            write(
                &app.join("Avocet.lock"),
                &format!(
                    "lockfile_version = {version}\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\nsource = \"path:.\"\nchecksum = \"sha256:root\"\ndeclaration_fingerprint = \"sha256:root\"\ndependencies = [\"shared\"]\n\n[[package]]\nname = \"shared\"\nversion = \"0.1.0\"\nsource = \"git:{git_url}\"\n{tag_line}rev = \"{revision}\"\nchecksum = \"sha256:{}\"\ndeclaration_fingerprint = \"sha256:shared\"\ndependencies = []\n",
                    "0".repeat(64)
                ),
            );
        }
        let manifest_before = fs::read(app.join("Avocet.toml")).unwrap();
        let lock_before = fs::read(app.join("Avocet.lock")).ok();
        let source_before = fs::read(&main).unwrap();

        let mut server = LspServer::new();
        server.load_workspace_dir(&app).unwrap();
        let diagnostics = open(&mut server, &main);
        let code = match case {
            "missing" => "E4033",
            "stale" | "legacy" => "E4034",
            _ => "E4035",
        };
        assert!(
            diagnostics
                .iter()
                .any(|d| d["code"] == code
                    && d["message"].as_str().unwrap().contains("avocet pkg lock")),
            "{case}: {diagnostics:?}"
        );
        let message = diagnostics.iter().find(|d| d["code"] == code).unwrap()["message"]
            .as_str()
            .unwrap();
        assert!(
            !message.contains(code),
            "code must not be part of the message: {message}"
        );
        if case == "legacy" {
            assert!(message.contains("avocet pkg update shared"), "{message}");
        }
        assert!(
            diagnostics.iter().any(|d| d["code"] == "E4002"),
            "unrelated imports must still be checked: {diagnostics:?}"
        );
        assert!(
            !diagnostics.is_empty(),
            "{case}: unresolved Git import must remain visible in limited analysis"
        );
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic.to_string().contains("shared")),
            "{case}: diagnostic must name unresolved package: {diagnostics:?}"
        );
        assert_eq!(fs::read(app.join("Avocet.toml")).unwrap(), manifest_before);
        assert_eq!(fs::read(app.join("Avocet.lock")).ok(), lock_before);
        assert_eq!(fs::read(&main).unwrap(), source_before);
        assert!(
            !app.join(".avocet").exists(),
            "{case}: LSP must not create package cache or choose an external source"
        );
        if case == "cache_miss" {
            fs::remove_file(app.join("Avocet.lock")).unwrap();
        }
        let resolved = if case == "legacy" {
            let error = avocet_pkg::resolve_workspace(&app.join("Avocet.toml")).unwrap_err();
            assert!(error.contains("avocet pkg update shared"), "{error}");
            assert_eq!(fs::read(app.join("Avocet.lock")).ok(), lock_before);
            avocet_pkg::update_dependencies(&app.join("Avocet.toml"), &["shared".to_owned()], false)
                .unwrap()
                .0
        } else {
            avocet_pkg::resolve_workspace(&app.join("Avocet.toml")).unwrap()
        };
        let snapshot = resolved
            .package_by_name("shared")
            .unwrap()
            .entry_file
            .clone();
        drop(resolved);
        let lock_after = fs::read(app.join("Avocet.lock")).unwrap();
        assert_eq!(fs::read(app.join("Avocet.toml")).unwrap(), manifest_before);
        if case == "stale" || case == "legacy" {
            assert_ne!(Some(&lock_after), lock_before.as_ref());
        }
        let snapshot_before = fs::read(&snapshot).unwrap();
        let diagnostics = open(&mut server, &main);
        assert!(
            !diagnostics.iter().any(|d| d["code"] == code),
            "{case}: {diagnostics:?}"
        );
        assert!(
            diagnostics.iter().any(|d| d["code"] == "E4002"),
            "{diagnostics:?}"
        );
        assert_eq!(fs::read(app.join("Avocet.lock")).unwrap(), lock_after);
        assert_eq!(fs::read(&snapshot).unwrap(), snapshot_before);
        assert_eq!(fs::read(&main).unwrap(), source_before);
        if case == "cache_miss" {
            let cache = app.join(".avocet");
            let saved = dir.join("saved-cache");
            fs::rename(&cache, &saved).unwrap();
            let diagnostics = open(&mut server, &main);
            assert!(
                diagnostics.iter().any(|d| d["code"] == "E4035"),
                "{diagnostics:?}"
            );
            assert_eq!(fs::read(app.join("Avocet.lock")).unwrap(), lock_after);
            assert!(!cache.exists());
            fs::rename(&saved, &cache).unwrap();
            let diagnostics = open(&mut server, &main);
            assert!(
                !diagnostics.iter().any(|d| d["code"] == "E4035"),
                "{diagnostics:?}"
            );
            assert_eq!(fs::read(app.join("Avocet.lock")).unwrap(), lock_after);
            assert_eq!(fs::read(&snapshot).unwrap(), snapshot_before);
        }
        remove_workspace(&dir);
    }
}

#[test]
fn lsp_refreshes_git_snapshot_on_the_next_request_after_lock_update() {
    let dir = scratch("snapshot_update_boundary");
    let repo = dir.join("shared-repo");
    let app = dir.join("app");
    init_git_repo(&repo);
    let manifest_path = app.join("Avocet.toml");
    write(
        &manifest_path,
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\nshared = {{ git = \"{}\" }}\n",
            repo.to_string_lossy().replace('\\', "/")
        ),
    );
    let main = app.join("src/main.avo");
    write(&main, "use shared\nfn main() { println(shared.value()) }\n");
    let initial = avocet_pkg::resolve_workspace(&manifest_path).unwrap();
    let old_entry = initial
        .package_by_name("shared")
        .unwrap()
        .entry_file
        .clone();

    let mut server = LspServer::new();
    server.load_workspace_dir(&app).unwrap();
    let diagnostics = open(&mut server, &main);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let old_target = definition(&mut server, &main, 0, 5);
    assert_eq!(old_target["uri"], path_to_uri(&old_entry));

    write(
        &repo.join("src/lib.avo"),
        "pub fn replacement() -> i64 { return 99 }\n",
    );
    let run_git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run_git(&["add", "."]);
    run_git(&["commit", "--quiet", "-m", "update API"]);
    run_git(&["tag", "v0.2.0"]);
    avocet_pkg::update_dependencies(&manifest_path, &["shared".to_owned()], false).unwrap();
    let lock_after_update = fs::read(app.join("Avocet.lock")).unwrap();

    // The next LSP request observes the atomically replaced lock and moves to its new snapshot.
    let diagnostics = open(&mut server, &main);
    assert!(
        !diagnostics.is_empty(),
        "the updated source removed shared.value"
    );
    let new_target = definition(&mut server, &main, 0, 5);
    assert_ne!(new_target["uri"], old_target["uri"]);
    assert!(
        new_target["uri"].as_str().unwrap().contains("/snapshots/"),
        "expected an immutable Git snapshot: {new_target}"
    );
    assert_eq!(
        fs::read(app.join("Avocet.lock")).unwrap(),
        lock_after_update
    );
    assert!(old_entry.is_file(), "the old session snapshot was removed");

    // Accepting a moved tag replaces files that the server has loaded, at the same path.
    write(
        &repo.join("src/lib.avo"),
        "// moved\npub fn value() -> i64 { return 7 }\n",
    );
    run_git(&["add", "."]);
    run_git(&["commit", "--quiet", "-m", "restore API"]);
    run_git(&["tag", "--force", "v0.2.0"]);
    avocet_pkg::update_dependencies(&manifest_path, &["shared".to_owned()], false).unwrap();
    let diagnostics = open(&mut server, &main);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let moved_target = definition(&mut server, &main, 1, 32);
    assert_eq!(moved_target["uri"], new_target["uri"]);
    assert_eq!(moved_target["range"]["start"]["line"], 1, "{moved_target}");
    drop(initial);
}

#[test]
fn definitions_follow_the_binding_at_the_cursor() {
    // let dir = scratch("definition_scope");
    let dir = dunce::canonicalize(scratch("definition_scope")).unwrap();
    let main = dir.join("app/src/main.avo");
    let shared = dir.join("shared/src/lib.avo");

    write(
        &dir.join("app/Avocet.toml"),
        &manifest("app", &[("shared", "../shared")]),
    );
    write(&dir.join("shared/Avocet.toml"), &manifest("shared", &[]));

    let shared_source = format!(
        "{SHARED}\nfn hidden() {{}}\n\nimpl Acc {{\n    pub fn read(self) -> i64 {{\n        return self.hits\n    }}\n}}\n"
    );

    write(&shared, &shared_source);
    write(
        &dir.join("app/tests/other.avo"),
        "pub fn missing() {}\npub fn hits() {}\n",
    );
    write(
        &main,
        concat!(
            "use shared as dep\n",
            "pub fn main() {\n",
            "    let value = 1\n",
            "    if true {\n",
            "        let value = value + 1\n",
            "        print(value)\n",
            "    }\n",
            "    print(value)\n",
            "    missing()\n",
            "    dep.hidden()\n",
            "    let item: dep.Acc = dep.make(4)\n",
            "    let dep = dep.make(2)\n",
            "    print(dep.hits)\n",
            "    dep.missing()\n",
            "    print(dep.read())\n",
            "}\n",
        ),
    );

    eprintln!("TEMP = {:?}", std::env::var_os("TEMP"));
    eprintln!("TMP = {:?}", std::env::var_os("TMP"));

    for path in [&dir, &main, &shared] {
        eprintln!("Original  : {path:?}");
        eprintln!("Canonical : {:?}", path.canonicalize());
        eprintln!("URI       : {}", path_to_uri(path));
    }

    let mut server = LspServer::new();
    server.load_workspace_dir(&dir).unwrap();
    open(&mut server, &main);

    let main_uri = path_to_uri(&main);
    let shared_uri = path_to_uri(&shared);

    // Local bindings and shadowing.
    for (label, line, character, declaration) in [
        ("outer value in initializer", 4, 21, 2),
        ("inner value", 5, 15, 4),
        ("outer value after block", 7, 11, 2),
        ("local variable shadows package alias", 12, 11, 11),
    ] {
        let target = definition(&mut server, &main, line, character);

        assert_eq!(target["uri"], main_uri, "{label}: {target}");
        assert_eq!(
            target["range"]["start"]["line"], declaration,
            "{label}: {target}"
        );
    }

    // Unresolved or inaccessible symbols.
    for (label, line, character) in [
        ("function outside application module", 8, 5),
        ("private dependency function", 9, 9),
        ("nonexistent method", 13, 9),
    ] {
        let target = definition(&mut server, &main, line, character);

        assert!(target.is_null(), "{label}: {target}");
    }

    // External symbols without opening the dependency source.
    for (label, line, character, declaration) in [
        ("external type Acc", 10, 19, 0),
        ("external function make", 11, 19, 4),
        ("external field hits", 12, 15, 1),
        ("external method read", 14, 15, 11),
    ] {
        let target = definition(&mut server, &main, line, character);

        assert_eq!(target["uri"], shared_uri, "{label}: {target}");
        assert_eq!(
            target["range"]["start"]["line"], declaration,
            "{label}: {target}"
        );
    }

    // Moving a declaration must update its definition location.
    write(&shared, &format!("\n{shared_source}"));
    open(&mut server, &shared);

    let target = definition(&mut server, &main, 11, 19);

    assert_eq!(target["uri"], shared_uri, "updated make: {target}");
    assert_eq!(
        target["range"]["start"]["line"], 5,
        "updated make: {target}"
    );

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn inline_test_links_transitive_package_dependencies() {
    let dir = scratch("inline_test");
    let main = dir.join("app/src/main.avo");
    write(
        &dir.join("app/Avocet.toml"),
        &manifest("app", &[("shared", "../shared")]),
    );
    write(
        &main,
        "use shared as s\n\ntest \"cross-module call\" {\n    assert s.answer() == 42\n}\n",
    );
    write(
        &dir.join("shared/Avocet.toml"),
        &manifest("shared", &[("util", "../util")]),
    );
    write(
        &dir.join("shared/src/lib.avo"),
        "use util\n\npub fn answer() -> i64 {\n    return util.twice(21)\n}\n\ntest \"cross-module call\" {\n    assert false\n}\n",
    );
    write(&dir.join("util/Avocet.toml"), &manifest("util", &[]));
    write(&dir.join("util/src/lib.avo"), UTIL);

    let mut server = LspServer::new();
    let diagnostics = open(&mut server, &main);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let response = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "workspace/executeCommand",
        "params": {
            "command": "avocet.runTest",
            "arguments": [path_to_uri(&main), "cross-module call"]
        }
    }));
    let result = &response.last().unwrap()["result"];
    assert_eq!(result["status"], "ok", "{response:?}");
    assert_eq!(result["passed"], 1);
    assert_eq!(result["failed"], 0);
    fs::remove_dir_all(dir).unwrap();
}

/// A dependency added to `Avocet.toml` while the editor runs is picked up at the next edit.
#[test]
fn a_dependency_added_to_the_manifest_is_resolved_on_the_next_check() {
    let dir = scratch("added");
    let app_manifest = dir.join("app/Avocet.toml");
    write(&app_manifest, &manifest("app", &[]));
    let main = dir.join("app/src/main.avo");
    write(
        &main,
        "use shared\n\npub fn main() {\n    let a = shared.make(1)\n    print(\"{a.hits}\")\n}\n",
    );
    write(&dir.join("shared/Avocet.toml"), &manifest("shared", &[]));
    write(&dir.join("shared/src/lib.avo"), SHARED);
    write(
        &dir.join("app/tests/shadow.avo"),
        "pub fn shared() -> i64 {\n    return 0\n}\n",
    );

    let mut server = LspServer::new();
    server.load_workspace_dir(&dir.join("app")).unwrap();
    let before = open(&mut server, &main);
    assert!(
        before.iter().any(|d| d["code"] == "E4002"),
        "undeclared dependency: {before:?}"
    );
    assert!(definition(&mut server, &main, 0, 5).is_null());

    // Rewritten with a later modification time than the one recorded.
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(&app_manifest, &manifest("app", &[("shared", "../shared")]));
    let after = open(&mut server, &main);
    assert!(after.is_empty(), "{after:?}");
    assert_eq!(
        definition(&mut server, &main, 0, 5)["uri"],
        path_to_uri(&dir.join("shared/src/lib.avo"))
    );
    fs::remove_dir_all(dir).unwrap();
}

/// Outside a package, `use geometry.temp` is the file `geometry/temp.avo` beside the file
/// using it, as in a single-file `avocet build`, even when that file was never opened.
#[test]
fn sibling_module_files_resolve_outside_a_package() {
    let dir = scratch("siblings");
    let main = dir.join("main.avo");
    write(
        &main,
        "use geometry.temp as t\n\npub fn main() {\n    print(\"{t.boil()}\")\n}\n",
    );
    write(
        &dir.join("geometry/temp.avo"),
        "pub fn boil() -> i64 {\n    return 100\n}\n",
    );

    let mut server = LspServer::new();
    let diagnostics = open(&mut server, &main);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let target = definition(&mut server, &main, 0, 17);
    let uri = target["uri"].as_str().unwrap_or_default();
    assert!(uri.ends_with("geometry/temp.avo"), "{target}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn indexed_std_sources_do_not_shadow_builtin_imports() {
    let dir = scratch("std_imports");
    let main = dir.join("example.avo");
    write(
        &dir.join("stdlib/std/arena.avo"),
        include_str!("../../../stdlib/std/arena.avo"),
    );
    let source = concat!(
        "use std.arena\n\n",
        "test \"pool length\" {\n",
        "    let mut p = Pool.new<i64>()\n",
        "    p.insert(1)\n",
        "    assert p.len() == 1\n",
        "    assert p.len == 1\n",
        "}\n",
    );
    write(&main, source);

    let mut server = LspServer::new();
    server.load_workspace_dir(&dir).unwrap();
    let diagnostics = open(&mut server, &main);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");

    let changed_source = source.replace(
        "    assert p.len == 1\n",
        "    assert p.len == 1\n    assert p.invalid_symbol == 1\n    print(\"{p.lend}\")\n",
    );
    let response = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didChange",
        "params": {
            "textDocument": { "uri": path_to_uri(&main), "version": 2 },
            "contentChanges": [{ "text": changed_source }],
        },
    }));
    let diagnostics = response[0]["params"]["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
    for (diagnostic, field) in diagnostics.iter().zip(["invalid_symbol", "lend"]) {
        assert_eq!(diagnostic["code"], "E4008");
        assert_eq!(
            diagnostic["message"],
            format!("Unknown field '{field}' on struct 'std.arena.Pool'.")
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn package_submodule_definitions_and_tests_use_manifest_exports() {
    let dir = scratch("exports");
    let main = dir.join("app/src/main.avo");
    let shared_manifest = dir.join("shared/Avocet.toml");
    let shared_config = manifest("shared", &[]);
    let rates = dir.join("shared/src/units/rates.avo");
    write(
        &dir.join("app/Avocet.toml"),
        &manifest("app", &[("shared", "../shared")]),
    );
    write(
        &shared_manifest,
        &format!("{shared_config}exports = [\"units.rates\"]\n"),
    );
    write(
        &main,
        "use shared.units.rates as r\n\ntest \"rates\" {\n    assert r.answer() == 42\n}\n",
    );
    write(&dir.join("shared/src/lib.avo"), "");
    write(
        &rates,
        "use helper\n\npub fn answer() -> i64 {\n    return helper.twice(21)\n}\n",
    );
    write(&dir.join("shared/src/helper.avo"), UTIL);
    write(
        &dir.join("app/src/shared/units/rates.avo"),
        "pub fn answer() -> i64 {\n    return 0\n}\n",
    );

    let mut server = LspServer::new();
    let diagnostics = open(&mut server, &main);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let target = definition(&mut server, &main, 0, 17);
    assert_eq!(target["uri"], path_to_uri(&rates));
    let target = definition(&mut server, &main, 3, 15);
    assert_eq!(target["uri"], path_to_uri(&rates));
    let response = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "workspace/executeCommand",
        "params": { "command": "avocet.runTest", "arguments": [path_to_uri(&main), "rates"] }
    }));
    assert_eq!(
        response.last().unwrap()["result"]["passed"],
        1,
        "{response:?}"
    );

    std::thread::sleep(std::time::Duration::from_millis(20));
    write(&shared_manifest, &shared_config);
    let diagnostics = open(&mut server, &main);
    assert!(
        diagnostics
            .iter()
            .any(|diag| diag["message"].as_str().unwrap().contains("is private")),
        "{diagnostics:?}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn symlink_uri_and_real_uri_share_open_document_and_definition_identity() {
    use std::os::unix::fs::symlink;

    let dir = scratch("symlink_identity");
    let real_dir = dir.join("real");
    let alias_dir = dir.join("alias");
    fs::create_dir_all(&real_dir).unwrap();
    symlink(&real_dir, &alias_dir).unwrap();
    let real_file = real_dir.join("main.avo");
    write(
        &real_file,
        "pub struct Acc {\n    pub hits: i64\n}\n\npub fn main() {\n    let value = Acc { hits: 1 }\n}\n",
    );
    let alias_file = alias_dir.join("main.avo");
    let alias_uri = format!("file://{}", alias_file.to_string_lossy());
    let real_uri = path_to_uri(&real_file);
    let mut server = LspServer::new();

    let opened = server.handle_message(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": { "textDocument": {
            "uri": alias_uri,
            "languageId": "avocet",
            "version": 1,
            "text": fs::read_to_string(&real_file).unwrap()
        } }
    }));
    assert!(
        opened[0]["params"]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let target = definition(&mut server, &real_file, 5, 17);
    assert_eq!(target["uri"], real_uri);
    assert_eq!(target["range"]["start"]["line"], 0);
}

/// Week 90 (NAT-4): `use c` finds its header through the package's `[native] include-dirs`,
/// without extra flags. Native selection rejects an unresolved call. Once the
/// header is found, type checking reports the argument count instead.
#[test]
fn native_include_dirs_resolve_c_headers() {
    let dir = scratch("native_include");
    write(
        &dir.join("sys/include/mathx.h"),
        "#include <stdint.h>\nint64_t mathx_add(int64_t a, int64_t b);\n",
    );
    let lib = dir.join("sys/src/lib.avo");
    write(
        &lib,
        "use c \"mathx.h\" as m\n\npub fn add(a: i64, b: i64) -> i64 {\n    return ffi { m.mathx_add(a) }\n}\n",
    );
    let plain = manifest("mathx-sys", &[]);
    write(&dir.join("sys/Avocet.toml"), &plain);
    let mut server = LspServer::new();
    server.load_workspace_dir(&dir.join("sys")).unwrap();
    let unresolved = open(&mut server, &lib);
    assert_eq!(unresolved.len(), 1, "{unresolved:?}");
    assert_eq!(unresolved[0]["code"], "E4017");
    assert!(
        unresolved[0]["message"]
            .as_str()
            .unwrap()
            .contains("mathx_add")
    );

    write(
        &dir.join("sys/Avocet.toml"),
        &format!("{plain}\n[native]\ninclude-dirs = [\"include\"]\n"),
    );
    let mut server = LspServer::new();
    server.load_workspace_dir(&dir.join("sys")).unwrap();
    let diagnostics = open(&mut server, &lib);
    assert!(
        diagnostics.iter().any(|d| d["code"] != "E4017"
            && d["message"]
                .as_str()
                .is_some_and(|m| m.contains("mathx_add"))),
        "{diagnostics:?}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn package_cyclic_imports_report_e4002_and_update_on_edit() {
    let dir = scratch("pkg_cycles");
    write(
        &dir.join("Avocet.toml"),
        "[package]\nname = \"cyc\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n",
    );
    let main = dir.join("src/main.avo");
    let a = dir.join("src/a.avo");
    let b = dir.join("src/b.avo");
    let c = dir.join("src/c.avo");

    let a_two = "use b\npub fn fa(n: i64) -> i64 { return b.fb(n) }\n";
    let b_two = "use a\npub fn fb(n: i64) -> i64 { return a.fa(n) }\n";
    let a_clean = "pub fn fa(n: i64) -> i64 { return n + 1 }\n";

    write(&main, "use main\npub fn main() {}\n");
    write(&a, a_two);
    write(&b, b_two);
    write(&c, "use a\npub fn fc(n: i64) -> i64 { return a.fa(n) }\n");

    let change_file = |server: &mut LspServer, path: &Path, text: &str| -> Vec<Value> {
        let out = server.handle_message(&json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": path_to_uri(path), "version": 2 },
                "contentChanges": [{ "text": text }],
            }
        }));
        out[0]["params"]["diagnostics"].as_array().unwrap().clone()
    };
    let assert_e4002 = |diags: &[Value], label: &str| {
        assert!(
            diags.iter().all(|d| d["code"] != "E4017"),
            "{label}: unexpected E4017 in {diags:?}"
        );
        assert!(
            diags.iter().any(|d| d["code"] == "E4002"
                && d["range"]["start"] == json!({"line": 0, "character": 4})),
            "{label}: expected E4002 at 0:4 in {diags:?}"
        );
    };

    let mut server = LspServer::new();
    server.load_workspace_dir(&dir).unwrap();

    // 1. Self-import inside a package.
    assert_e4002(&open(&mut server, &main), "package self-import");

    // 2. Two-file cycle inside a package: both files report E4002 regardless of open order.
    assert_e4002(&open(&mut server, &a), "package a");
    assert_e4002(&open(&mut server, &b), "package b");

    // Break the cycle via `didChange` and verify diagnostics clear on both files.
    assert!(change_file(&mut server, &a, a_clean).is_empty());
    assert!(change_file(&mut server, &b, b_two).is_empty());

    // 3. Three-file cycle inside a package: a -> b -> c -> a.
    // While `a` does not import `b`, `b -> c -> a` is acyclic.
    assert!(
        change_file(
            &mut server,
            &b,
            "use c\npub fn fb(n: i64) -> i64 { return c.fc(n) }\n",
        )
        .is_empty()
    );
    // Re-introducing `use b` in `a` completes `a -> b -> c -> a`.
    assert_e4002(&change_file(&mut server, &a, a_two), "package 3-cycle a");
    assert_e4002(
        &change_file(
            &mut server,
            &b,
            "use c\npub fn fb(n: i64) -> i64 { return c.fc(n) }\n",
        ),
        "package 3-cycle b",
    );
    assert_e4002(&open(&mut server, &c), "package 3-cycle c");

    fs::remove_dir_all(dir).unwrap();
}
