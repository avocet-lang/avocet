//! Week 90 (NAT-4): MCP tools read a package's `[native]` table: `use c` headers are found in
//! its `include-dirs`, and `avocet_query_symbol` reports the libraries a build links.

use std::fs;
use std::path::Path;
use std::process::Command;

use avocet_mcp::McpServer;
use serde_json::json;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn init_git_dependency(repo: &Path) {
    write(
        &repo.join("Avocet.toml"),
        "[package]\nname = \"shared\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n",
    );
    write(
        &repo.join("src/lib.avo"),
        "pub fn value() -> i64 { return 42 }\n",
    );
    for args in [
        &["init", "--quiet", "--initial-branch=main"][..],
        &["config", "user.email", "ci@avocet.dev"][..],
        &["config", "user.name", "Avocet CI"][..],
        &["add", "."][..],
        &["commit", "--quiet", "-m", "initial"][..],
        &["tag", "v0.1.0"][..],
    ] {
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
    }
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
fn unresolved_git_dependencies_remain_limited_and_read_only() {
    for (case, manifest_tag, lock_tag) in [
        ("missing", "v0.1.0", None),
        ("stale", "v0.2.0", Some("v0.1.0")),
        ("cache_miss", "v0.1.0", Some("v0.1.0")),
        ("legacy", "", Some("v0.1.0")),
    ] {
        let dir =
            std::env::temp_dir().join(format!("avocet_mcp_pkg_{case}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let app = dir.join("app");
        let repo = dir.join("shared-repo");
        init_git_dependency(&repo);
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
        let source = "use shared\nuse absent\nfn main() { println(shared.value()) }\n";
        let main = app.join("src/main.avo");
        write(&main, source);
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

        let mut server = McpServer::new();
        server.load_workspace_dir(&app).unwrap();
        let check = server
            .tool_check(json!({"files": [{"path": "src/main.avo", "content": source}]}))
            .unwrap();
        assert_eq!(check["status"], "error", "{case}: {check}");
        let code = match case {
            "missing" => "E4033",
            "stale" | "legacy" => "E4034",
            _ => "E4035",
        };
        let diagnostics = check["diagnostics"].as_array().unwrap();
        assert!(
            diagnostics
                .iter()
                .any(|d| d["code"] == code
                    && d["message"].as_str().unwrap().contains("avocet pkg lock")),
            "{case}: {check}"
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
            "unrelated imports must still be checked: {check}"
        );
        assert!(
            check["diagnostics"]
                .as_array()
                .is_some_and(|diagnostics| !diagnostics.is_empty()),
            "{case}: limited analysis must explain the unresolved import: {check}"
        );
        assert!(
            check.to_string().contains("shared"),
            "{case}: diagnostic must name unresolved package: {check}"
        );
        assert_eq!(fs::read(app.join("Avocet.toml")).unwrap(), manifest_before);
        assert_eq!(fs::read(app.join("Avocet.lock")).ok(), lock_before);
        assert_eq!(fs::read(&main).unwrap(), source_before);
        assert!(
            !app.join(".avocet").exists(),
            "{case}: MCP must not create package cache or choose an external source"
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
        let check = server
            .tool_check(json!({"files": [{"path": "src/main.avo", "content": source}]}))
            .unwrap();
        let diagnostics = check["diagnostics"].as_array().unwrap();
        assert!(
            !diagnostics.iter().any(|d| d["code"] == code),
            "{case}: {check}"
        );
        assert!(diagnostics.iter().any(|d| d["code"] == "E4002"), "{check}");
        assert_eq!(fs::read(app.join("Avocet.lock")).unwrap(), lock_after);
        assert_eq!(fs::read(&snapshot).unwrap(), snapshot_before);
        assert_eq!(fs::read(&main).unwrap(), source_before);
        if case == "cache_miss" {
            // The public MCP request boundary releases snapshot locks when the request ends.
            server.handle_request(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "avocet_check", "arguments": {"files": [{"path": "src/main.avo", "content": source}]}}})).unwrap();
            let cache = app.join(".avocet");
            let saved = dir.join("saved-cache");
            fs::rename(&cache, &saved).unwrap();
            let check = server
                .tool_check(json!({"files": [{"path": "src/main.avo", "content": source}]}))
                .unwrap();
            assert!(
                check["diagnostics"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|d| d["code"] == "E4035"),
                "{check}"
            );
            assert_eq!(fs::read(app.join("Avocet.lock")).unwrap(), lock_after);
            assert!(!cache.exists());
            fs::rename(&saved, &cache).unwrap();
            let check = server
                .tool_check(json!({"files": [{"path": "src/main.avo", "content": source}]}))
                .unwrap();
            assert!(
                !check["diagnostics"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|d| d["code"] == "E4035"),
                "{check}"
            );
            assert_eq!(fs::read(app.join("Avocet.lock")).unwrap(), lock_after);
            assert_eq!(fs::read(&snapshot).unwrap(), snapshot_before);
        }
        remove_workspace(&dir);
    }
}

#[test]
fn mcp_refreshes_git_snapshot_on_the_next_request_after_lock_update() {
    let dir =
        std::env::temp_dir().join(format!("avocet_mcp_snapshot_update_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let app = dir.join("app");
    let repo = dir.join("shared-repo");
    init_git_dependency(&repo);
    let manifest_path = app.join("Avocet.toml");
    write(
        &manifest_path,
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\nshared = {{ git = \"{}\" }}\n",
            repo.to_string_lossy().replace('\\', "/")
        ),
    );
    let source = "use shared\nfn main() { println(shared.value()) }\n";
    write(&app.join("src/main.avo"), source);
    let initial = avocet_pkg::resolve_workspace(&manifest_path).unwrap();
    let old_entry = initial
        .package_by_name("shared")
        .unwrap()
        .entry_file
        .clone();

    let mut server = McpServer::new();
    server.load_workspace_dir(&app).unwrap();
    let first_check = server
        .tool_check(json!({"files": [{"path": "src/main.avo", "content": source}]}))
        .unwrap();
    assert_eq!(first_check["status"], "ok", "{first_check}");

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
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    run_git(&["add", "."]);
    run_git(&["commit", "--quiet", "-m", "update API"]);
    run_git(&["tag", "v0.2.0"]);
    avocet_pkg::update_dependencies(&manifest_path, &["shared".to_owned()], false).unwrap();
    let lock_after_update = fs::read(app.join("Avocet.lock")).unwrap();

    let next_check = server
        .tool_check(json!({"files": [{"path": "src/main.avo", "content": source}]}))
        .unwrap();
    assert_eq!(next_check["status"], "error", "{next_check}");
    assert!(
        next_check.to_string().contains("value"),
        "the next request must analyze the updated source: {next_check}"
    );
    assert_eq!(
        fs::read(app.join("Avocet.lock")).unwrap(),
        lock_after_update
    );
    assert!(
        old_entry.is_file(),
        "the old snapshot was removed while cached"
    );

    // Accepting a moved tag replaces files that the server has loaded, at the same path. The
    // request must not leave the snapshot locked.
    let request = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "avocet_check",
            "arguments": {"files": [{"path": "src/main.avo", "content": source}]},
        },
    });
    let response = server.handle_request(&request).unwrap().to_string();
    assert!(response.contains("value"), "{response}");
    write(
        &repo.join("src/lib.avo"),
        "pub fn value() -> i64 { return 7 }\n",
    );
    run_git(&["add", "."]);
    run_git(&["commit", "--quiet", "-m", "restore API"]);
    run_git(&["tag", "--force", "v0.2.0"]);
    avocet_pkg::update_dependencies(&manifest_path, &["shared".to_owned()], false).unwrap();
    let moved_check = server
        .tool_check(json!({"files": [{"path": "src/main.avo", "content": source}]}))
        .unwrap();
    assert_eq!(moved_check["status"], "ok", "{moved_check}");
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
