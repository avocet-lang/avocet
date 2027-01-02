//! Avocet Language Server Protocol (LSP 3.17) server sharing `avocet-mcp::db`'s `salsa` cache.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use avocet_diag::{AiJsonReport, Diagnostic, SourceFile, SpanRole};
use avocet_hir::{ModuleIndex, ProjectSymbolIndex, module_name_from_path};
use avocet_mcp::db::{
    PreparedPackageDeps, VirtualDeps, VirtualFile, VirtualImport, analyze_virtual_file,
    check_front_end, check_virtual_file, definition_sites, index_virtual_file, module_closure,
    parse_virtual_file, prepare_package_deps_all, run_file_tests, update_virtual_deps,
};
use salsa::Setter;
use serde_json::{Value, json};

use crate::features::{
    RelatedFile, StdlibDefinitionQuery, build_code_actions, build_code_lenses, build_completion,
    build_document_symbols, build_formatting_edits, build_hover, build_stdlib_completion,
    build_stdlib_document_symbols, build_stdlib_hover, find_stdlib_item_span, location_json,
    lsp_symbol_kind, stdlib_definition_query, to_lsp_diagnostics,
};
use crate::protocol::{
    LspPosition, LspRange, byte_span_to_lsp_range, json_rpc_error, json_rpc_notification,
    json_rpc_ok, lsp_pos_to_byte_offset, path_to_key, path_to_uri, read_lsp_message,
    uri_to_normalized_path, uri_to_path_buf, write_lsp_message,
};

/// The packages an `Avocet.toml` resolves to, as of the manifests' modification times.
struct ManifestModules {
    /// Every manifest read, with its modification time then: a change re-resolves.
    stamps: Vec<(PathBuf, Option<SystemTime>)>,
    /// Keys of the package entry files, each filed under its package's module name.
    entries: Vec<String>,
    workspace: Option<avocet_pkg::ResolvedWorkspace>,
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Stateful LSP 3.17 server sharing the exact same `salsa` incremental query layer as `avocet-mcp`.
pub struct LspServer {
    db: salsa::DatabaseImpl,
    files: HashMap<String, VirtualFile>,
    file_deps: HashMap<String, VirtualDeps>,
    module_to_key: HashMap<String, String>,
    /// Resolved manifests by key: a package's entry file is the module its name gives
    /// (`use shared` → `shared/src/lib.avo`), as in `avocet build`.
    manifests: HashMap<String, ManifestModules>,
    /// Module names fixed by a manifest, by file key; other files are named by their path.
    pinned: HashMap<String, String>,
    /// The manifest key governing each file, or `None` for a file outside any package.
    file_manifest: HashMap<String, Option<String>>,
    key_to_uri: HashMap<String, String>,
    last_diagnostics: HashMap<String, Vec<Diagnostic>>,
    cached_index: Option<Arc<ProjectSymbolIndex>>,
    index_dirty: bool,
    shutdown_requested: bool,
    exit_received: bool,
}

/// One preparation of dependency inputs ([`LspServer::prepare_deps`]).
#[derive(Default)]
struct DepsWalk {
    /// Files whose dependency input is up to date.
    prepared: HashMap<VirtualFile, VirtualDeps>,
    /// Visit number of each file outside a package.
    visited: HashMap<VirtualFile, usize>,
    /// Visited files whose group is not complete yet, with their imports.
    open: Vec<(VirtualFile, Vec<(String, VirtualFile)>)>,
    /// The manifest key of each directory looked up so far.
    manifests: HashMap<PathBuf, Option<String>>,
    /// Keeps the Git dependencies of those manifests from being replaced during the walk.
    snapshots: avocet_pkg::SnapshotGuards,
}

impl Default for LspServer {
    fn default() -> Self {
        Self::new()
    }
}

impl LspServer {
    pub fn new() -> Self {
        Self {
            db: salsa::DatabaseImpl::new(),
            files: HashMap::new(),
            file_deps: HashMap::new(),
            module_to_key: HashMap::new(),
            manifests: HashMap::new(),
            pinned: HashMap::new(),
            file_manifest: HashMap::new(),
            key_to_uri: HashMap::new(),
            last_diagnostics: HashMap::new(),
            cached_index: None,
            index_dirty: true,
            shutdown_requested: false,
            exit_received: false,
        }
    }

    /// Recursively pre-indexes all `.avo` files under `root` into the shared `salsa` database,
    /// with the dependencies of every `Avocet.toml` found there.
    pub fn load_workspace_dir(&mut self, root: &Path) -> io::Result<usize> {
        let mut loaded = 0usize;
        let mut manifests = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let path = entry.path();
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if path.is_dir() {
                    if name_str.starts_with('.')
                        || matches!(name_str.as_ref(), "target" | "node_modules")
                    {
                        continue;
                    }
                    stack.push(path);
                } else if path.extension().and_then(|s| s.to_str()) == Some("avo")
                    && let Ok(content) = fs::read_to_string(&path)
                {
                    let uri = path_to_uri(&path);
                    self.upsert_uri(&uri, content);
                    loaded += 1;
                } else if name_str == avocet_pkg::MANIFEST_FILE {
                    manifests.push(path);
                }
            }
        }
        for manifest in manifests {
            self.sync_manifest(&manifest);
        }
        Ok(loaded)
    }

    /// Resolves the manifest governing `key` (the nearest `Avocet.toml` above it) when it,
    /// or a manifest it reaches, changed since it was last resolved.
    /// Files of one directory share their manifest, which one `walk` looks up on disk once.
    fn sync_manifest_for(&mut self, key: &str, walk: &mut DepsWalk) {
        let dir = Path::new(key).parent().unwrap_or(Path::new(""));
        let manifest_key = if let Some(known) = walk.manifests.get(dir) {
            known.clone()
        } else {
            let manifest = avocet_pkg::discover_manifest(dir).ok();
            let manifest_key = manifest.as_deref().map(path_to_key);
            if let Some(manifest) = manifest {
                let guards = self.sync_manifest(&manifest);
                walk.snapshots.extend(guards);
            }
            walk.manifests
                .insert(dir.to_path_buf(), manifest_key.clone());
            manifest_key
        };
        self.file_manifest.insert(key.to_string(), manifest_key);
    }

    /// Files each package entry of `manifest` under its package's module name, loading the
    /// dependencies from disk. A manifest that fails to resolve keeps path-based names and
    /// logs why (shown in the extension's output channel). Returns the locks that keep the
    /// sources of its Git dependencies unchanged; the server does not hold them while idle.
    fn sync_manifest(&mut self, manifest: &Path) -> avocet_pkg::SnapshotGuards {
        let manifest_key = path_to_key(manifest);
        if let Some(state) = self.manifests.get(&manifest_key) {
            let snapshots = state.workspace.as_ref().map(|w| &w.snapshots);
            let guards = snapshots.map(|s| s.lock()).unwrap_or_default();
            if snapshots.is_none_or(avocet_pkg::SnapshotUse::are_current)
                && state.stamps.iter().all(|(p, t)| modified(p) == *t)
            {
                return guards;
            }
        }
        let previous = self
            .manifests
            .remove(&manifest_key)
            .map(|s| s.entries)
            .unwrap_or_default();

        let mut stamps = vec![(manifest.to_path_buf(), modified(manifest))];
        let lockfile = manifest
            .parent()
            .unwrap_or(Path::new("."))
            .join(avocet_pkg::LOCKFILE_NAME);
        stamps.push((lockfile.clone(), modified(&lockfile)));
        let mut entries = Vec::new();
        let mut guards = avocet_pkg::SnapshotGuards::default();
        let workspace = match avocet_pkg::resolve_workspace_offline(manifest) {
            Ok(mut workspace) => {
                guards = workspace.snapshots.take_guards();
                self.reload_snapshot_files(&workspace);
                for pkg in &workspace.packages {
                    let pkg_manifest = &pkg.manifest_path;
                    if path_to_key(pkg_manifest) != manifest_key {
                        let stamp = modified(pkg_manifest);
                        stamps.push((pkg_manifest.clone(), stamp));
                    }
                    let key = path_to_key(&pkg.entry_file);
                    self.pin_module(&key, &pkg.entry_file, &pkg.module_name);
                    entries.push(key);
                }
                Some(workspace)
            }
            Err(err) => {
                eprintln!("avocet-lsp: {}: {err}", manifest.display());
                None
            }
        };

        self.manifests.insert(
            manifest_key,
            ManifestModules {
                stamps,
                entries: entries.clone(),
                workspace,
            },
        );
        for key in previous {
            let still_pinned = self.manifests.values().any(|m| m.entries.contains(&key));
            if !entries.contains(&key) && !still_pinned {
                self.pinned.remove(&key);
                self.set_module(&key, module_name_from_path(&key));
            }
        }
        guards
    }

    /// Reads the loaded files of Git dependencies again. A snapshot keeps its path when its tag
    /// is accepted at another commit.
    fn reload_snapshot_files(&mut self, workspace: &avocet_pkg::ResolvedWorkspace) {
        let roots: Vec<String> = workspace
            .packages
            .iter()
            .filter(|pkg| matches!(pkg.source, avocet_pkg::PackageSource::Git { .. }))
            .filter_map(|pkg| Some(format!("{}/", path_to_key(pkg.manifest_path.parent()?))))
            .collect();
        let loaded: Vec<String> = self
            .files
            .keys()
            .filter(|key| roots.iter().any(|root| key.starts_with(root)))
            .cloned()
            .collect();
        for key in loaded {
            if let Ok(text) = fs::read_to_string(&key) {
                self.upsert_uri(&path_to_uri(Path::new(&key)), text);
            }
        }
    }

    /// Fixes the module name of the file at `path`, loading it from disk if it is not open.
    fn pin_module(&mut self, key: &str, path: &Path, module: &str) {
        self.pinned.insert(key.to_string(), module.to_string());
        if self.files.contains_key(key) {
            self.set_module(key, module.to_string());
        } else if let Ok(text) = fs::read_to_string(path) {
            self.upsert_uri(&path_to_uri(path), text);
        }
    }

    /// Renames the module the file at `key` is `use`d by.
    fn set_module(&mut self, key: &str, module: String) {
        let Some(&vfile) = self.files.get(key) else {
            return;
        };
        let old = vfile.module(&self.db).clone();
        if old != module {
            if self.module_to_key.get(&old).is_some_and(|k| k == key) {
                self.module_to_key.remove(&old);
            }
            vfile.set_module(&mut self.db).to(module.clone());
            self.index_dirty = true;
        }
        self.register_module(module, key);
    }

    /// Files `key` under `module`, unless a manifest already gave that name to another file.
    fn register_module(&mut self, module: String, key: &str) {
        if let Some(existing) = self.module_to_key.get(&module)
            && existing != key
            && self.pinned.get(existing) == Some(&module)
            && self.pinned.get(key) != Some(&module)
        {
            return;
        }
        self.module_to_key.insert(module, key.to_string());
    }

    /// Outside a package, `use a.b` names the file `a/b.avo` beside the file using it (as in a
    /// single-file `avocet build`) or beside a directory above it. Loads it under that name.
    fn load_sibling_module(&mut self, file_key: &str, module: &str) -> Option<String> {
        let relative: PathBuf = module.split('.').collect();
        let mut dir = Path::new(file_key).parent();
        while let Some(d) = dir {
            let candidate = d.join(&relative).with_extension("avo");
            if candidate.is_file() {
                let key = path_to_key(&candidate);
                if !self.files.contains_key(&key) {
                    let text = fs::read_to_string(&candidate).ok()?;
                    self.upsert_uri(&path_to_uri(&candidate), text);
                }
                if !self.pinned.contains_key(&key) {
                    self.set_module(&key, module.to_string());
                }
                return Some(key);
            }
            dir = d.parent();
        }
        None
    }

    /// Runs the standard LSP `Content-Length` stdio loop until `exit` or EOF.
    pub fn serve_stdio<R: BufRead, W: Write>(
        &mut self,
        mut reader: R,
        mut writer: W,
    ) -> io::Result<()> {
        while let Some(msg) = read_lsp_message(&mut reader)? {
            let outgoing = self.handle_message(&msg);
            for out in outgoing {
                write_lsp_message(&mut writer, &out)?;
            }
            if self.exit_received {
                break;
            }
        }
        Ok(())
    }

    /// Processes a single incoming LSP JSON-RPC request or notification and returns all
    /// outgoing responses and server-initiated notifications (e.g. `publishDiagnostics`).
    pub fn handle_message(&mut self, msg: &Value) -> Vec<Value> {
        let id = msg.get("id").cloned();
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            return id
                .map(|req_id| vec![json_rpc_error(req_id, -32600, "Missing 'method' field")])
                .unwrap_or_default();
        };
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

        match method {
            "initialize" => {
                // Index all workspace folders. Older clients may only supply `rootUri`.
                if let Some(folders) = params.get("workspaceFolders").and_then(Value::as_array)
                    && !folders.is_empty()
                {
                    for folder in folders {
                        if let Some(furi) = folder.get("uri").and_then(Value::as_str) {
                            let p = uri_to_path_buf(furi);
                            if p.is_dir() {
                                let _ = self.load_workspace_dir(&p);
                            }
                        }
                    }
                } else if let Some(root_uri) = params.get("rootUri").and_then(Value::as_str) {
                    let root_path = uri_to_path_buf(root_uri);
                    if root_path.is_dir() {
                        let _ = self.load_workspace_dir(&root_path);
                    }
                }

                let result = json!({
                    "capabilities": {
                        "textDocumentSync": {
                            "openClose": true,
                            "change": 1,
                            "save": { "includeText": true }
                        },
                        "hoverProvider": true,
                        "definitionProvider": true,
                        "completionProvider": {
                            "triggerCharacters": [".", ":"]
                        },
                        "codeActionProvider": {
                            "codeActionKinds": ["quickfix"]
                        },
                        "codeLensProvider": {
                            "resolveProvider": false
                        },
                        "documentSymbolProvider": true,
                        "workspaceSymbolProvider": true,
                        "documentFormattingProvider": true,
                        "executeCommandProvider": {
                            "commands": ["avocet.runTest"]
                        }
                    },
                    "serverInfo": {
                        "name": "avocet-lsp",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                });
                id.map(|req_id| vec![json_rpc_ok(req_id, result)])
                    .unwrap_or_default()
            }
            "initialized" => Vec::new(),
            "shutdown" => {
                self.shutdown_requested = true;
                id.map(|req_id| vec![json_rpc_ok(req_id, Value::Null)])
                    .unwrap_or_default()
            }
            "exit" => {
                self.exit_received = true;
                Vec::new()
            }
            "textDocument/didOpen" => {
                if let Some(td) = params.get("textDocument")
                    && let (Some(uri), Some(text)) = (
                        td.get("uri").and_then(Value::as_str),
                        td.get("text").and_then(Value::as_str),
                    )
                {
                    self.upsert_uri(uri, text.to_string());
                    return vec![self.publish_diagnostics_for_uri(uri)];
                }
                Vec::new()
            }
            "textDocument/didChange" => {
                if let Some(uri) = params.pointer("/textDocument/uri").and_then(Value::as_str)
                    && let Some(changes) = params.get("contentChanges").and_then(Value::as_array)
                {
                    let key = uri_to_normalized_path(uri);
                    let mut current = self
                        .files
                        .get(&key)
                        .map(|vf| vf.text(&self.db).clone())
                        .unwrap_or_default();

                    for change in changes {
                        let Some(new_text) = change.get("text").and_then(Value::as_str) else {
                            continue;
                        };
                        if let Some(range_val) = change.get("range")
                            && let Ok(range) = serde_json::from_value::<LspRange>(range_val.clone())
                        {
                            let src = SourceFile::new(&key, current.clone());
                            let start_b = lsp_pos_to_byte_offset(&src, range.start);
                            let end_b = lsp_pos_to_byte_offset(&src, range.end).max(start_b);
                            current.replace_range(start_b..end_b, new_text);
                        } else {
                            current = new_text.to_string();
                        }
                    }

                    self.upsert_uri(uri, current);
                    return vec![self.publish_diagnostics_for_uri(uri)];
                }
                Vec::new()
            }
            "textDocument/didSave" => {
                if let Some(uri) = params.pointer("/textDocument/uri").and_then(Value::as_str) {
                    if let Some(text) = params.get("text").and_then(Value::as_str) {
                        self.upsert_uri(uri, text.to_string());
                    }
                    return vec![self.publish_diagnostics_for_uri(uri)];
                }
                Vec::new()
            }
            "textDocument/didClose" => {
                if let Some(uri) = params.pointer("/textDocument/uri").and_then(Value::as_str) {
                    let key = uri_to_normalized_path(uri);
                    self.last_diagnostics.remove(&key);
                    return vec![json_rpc_notification(
                        "textDocument/publishDiagnostics",
                        json!({ "uri": uri, "diagnostics": [] }),
                    )];
                }
                Vec::new()
            }
            "textDocument/hover" => {
                let Some(req_id) = id else { return Vec::new() };
                let result = self.handle_hover(&params).unwrap_or(Value::Null);
                vec![json_rpc_ok(req_id, result)]
            }
            "textDocument/definition" => {
                let Some(req_id) = id else { return Vec::new() };
                let result = self.handle_definition(&params).unwrap_or(Value::Null);
                vec![json_rpc_ok(req_id, result)]
            }
            "textDocument/completion" => {
                let Some(req_id) = id else { return Vec::new() };
                let items = self.handle_completion(&params);
                vec![json_rpc_ok(
                    req_id,
                    json!({
                        "isIncomplete": false,
                        "items": items
                    }),
                )]
            }
            "textDocument/codeAction" => {
                let Some(req_id) = id else { return Vec::new() };
                let actions = self.handle_code_action(&params);
                vec![json_rpc_ok(req_id, Value::Array(actions))]
            }
            "textDocument/codeLens" => {
                let Some(req_id) = id else { return Vec::new() };
                let lenses = self.handle_code_lens(&params);
                vec![json_rpc_ok(req_id, Value::Array(lenses))]
            }
            "textDocument/documentSymbol" => {
                let Some(req_id) = id else { return Vec::new() };
                let syms = self.handle_document_symbol(&params);
                vec![json_rpc_ok(req_id, Value::Array(syms))]
            }
            "workspace/symbol" => {
                let Some(req_id) = id else { return Vec::new() };
                let Some(query) = params.get("query").and_then(Value::as_str) else {
                    return vec![json_rpc_error(
                        req_id,
                        -32602,
                        "Expected a symbol query string",
                    )];
                };
                let symbols = self.handle_workspace_symbol(query);
                vec![json_rpc_ok(req_id, Value::Array(symbols))]
            }
            "textDocument/formatting" => {
                let Some(req_id) = id else { return Vec::new() };
                let edits = self.handle_formatting(&params);
                vec![json_rpc_ok(req_id, Value::Array(edits))]
            }
            "workspace/executeCommand" => {
                let Some(req_id) = id else { return Vec::new() };
                self.handle_execute_command(req_id, &params)
            }
            other => {
                if let Some(req_id) = id {
                    vec![json_rpc_error(
                        req_id,
                        -32601,
                        format!("Method not found: '{other}'"),
                    )]
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn upsert_uri(&mut self, uri: &str, content: String) -> VirtualFile {
        let key = uri_to_normalized_path(uri);
        self.key_to_uri
            .insert(key.clone(), path_to_uri(Path::new(&key)));
        if let Some(&vfile) = self.files.get(&key) {
            if vfile.text(&self.db) != &content {
                vfile.set_text(&mut self.db).to(content);
                self.index_dirty = true;
            }
            vfile
        } else {
            let mod_name = match self.pinned.get(&key) {
                Some(name) => name.clone(),
                None => module_name_from_path(&key),
            };
            let vfile = VirtualFile::new(&self.db, key.clone(), content, mod_name.clone());
            self.files.insert(key.clone(), vfile);
            self.register_module(mod_name, &key);
            self.index_dirty = true;
            vfile
        }
    }

    fn ensure_uri_loaded(&mut self, uri: &str) -> Option<(String, VirtualFile)> {
        let key = uri_to_normalized_path(uri);
        if let Some(&vfile) = self.files.get(&key) {
            return Some((key, vfile));
        }
        let disk = uri_to_path_buf(uri);
        if disk.is_file()
            && let Ok(content) = fs::read_to_string(&disk)
        {
            let vfile = self.upsert_uri(uri, content);
            return Some((key, vfile));
        }
        None
    }

    /// Prepares the dependency input of `vfile` and of every file it reaches through `use`.
    fn deps_for(&mut self, vfile: VirtualFile) -> VirtualDeps {
        self.deps_in_walk(vfile, &mut DepsWalk::default())
    }

    /// [`Self::deps_for`] that prepares each file once for all calls sharing `walk`.
    fn deps_in_walk(&mut self, vfile: VirtualFile, walk: &mut DepsWalk) -> VirtualDeps {
        if !walk.prepared.contains_key(&vfile) {
            self.prepare_deps(vfile, walk);
        }
        walk.prepared[&vfile]
    }

    /// Prepares dependencies before the files that `use` them, so each input is stored once with
    /// the inputs of its imports. Files that import each other (or themselves) form a group
    /// (Tarjan's strongly connected components); imports inside a group are recorded as cyclic
    /// import errors instead of `VirtualImport` edges, which keeps the inputs acyclic and the
    /// same whichever file the walk starts from. Returns the lowest visit number `file` reaches
    /// among the open files.
    fn prepare_deps(&mut self, file: VirtualFile, walk: &mut DepsWalk) -> usize {
        let key = file.path(&self.db).clone();
        if let Some(prepared) = self.package_deps_for(&key, file, walk) {
            walk.prepared.extend(prepared.modules);
            walk.prepared.insert(file, prepared.root);
            return usize::MAX;
        }
        let number = walk.visited.len();
        walk.visited.insert(file, number);
        let position = walk.open.len();
        walk.open.push((file, Vec::new()));
        let imports = self.local_imports(&key, file);
        let mut lowest = number;
        for &(_, dep) in &imports {
            if walk.prepared.contains_key(&dep) {
                continue;
            }
            let reached = match walk.visited.get(&dep) {
                Some(&open) => open,
                None => self.prepare_deps(dep, walk),
            };
            lowest = lowest.min(reached);
        }
        walk.open[position].1 = imports;
        if lowest == number {
            let mut group = Vec::new();
            for (member, imports) in walk.open.split_off(position) {
                let mut resolved_imports = Vec::new();
                let mut errors = Vec::new();
                for (written, dep_file) in imports {
                    if let Some(&dep_deps) = walk.prepared.get(&dep_file) {
                        resolved_imports.push(VirtualImport {
                            written,
                            file: dep_file,
                            deps: dep_deps,
                        });
                    } else {
                        let reason = format!("Cyclic import of module '{written}'.");
                        errors.push((written, reason.into()));
                    }
                }
                let deps = update_virtual_deps(
                    &mut self.db,
                    &mut self.file_deps,
                    member,
                    resolved_imports,
                    errors,
                    Vec::new(),
                );
                group.push((member, deps));
            }
            walk.prepared.extend(group);
        }
        lowest
    }

    /// Prepares the dependencies of a file that belongs to a resolved package.
    fn package_deps_for(
        &mut self,
        file_key: &str,
        vfile: VirtualFile,
        walk: &mut DepsWalk,
    ) -> Option<PreparedPackageDeps> {
        self.sync_manifest_for(file_key, walk);
        if let Some(Some(manifest_key)) = self.file_manifest.get(file_key)
            && let Some(workspace) = self
                .manifests
                .get(manifest_key)
                .and_then(|m| m.workspace.as_ref())
            && let Some(owner) = workspace
                .packages
                .iter()
                .find(|pkg| path_to_key(&pkg.manifest_path) == *manifest_key)
        {
            if let Some(name) = owner.module_name_for_file(Path::new(file_key))
                && vfile.module(&self.db) != &name
            {
                vfile.set_module(&mut self.db).to(name);
                self.index_dirty = true;
            }
            return Some(prepare_package_deps_all(
                &mut self.db,
                &mut self.file_deps,
                workspace,
                owner,
                vfile,
                |db, module| {
                    let key = path_to_key(&module.path);
                    if let Some(&file) = self.files.get(&key) {
                        if file.module(db) != &module.name {
                            file.set_module(db).to(module.name);
                            self.index_dirty = true;
                        }
                        return Ok(file);
                    }
                    let text = fs::read_to_string(&module.path).map_err(|err| {
                        format!("Failed to read '{}': {err}", module.path.display())
                    })?;
                    let file = VirtualFile::new(db, key.clone(), text, module.name);
                    self.key_to_uri
                        .insert(key.clone(), path_to_uri(&module.path));
                    self.files.insert(key, file);
                    self.index_dirty = true;
                    Ok(file)
                },
            ));
        }
        None
    }

    /// The files that `vfile`, which belongs to no resolved package, imports.
    fn local_imports(&mut self, file_key: &str, vfile: VirtualFile) -> Vec<(String, VirtualFile)> {
        let parsed = parse_virtual_file(&self.db, vfile);
        let outside_package = matches!(self.file_manifest.get(file_key), Some(None));
        let mut resolved = Vec::new();
        for imp in &parsed.imports {
            // Workspace indexing can discover std reference sources. Built-in imports
            // still use the compiler's standard-library semantics.
            if imp == "std" || imp.starts_with("std.") || imp.contains(':') {
                continue;
            }
            let dep_key = match self.module_to_key.get(imp) {
                Some(k) if outside_package => Some(k.clone()),
                None if outside_package => self.load_sibling_module(file_key, imp),
                _ => None,
            };
            if let Some(dep_key) = dep_key
                && let Some(&dep_vf) = self.files.get(&dep_key)
            {
                resolved.push((imp.clone(), dep_vf));
            }
        }
        resolved
    }

    fn project_index(&mut self) -> Arc<ProjectSymbolIndex> {
        if !self.index_dirty
            && let Some(idx) = &self.cached_index
        {
            return Arc::clone(idx);
        }

        // Cleared first: a module loaded while indexing (a sibling file) marks it dirty again.
        self.index_dirty = false;
        let mut keys: Vec<String> = self.files.keys().cloned().collect();
        keys.sort();
        let mut mods: Vec<Arc<ModuleIndex>> = Vec::with_capacity(keys.len());
        let mut walk = DepsWalk::default();
        for key in keys {
            if let Some(&vfile) = self.files.get(&key) {
                let vdeps = self.deps_in_walk(vfile, &mut walk);
                mods.push(index_virtual_file(&self.db, vfile, vdeps));
            }
        }

        let idx = Arc::new(ProjectSymbolIndex::build(&mods));
        self.cached_index = Some(Arc::clone(&idx));
        idx
    }

    fn resolve_uri_for_key(&self, file_key: &str) -> String {
        self.key_to_uri
            .get(&path_to_key(Path::new(file_key)))
            .cloned()
            .unwrap_or_else(|| path_to_uri(Path::new(file_key)))
    }

    /// URI and, when loaded, text of a file that a diagnostic of another file points into.
    fn related_file(&self, file_key: &str) -> RelatedFile {
        let key = path_to_key(Path::new(file_key));
        RelatedFile {
            uri: self.resolve_uri_for_key(file_key),
            source: self
                .files
                .get(&key)
                .map(|vfile| SourceFile::new(file_key, vfile.text(&self.db).clone())),
        }
    }

    /// Returns `Some("std.<stem>")` when `key` is a standard library declaration file
    /// (`.../stdlib/std/<stem>.avo`) outside any user `Avocet.toml` package.
    fn stdlib_declaration_module(&self, key: &str) -> Option<String> {
        let path = Path::new(key);
        if path.extension().and_then(|s| s.to_str()) != Some("avo") {
            return None;
        }
        let stem = path.file_stem()?.to_str()?;
        if stem.is_empty() {
            return None;
        }
        let std_dir = path.parent()?;
        if std_dir.file_name().and_then(|s| s.to_str()) != Some("std") {
            return None;
        }
        let stdlib_dir = std_dir.parent()?;
        if stdlib_dir.file_name().and_then(|s| s.to_str()) != Some("stdlib") {
            return None;
        }
        if avocet_pkg::discover_manifest(std_dir).is_ok() {
            return None;
        }
        Some(format!("std.{stem}"))
    }

    /// Collects all sibling `stdlib/std/*.avo` files from disk and open LSP buffers,
    /// keyed by `"std.<stem>"` -> `(file_key, text)`. Open buffers take precedence over disk.
    fn stdlib_sibling_files(&self, key: &str) -> BTreeMap<String, (String, String)> {
        let mut siblings = BTreeMap::new();
        let Some(std_dir) = Path::new(key).parent() else {
            return siblings;
        };
        if let Ok(entries) = fs::read_dir(std_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some("avo") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let sibling_key = path_to_key(&path);
                let text = self
                    .files
                    .get(&sibling_key)
                    .map(|vf| vf.text(&self.db).clone())
                    .or_else(|| fs::read_to_string(&path).ok());
                if let Some(text) = text {
                    siblings.insert(format!("std.{stem}"), (sibling_key, text));
                }
            }
        }
        let std_dir_key = path_to_key(std_dir);
        for (other_key, &other_file) in &self.files {
            let other_path = Path::new(other_key);
            if other_path.extension().and_then(|s| s.to_str()) != Some("avo") {
                continue;
            }
            let Some(other_parent) = other_path.parent() else {
                continue;
            };
            if path_to_key(other_parent) != std_dir_key {
                continue;
            }
            if let Some(other_stem) = other_path.file_stem().and_then(|s| s.to_str()) {
                siblings.insert(
                    format!("std.{other_stem}"),
                    (other_key.clone(), other_file.text(&self.db).clone()),
                );
            }
        }
        siblings
    }

    /// Builds the full `std.*` declaration source set for checking a `stdlib/std/*.avo` buffer,
    /// using embedded declarations as a baseline overlaid with sibling files and live buffers.
    fn stdlib_declaration_sources(
        &self,
        key: &str,
        module_name: &str,
        vfile: VirtualFile,
    ) -> Vec<(String, SourceFile)> {
        let mut sources: BTreeMap<String, SourceFile> =
            avocet_hir::stdlib::embedded_sources().into_iter().collect();
        for (sibling_mod, (sibling_key, text)) in self.stdlib_sibling_files(key) {
            sources.insert(sibling_mod, SourceFile::new(sibling_key, text));
        }
        sources.insert(
            module_name.to_string(),
            SourceFile::new(key.to_string(), vfile.text(&self.db).clone()),
        );
        sources.into_iter().collect()
    }

    /// Checks an open document. Standard library declaration files (`stdlib/std/*.avo`) are
    /// validated through the standard library declaration catalog and contract checker instead
    /// of user-code lowering. A diagnostic that a user document causes in a module it uses, by
    /// the types it calls a generic function with, is shown at the `use` that leads there and
    /// keeps its own location as related information: the protocol places every diagnostic of a
    /// document inside that document.
    fn check_document(&self, file: VirtualFile, deps: VirtualDeps) -> Vec<Diagnostic> {
        let key = file.path(&self.db);
        if let Some(module_name) = self.stdlib_declaration_module(key) {
            let sources = self.stdlib_declaration_sources(key, &module_name, file);
            return avocet_hir::stdlib::check_module_declarations(&module_name, sources).1;
        }
        let mut diagnostics = check_virtual_file(&self.db, file, deps).diagnostics;
        for diagnostic in &mut diagnostics {
            let Some(elsewhere) = diagnostic
                .spans
                .first()
                .map(|span| span.file.clone())
                .filter(|path| path != file.path(&self.db))
            else {
                continue;
            };
            let leads_there = |dep: &&VirtualImport| {
                module_closure(&self.db, dep.file, dep.deps)
                    .iter()
                    .any(|(module, _)| *module.path(&self.db) == elsewhere)
            };
            let Some(import) = deps.imports(&self.db).iter().find(leads_there) else {
                continue;
            };
            let program = parse_virtual_file(&self.db, file).program;
            let Some(span) = program.items.iter().find_map(|item| match item {
                avocet_parser::Item::Use(decl) if decl.foreign.is_none() => {
                    let names = decl.path.segments.iter().map(|s| s.name.as_str());
                    (names.collect::<Vec<_>>().join(".") == import.written).then_some(decl.span)
                }
                _ => None,
            }) else {
                continue;
            };
            for span in &mut diagnostic.spans {
                span.role = SpanRole::Secondary;
            }
            let source = SourceFile::new(file.path(&self.db).clone(), file.text(&self.db).clone());
            let at_import = source.diagnostic_span(span, SpanRole::Primary, None, true);
            diagnostic.spans.insert(0, at_import);
        }
        diagnostics
    }

    fn publish_diagnostics_for_uri(&mut self, uri: &str) -> Value {
        let Some((key, vfile)) = self.ensure_uri_loaded(uri) else {
            return json_rpc_notification(
                "textDocument/publishDiagnostics",
                json!({ "uri": uri, "diagnostics": [] }),
            );
        };
        let vdeps = self.deps_for(vfile);
        let diagnostics = self.check_document(vfile, vdeps);
        let source = SourceFile::new(&key, vfile.text(&self.db).clone());
        let lsp_diags = to_lsp_diagnostics(uri, &source, &diagnostics, |f| self.related_file(f));
        self.last_diagnostics.insert(key, diagnostics);

        json_rpc_notification(
            "textDocument/publishDiagnostics",
            json!({
                "uri": uri,
                "diagnostics": lsp_diags
            }),
        )
    }

    fn handle_hover(&mut self, params: &Value) -> Option<Value> {
        let uri = params.pointer("/textDocument/uri")?.as_str()?;
        let pos: LspPosition = serde_json::from_value(params.get("position")?.clone()).ok()?;
        let (key, vfile) = self.ensure_uri_loaded(uri)?;
        if let Some(module_name) = self.stdlib_declaration_module(&key) {
            let parsed = parse_virtual_file(&self.db, vfile);
            let project_index = self.project_index();
            let source = SourceFile::new(&key, vfile.text(&self.db).clone());
            return build_stdlib_hover(&source, &parsed.program, &module_name, &project_index, pos);
        }
        let vdeps = self.deps_for(vfile);
        let analyzed = analyze_virtual_file(&self.db, vfile, vdeps);
        let parsed = parse_virtual_file(&self.db, vfile);
        let mod_index = index_virtual_file(&self.db, vfile, vdeps);
        let project_index = self.project_index();
        let source = SourceFile::new(&key, vfile.text(&self.db).clone());

        build_hover(
            &source,
            &analyzed.hir_program,
            &mod_index,
            &project_index,
            &parsed.program,
            pos,
        )
    }

    fn handle_definition(&mut self, params: &Value) -> Option<Value> {
        let uri = params.pointer("/textDocument/uri")?.as_str()?;
        let pos: LspPosition = serde_json::from_value(params.get("position")?.clone()).ok()?;
        let (key, vfile) = self.ensure_uri_loaded(uri)?;
        if let Some(module_name) = self.stdlib_declaration_module(&key) {
            let parsed = parse_virtual_file(&self.db, vfile);
            let source = SourceFile::new(&key, vfile.text(&self.db).clone());
            let query = stdlib_definition_query(&source, &parsed.program, pos)?;
            let siblings = self.stdlib_sibling_files(&key);
            match query {
                StdlibDefinitionQuery::Module(target_mod) => {
                    let (target_key, _) = siblings.get(&target_mod)?;
                    return Some(location_json(
                        &self.resolve_uri_for_key(target_key),
                        LspRange::default(),
                    ));
                }
                StdlibDefinitionQuery::Qualified { module, name } => {
                    if module == module_name {
                        let span = find_stdlib_item_span(&parsed.program, &name, false)?;
                        return Some(location_json(uri, byte_span_to_lsp_range(&source, span)));
                    }
                    let (target_key, target_text) = siblings.get(&module)?;
                    let target_source = SourceFile::new(target_key, target_text.clone());
                    let target_parsed = avocet_parser::parse(&target_source);
                    let span = find_stdlib_item_span(&target_parsed.program, &name, false)?;
                    return Some(location_json(
                        &self.resolve_uri_for_key(target_key),
                        byte_span_to_lsp_range(&target_source, span),
                    ));
                }
                StdlibDefinitionQuery::Unqualified(name) => {
                    if let Some(span) = find_stdlib_item_span(&parsed.program, &name, false) {
                        return Some(location_json(uri, byte_span_to_lsp_range(&source, span)));
                    }
                    for (sibling_mod, (target_key, target_text)) in &siblings {
                        if sibling_mod == &module_name {
                            continue;
                        }
                        let target_source = SourceFile::new(target_key, target_text.clone());
                        let target_parsed = avocet_parser::parse(&target_source);
                        if let Some(span) =
                            find_stdlib_item_span(&target_parsed.program, &name, true)
                        {
                            return Some(location_json(
                                &self.resolve_uri_for_key(target_key),
                                byte_span_to_lsp_range(&target_source, span),
                            ));
                        }
                    }
                    return None;
                }
            }
        }
        let vdeps = self.deps_for(vfile);
        let source = SourceFile::new(&key, vfile.text(&self.db).clone());
        let offset = lsp_pos_to_byte_offset(&source, pos);
        let deps = vdeps.imports(&self.db);

        let parsed = parse_virtual_file(&self.db, vfile);
        if let Some(import) = parsed.program.items.iter().find_map(|item| match item {
            avocet_parser::Item::Use(import)
                if (import.span.start..=import.span.end).contains(&offset) =>
            {
                Some(import)
            }
            _ => None,
        }) {
            if import.foreign.is_some() {
                return None;
            }
            let written = import
                .path
                .segments
                .iter()
                .map(|segment| segment.name.as_str())
                .collect::<Vec<_>>()
                .join(".");
            let target = deps.iter().find(|dep| dep.written == written)?;
            let uri = self.resolve_uri_for_key(target.file.path(&self.db));
            return Some(location_json(&uri, LspRange::default()));
        }

        let definitions = definition_sites(&self.db, vfile, vdeps);
        let definition = definitions
            .iter()
            .find(|site| (site.reference.start..site.reference.end).contains(&offset))
            .or_else(|| definitions.iter().find(|site| site.reference.end == offset))?;
        let Some(module) = &definition.module else {
            return Some(location_json(
                uri,
                byte_span_to_lsp_range(&source, definition.declaration),
            ));
        };
        let target = deps
            .iter()
            .rfind(|dep| dep.file.module(&self.db) == module)?
            .file;
        let target_key = target.path(&self.db);
        let target_source = SourceFile::new(target_key, target.text(&self.db).clone());
        Some(location_json(
            &self.resolve_uri_for_key(target_key),
            byte_span_to_lsp_range(&target_source, definition.declaration),
        ))
    }

    fn handle_completion(&mut self, params: &Value) -> Vec<Value> {
        let Some(uri) = params.pointer("/textDocument/uri").and_then(Value::as_str) else {
            return Vec::new();
        };
        let Ok(pos) = params
            .get("position")
            .cloned()
            .map(serde_json::from_value::<LspPosition>)
            .transpose()
        else {
            return Vec::new();
        };
        let Some(pos) = pos else {
            return Vec::new();
        };
        let Some((key, vfile)) = self.ensure_uri_loaded(uri) else {
            return Vec::new();
        };
        if let Some(module_name) = self.stdlib_declaration_module(&key) {
            let parsed = parse_virtual_file(&self.db, vfile);
            let project_index = self.project_index();
            let source = SourceFile::new(&key, vfile.text(&self.db).clone());
            return build_stdlib_completion(
                &source,
                &parsed.program,
                &module_name,
                &project_index,
                pos,
            );
        }
        let vdeps = self.deps_for(vfile);
        let analyzed = analyze_virtual_file(&self.db, vfile, vdeps);
        let mod_index = index_virtual_file(&self.db, vfile, vdeps);
        let project_index = self.project_index();
        let source = SourceFile::new(&key, vfile.text(&self.db).clone());

        build_completion(
            &source,
            &analyzed.hir_program,
            &mod_index,
            &project_index,
            pos,
        )
    }

    fn handle_code_action(&mut self, params: &Value) -> Vec<Value> {
        let Some(uri) = params.pointer("/textDocument/uri").and_then(Value::as_str) else {
            return Vec::new();
        };
        let range = params
            .get("range")
            .cloned()
            .and_then(|v| serde_json::from_value::<LspRange>(v).ok())
            .unwrap_or_default();
        let Some((key, vfile)) = self.ensure_uri_loaded(uri) else {
            return Vec::new();
        };

        let diags = if let Some(cached) = self.last_diagnostics.get(&key) {
            cached.clone()
        } else {
            let vdeps = self.deps_for(vfile);
            let diagnostics = self.check_document(vfile, vdeps);
            self.last_diagnostics
                .insert(key.clone(), diagnostics.clone());
            diagnostics
        };
        let source = SourceFile::new(&key, vfile.text(&self.db).clone());

        build_code_actions(uri, &source, &diags, range, |f| self.related_file(f))
    }

    fn handle_code_lens(&mut self, params: &Value) -> Vec<Value> {
        let Some(uri) = params.pointer("/textDocument/uri").and_then(Value::as_str) else {
            return Vec::new();
        };
        let Some((key, vfile)) = self.ensure_uri_loaded(uri) else {
            return Vec::new();
        };
        let parsed = parse_virtual_file(&self.db, vfile);
        let source = SourceFile::new(&key, vfile.text(&self.db).clone());
        build_code_lenses(uri, &source, &parsed.program)
    }

    fn handle_document_symbol(&mut self, params: &Value) -> Vec<Value> {
        let Some(uri) = params.pointer("/textDocument/uri").and_then(Value::as_str) else {
            return Vec::new();
        };
        let Some((key, vfile)) = self.ensure_uri_loaded(uri) else {
            return Vec::new();
        };
        let parsed = parse_virtual_file(&self.db, vfile);
        let source = SourceFile::new(&key, vfile.text(&self.db).clone());
        if self.stdlib_declaration_module(&key).is_some() {
            return build_stdlib_document_symbols(&source, &parsed.program);
        }
        let vdeps = self.deps_for(vfile);
        let mod_index = index_virtual_file(&self.db, vfile, vdeps);
        build_document_symbols(&source, &mod_index, &parsed.program)
    }

    fn handle_workspace_symbol(&mut self, query: &str) -> Vec<Value> {
        let index = self.project_index();
        let query = query.trim().to_lowercase();
        let query: Vec<char> = query.chars().filter(|ch| !ch.is_whitespace()).collect();
        let mut sources = HashMap::new();
        index
            .workspace_symbols()
            .filter_map(|symbol| {
                // Match the typed characters in order so abbreviated names remain searchable.
                let name = symbol.qualified_name.to_lowercase();
                let mut chars = name.chars();
                if !query
                    .iter()
                    .all(|ch| chars.any(|candidate| candidate == *ch))
                {
                    return None;
                }
                let file = self.files.get(&symbol.file)?;
                let source = sources
                    .entry(symbol.file.as_str())
                    .or_insert_with(|| SourceFile::new(&symbol.file, file.text(&self.db).clone()));
                let uri = self.resolve_uri_for_key(&symbol.file);
                Some(json!({
                    "name": symbol.name,
                    "kind": lsp_symbol_kind(symbol.kind),
                    "containerName": symbol.module,
                    "location": location_json(&uri, byte_span_to_lsp_range(source, symbol.span)),
                }))
            })
            .collect()
    }

    fn handle_formatting(&mut self, params: &Value) -> Vec<Value> {
        let Some(uri) = params.pointer("/textDocument/uri").and_then(Value::as_str) else {
            return Vec::new();
        };
        let Some((key, vfile)) = self.ensure_uri_loaded(uri) else {
            return Vec::new();
        };
        let source = SourceFile::new(&key, vfile.text(&self.db).clone());
        build_formatting_edits(&source)
    }

    fn handle_execute_command(&mut self, req_id: Value, params: &Value) -> Vec<Value> {
        let Some(cmd) = params.get("command").and_then(Value::as_str) else {
            return vec![json_rpc_error(req_id, -32602, "Missing command")];
        };
        if cmd != "avocet.runTest" {
            return vec![json_rpc_error(
                req_id,
                -32601,
                format!("Unknown LSP command: '{cmd}'"),
            )];
        }

        let args = params
            .get("arguments")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let Some(uri) = args.first().and_then(Value::as_str) else {
            return vec![json_rpc_error(
                req_id,
                -32602,
                "avocet.runTest requires [uri, test_name?]",
            )];
        };
        let filter = args.get(1).and_then(Value::as_str);

        let Some((_, vfile)) = self.ensure_uri_loaded(uri) else {
            return vec![json_rpc_error(
                req_id,
                -32602,
                format!("Document not loaded: '{uri}'"),
            )];
        };
        let vdeps = self.deps_for(vfile);
        let checked = check_front_end(&self.db, vfile, vdeps);
        if checked.has_errors() {
            let errors = AiJsonReport::from_diagnostics(checked.diagnostics)
                .summary
                .errors;
            let key = vfile.path(&self.db);
            let msg = format!("Avocet test aborted: {errors} compile error(s) in '{key}'.");
            return vec![
                json_rpc_notification("window/showMessage", json!({ "type": 1, "message": msg })),
                json_rpc_ok(
                    req_id,
                    json!({ "status": "error", "passed": 0, "failed": errors }),
                ),
            ];
        }
        match run_file_tests(&self.db, vfile, vdeps, filter) {
            Ok(run) => {
                let passed = run.passed_count();
                let failed = run.failed_count();
                let status = if failed == 0 { "ok" } else { "error" };
                let msg_type = if failed == 0 { 3 } else { 1 };
                let msg = format!(
                    "Avocet test {}: {} passed, {} failed ({:.2} ms)",
                    filter.unwrap_or("all"),
                    passed,
                    failed,
                    run.total_ms
                );
                vec![
                    json_rpc_notification(
                        "window/showMessage",
                        json!({ "type": msg_type, "message": msg }),
                    ),
                    json_rpc_ok(
                        req_id,
                        json!({
                            "status": status,
                            "passed": passed,
                            "failed": failed,
                            "total_ms": (run.total_ms * 100.0).round() / 100.0,
                            "outcomes": run.outcomes
                        }),
                    ),
                ]
            }
            Err(err) => vec![json_rpc_error(
                req_id,
                -32603,
                format!("Cranelift JIT execution error: {err}"),
            )],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(lsp: &mut LspServer, name: &str, text: &str) -> Vec<Value> {
        lsp.handle_message(&json!({
            "method": "textDocument/didOpen",
            "params": { "textDocument": { "uri": uri(name), "text": text } }
        }))
    }

    fn change(lsp: &mut LspServer, name: &str, text: &str) -> Vec<Value> {
        lsp.handle_message(&json!({
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": uri(name) },
                "contentChanges": [{ "text": text }]
            }
        }))
    }

    fn hover(lsp: &mut LspServer, name: &str) {
        lsp.handle_message(&json!({
            "id": 1,
            "method": "textDocument/hover",
            "params": {
                "textDocument": { "uri": uri(name) },
                "position": { "line": 2, "character": 8 }
            }
        }));
    }

    fn uri(name: &str) -> String {
        format!("file:///avocet_lsp_inputs/{name}.avo")
    }

    /// The number of Salsa inputs changed so far: each change starts a revision.
    fn revision(lsp: &LspServer) -> usize {
        let revision = salsa::plumbing::current_revision(&lsp.db);
        format!("{revision:?}")[1..].parse().unwrap()
    }

    /// The inputs each file imports, by path.
    fn stored_deps(lsp: &LspServer) -> Vec<(String, Vec<VirtualDeps>)> {
        let mut stored: Vec<_> = lsp
            .file_deps
            .iter()
            .map(|(key, deps)| {
                let imports = deps.imports(&lsp.db).iter().map(|dep| dep.deps).collect();
                (key.clone(), imports)
            })
            .collect();
        stored.sort_by(|a, b| a.0.cmp(&b.0));
        stored
    }

    #[test]
    fn an_edit_changes_only_the_edited_text_input() {
        let mut lsp = LspServer::new();
        let main = "use mid\nuse lib\npub fn main() { println(mid.make().v + lib.N) }\n";
        open(
            &mut lsp,
            "lib",
            "pub const N: i64 = 1\npub struct Acc { pub v: i64 }\n",
        );
        open(
            &mut lsp,
            "mid",
            "use lib\npub fn make() -> lib.Acc { return lib.Acc { v: 1 } }\n",
        );
        open(&mut lsp, "main", main);
        hover(&mut lsp, "main");

        for step in 0..3 {
            let before = revision(&lsp);
            change(
                &mut lsp,
                "main",
                &main.replace(".v +", &format!(".v + {step} +")),
            );
            hover(&mut lsp, "main");
            hover(&mut lsp, "mid");
            lsp.project_index();
            assert_eq!(revision(&lsp) - before, 1, "only the text of 'main'");
        }
    }

    /// The CLI rejects these files. The server must neither recurse forever nor store inputs
    /// that depend on which file was asked about, and must report `E4002` at the cyclic `use`.
    #[test]
    fn files_that_import_each_other_have_one_stable_form() {
        let mut lsp = LspServer::new();
        open(&mut lsp, "leaf", "pub fn one() -> i64 { return 1 }\n");
        let a_diags = open(
            &mut lsp,
            "a",
            "use b\nuse leaf\npub fn fa(n: i64) -> i64 { return b.fb(n) + leaf.one() }\n",
        );
        let b_diags = open(
            &mut lsp,
            "b",
            "use a\nuse leaf\npub fn fb(n: i64) -> i64 { return a.fa(n) + leaf.one() }\n",
        );
        open(
            &mut lsp,
            "main",
            "use a\n\npub fn main() { println(a.fa(1)) }\n",
        );
        assert!(
            b_diags[0]["params"]["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "E4002"
                    && d["range"]["start"] == json!({"line": 0, "character": 4})),
            "{b_diags:?}"
        );
        assert!(
            !a_diags[0]["params"]["diagnostics"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        for name in ["main", "a", "b"] {
            hover(&mut lsp, name);
        }
        let (before, stored) = (revision(&lsp), stored_deps(&lsp));
        for name in ["b", "main", "a", "leaf", "b"] {
            hover(&mut lsp, name);
            let file = lsp.files[&uri_to_normalized_path(&uri(name))];
            let deps = lsp.deps_for(file);
            let checked = check_virtual_file(&lsp.db, file, deps);
            if matches!(name, "a" | "b") {
                assert!(
                    checked.diagnostics.iter().all(|d| d.code != "E4017"),
                    "{name}: {:?}",
                    checked.diagnostics
                );
                assert!(
                    checked.diagnostics.iter().any(|d| d.code == "E4002"
                        && d.spans[0].line == 1
                        && d.spans[0].col_start == 5),
                    "{name}: {:?}",
                    checked.diagnostics
                );
            }
        }
        assert_eq!(revision(&lsp), before);
        assert_eq!(stored_deps(&lsp), stored);
        for (key, imports) in stored {
            let expected = match key.rsplit('/').next().unwrap() {
                "a.avo" | "b.avo" | "main.avo" => 1,
                _ => 0,
            };
            assert_eq!(imports.len(), expected, "{key}");
            let errors = lsp.file_deps[&key].errors(&lsp.db);
            match key.rsplit('/').next().unwrap() {
                "a.avo" => assert_eq!(errors.len(), 1, "{key}: {errors:?}"),
                "b.avo" => assert_eq!(errors.len(), 1, "{key}: {errors:?}"),
                _ => assert!(errors.is_empty(), "{key}: {errors:?}"),
            }
        }
    }

    #[test]
    fn cyclic_imports_report_e4002_and_update_on_edit() {
        let diag_array = |messages: &[Value]| {
            messages[0]["params"]["diagnostics"]
                .as_array()
                .unwrap()
                .clone()
        };
        let assert_e4002_at_use = |diags: &[Value], label: &str| {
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

        // 1. Self-import outside a package.
        let mut self_lsp = LspServer::new();
        let diags = diag_array(&open(
            &mut self_lsp,
            "self_mod",
            "use self_mod\npub fn f(n: i64) -> i64 { return self_mod.f(n) }\n",
        ));
        assert_e4002_at_use(&diags, "self_mod");

        // 2. Three-file cycle outside a package: a -> b -> c -> a.
        let mut three_lsp = LspServer::new();
        open(
            &mut three_lsp,
            "a",
            "use b\npub fn fa(n: i64) -> i64 { return b.fb(n) }\n",
        );
        open(
            &mut three_lsp,
            "b",
            "use c\npub fn fb(n: i64) -> i64 { return c.fc(n) }\n",
        );
        let c_diags = diag_array(&open(
            &mut three_lsp,
            "c",
            "use a\npub fn fc(n: i64) -> i64 { return a.fa(n) }\n",
        ));
        assert_e4002_at_use(&c_diags, "c");
        for (name, text) in [
            ("a", "use b\npub fn fa(n: i64) -> i64 { return b.fb(n) }\n"),
            ("b", "use c\npub fn fb(n: i64) -> i64 { return c.fc(n) }\n"),
        ] {
            let diags = diag_array(&change(&mut three_lsp, name, text));
            assert_e4002_at_use(&diags, name);
        }

        // 3. Edit to create and break a two-file cycle without changing unrelated inputs.
        let mut edit_lsp = LspServer::new();
        let unrelated = "pub fn square(x: i64) -> i64 { return x * x }\n";
        let a_clean = "pub fn fa(n: i64) -> i64 { return n + 1 }\n";
        let a_cyclic = "use b\npub fn fa(n: i64) -> i64 { return b.fb(n) }\n";
        let b_src = "use a\npub fn fb(n: i64) -> i64 { return a.fa(n) }\n";

        assert!(diag_array(&open(&mut edit_lsp, "unrelated", unrelated)).is_empty());
        assert!(diag_array(&open(&mut edit_lsp, "a", a_clean)).is_empty());
        assert!(diag_array(&open(&mut edit_lsp, "b", b_src)).is_empty());

        let unrelated_key = uri_to_normalized_path(&uri("unrelated"));
        let unrelated_deps = edit_lsp.file_deps[&unrelated_key];

        // Create cycle by editing `a`.
        assert_e4002_at_use(
            &diag_array(&change(&mut edit_lsp, "a", a_cyclic)),
            "a cyclic",
        );
        assert_e4002_at_use(&diag_array(&change(&mut edit_lsp, "b", b_src)), "b cyclic");

        // Break cycle by editing `a`.
        assert!(diag_array(&change(&mut edit_lsp, "a", a_clean)).is_empty());
        assert!(diag_array(&change(&mut edit_lsp, "b", b_src)).is_empty());

        // Unrelated module's `VirtualDeps` stayed intact and causes zero revisions on hover.
        assert_eq!(edit_lsp.file_deps[&unrelated_key], unrelated_deps);
        let before = revision(&edit_lsp);
        hover(&mut edit_lsp, "unrelated");
        assert_eq!(revision(&edit_lsp), before);
    }

    /// An indirectly imported invariant still reaches the diagnostics after an edit.
    #[test]
    fn an_edit_of_an_indirect_import_updates_the_importer() {
        let mut lsp = LspServer::new();
        let lib = "pub struct Acc { pub v: i64 }\n";
        let main = "use mid\n\npub fn main() { println(mid.make().v) }\n";
        let errors = |messages: &[Value]| {
            messages[0]["params"]["diagnostics"]
                .as_array()
                .unwrap()
                .len()
        };
        open(&mut lsp, "lib", lib);
        open(
            &mut lsp,
            "mid",
            "use lib\npub fn make() -> lib.Acc { return lib.Acc { v: 1 } }\n",
        );
        assert_eq!(errors(&open(&mut lsp, "main", main)), 0);
        change(&mut lsp, "lib", &lib.replace("v:", "w:"));
        assert_ne!(errors(&change(&mut lsp, "main", &format!("{main}\n"))), 0);
        change(&mut lsp, "lib", lib);
        assert_eq!(errors(&change(&mut lsp, "main", main)), 0);
    }
}
