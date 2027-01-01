//! Built-in MCP (Model Context Protocol) JSON-RPC 2.0 server (stdio & Streamable HTTP).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use avocet_diag::{AiJsonReport, Diagnostic, Patch, ReportStatus, SourceFile, TextEdit};
use avocet_hir::{ModuleIndex, ProjectSymbolIndex, module_name_from_path};
use avocet_pkg::{ResolvedPackage, ResolvedWorkspace};
use salsa::Setter;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::COMPACT_SPEC;
use crate::db::{
    PreparedPackageDeps, VirtualDeps, VirtualFile, VirtualImport, check_front_end,
    check_virtual_file, index_virtual_file, parse_virtual_file, prepare_package_deps_all,
    run_file_tests, update_virtual_deps,
};
use crate::guardrails::{FileContractBaseline, RepeatErrorTracker, detect_contract_weakening};
use crate::http::{self, HttpServerHandle};
use crate::patch::{apply_text_edits, format_diff};

/// MCP protocol version advertised during `initialize`.
pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// Canonical URI for the compile-time embedded compact Avocet language specification.
pub const COMPACT_SPEC_URI: &str = "avocet://spec/compact";

/// Canonical URI for the workspace public API index (structs, functions, contracts, invariants).
pub const PROJECT_API_INDEX_URI: &str = "avocet://project/api-index";

/// Canonical URI for the live aggregated workspace diagnostics stream.
pub const LIVE_DIAGNOSTICS_URI: &str = "avocet://diagnostics/live";

#[derive(Deserialize)]
struct CheckFileArg {
    path: String,
    content: String,
}

#[derive(Deserialize)]
struct CheckArgs {
    files: Vec<CheckFileArg>,
    #[serde(default = "default_true")]
    include_patches: bool,
    /// Must be explicitly `true` (after user confirmation) to accept deleted or weakened contracts.
    #[serde(default)]
    approve_contract_changes: bool,
}

#[derive(Deserialize)]
struct ApplyPatchArgs {
    file: String,
    patch_id: String,
    #[serde(default)]
    run_tests: bool,
}

#[derive(Deserialize)]
struct RunTestsArgs {
    target_files: Vec<String>,
    #[serde(default)]
    filter: Option<String>,
}

#[derive(Deserialize)]
struct QuerySymbolArgs {
    query: String,
    #[serde(default = "default_query_depth")]
    depth: usize,
}

#[derive(Deserialize)]
struct SliceContextArgs {
    file: String,
    symbol_name: String,
    #[serde(default = "default_max_tokens")]
    max_tokens: usize,
}

fn default_true() -> bool {
    true
}

fn default_query_depth() -> usize {
    1
}

fn default_max_tokens() -> usize {
    2000
}

#[derive(Serialize)]
struct FileTestSummary {
    file: String,
    status: ReportStatus,
    passed: usize,
    failed: usize,
    compile_ms: f64,
    total_ms: f64,
    outcomes: Vec<avocet_codegen_cranelift::TestOutcome>,
    diagnostics: AiJsonReport,
}

#[derive(Clone)]
struct CachedWorkspace {
    workspace: Arc<ResolvedWorkspace>,
    fingerprint: Vec<(PathBuf, Option<Vec<u8>>)>,
    scan_generation: u64,
    generation: u64,
    validation_epoch: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ImportResolution {
    NotModule,
    Module {
        package: String,
        name: String,
        path: String,
    },
    Error(String),
}

#[derive(Clone)]
struct CachedPackageDeps {
    workspace_manifest: PathBuf,
    workspace_generation: u64,
    graph_generation: u64,
    module: String,
    imports: Vec<String>,
    resolutions: Vec<ImportResolution>,
    deps: VirtualDeps,
}

#[derive(Clone)]
struct CachedLocalDeps {
    graph_generation: u64,
    module: String,
    imports: Vec<String>,
    resolutions: Vec<ImportResolution>,
    deps: VirtualDeps,
}

/// One preparation of dependency inputs outside a package ([`McpServer::prepare_local_deps`]).
#[derive(Default)]
struct LocalDepsWalk {
    /// Files whose dependency input is up to date.
    prepared: HashMap<VirtualFile, VirtualDeps>,
    /// Visit number of each file in this walk.
    visited: HashMap<VirtualFile, usize>,
    /// Visited files whose strongly connected component is not complete yet, with their imports.
    open: Vec<(VirtualFile, Vec<(String, VirtualFile)>)>,
}

/// Stateful in-memory Avocet MCP server backed by `salsa` incremental queries.
pub struct McpServer {
    db: salsa::DatabaseImpl,
    files: HashMap<String, VirtualFile>,
    imports_by_file: HashMap<String, Vec<String>>,
    dirty_imports: HashSet<String>,
    file_deps: HashMap<String, VirtualDeps>,
    package_deps_cache: HashMap<String, CachedPackageDeps>,
    local_deps_cache: HashMap<String, CachedLocalDeps>,
    workspaces: HashMap<PathBuf, CachedWorkspace>,
    manifest_discoveries: HashMap<PathBuf, (u64, Option<PathBuf>)>,
    request_epoch: u64,
    /// Keeps the Git dependencies in use from being replaced until the request ends.
    snapshot_guards: avocet_pkg::SnapshotGuards,
    workspace_scan_generation: u64,
    next_workspace_generation: u64,
    graph_generation: u64,
    module_to_file: HashMap<String, String>,
    workspace_root: Option<PathBuf>,
    workspace_files: HashSet<String>,
    resolver_loaded_files: HashSet<String>,
    last_reports: HashMap<String, AiJsonReport>,
    contract_baselines: HashMap<String, FileContractBaseline>,
    repeat_tracker: RepeatErrorTracker,
    cached_index: Option<Arc<ProjectSymbolIndex>>,
    index_dirty: bool,
    revision: u64,
}

impl Default for McpServer {
    fn default() -> Self {
        Self::new()
    }
}

impl McpServer {
    pub fn new() -> Self {
        Self {
            db: salsa::DatabaseImpl::new(),
            files: HashMap::new(),
            imports_by_file: HashMap::new(),
            dirty_imports: HashSet::new(),
            file_deps: HashMap::new(),
            package_deps_cache: HashMap::new(),
            local_deps_cache: HashMap::new(),
            workspaces: HashMap::new(),
            manifest_discoveries: HashMap::new(),
            request_epoch: 0,
            snapshot_guards: avocet_pkg::SnapshotGuards::default(),
            workspace_scan_generation: 0,
            next_workspace_generation: 1,
            graph_generation: 0,
            module_to_file: HashMap::new(),
            workspace_root: None,
            workspace_files: HashSet::new(),
            resolver_loaded_files: HashSet::new(),
            last_reports: HashMap::new(),
            contract_baselines: HashMap::new(),
            repeat_tracker: RepeatErrorTracker::default(),
            cached_index: None,
            index_dirty: true,
            revision: 0,
        }
    }

    /// Runs this server over Streamable HTTP synchronously on `bind_addr` (e.g. `"127.0.0.1:8765"`).
    pub fn serve_http(self, bind_addr: &str) -> io::Result<()> {
        http::serve_http_blocking(self, bind_addr)
    }

    /// Spawns this server on a background Streamable HTTP thread (supports `"127.0.0.1:0"`).
    pub fn spawn_http(self, bind_addr: &str) -> io::Result<HttpServerHandle> {
        http::spawn_http(self, bind_addr)
    }

    /// Recursively loads all `.avo` files under `root` into the in-memory `salsa` database
    /// (skipping build/VCS directories such as `target`, `.git`, and `node_modules`) and
    /// captures their initial contract baselines for the `W9001` guardrail.
    pub fn load_workspace_dir(&mut self, root: &Path) -> io::Result<usize> {
        self.begin_workspace_request();
        let root = fs::canonicalize(root)?;
        self.workspace_scan_generation = self.workspace_scan_generation.wrapping_add(1);
        self.workspace_root = Some(root.clone());
        self.index_dirty = true;
        let mut scanned_files = HashSet::new();
        let mut loaded = 0usize;
        let mut stack = vec![root.clone()];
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
                    let rel = path.strip_prefix(&root).unwrap_or(&path);
                    let key = normalize_path(&rel.to_string_lossy());
                    let vfile = self.upsert_file(&key, content);
                    scanned_files.insert(key.clone());
                    self.resolver_loaded_files.remove(&key);
                    self.record_initial_baseline(&key, vfile);
                    loaded += 1;
                }
            }
        }
        let removed: Vec<String> = self
            .workspace_files
            .difference(&scanned_files)
            .cloned()
            .collect();
        for key in removed {
            self.remove_virtual_file(&key);
        }
        self.workspace_files = scanned_files;
        Ok(loaded)
    }

    fn remove_virtual_file(&mut self, key: &str) {
        if self.files.remove(key).is_some() {
            self.module_to_file.retain(|_, path| path != key);
            self.imports_by_file.remove(key);
            self.dirty_imports.remove(key);
            self.file_deps.remove(key);
            self.package_deps_cache.remove(key);
            self.local_deps_cache.remove(key);
            self.resolver_loaded_files.remove(key);
            self.last_reports.remove(key);
            self.contract_baselines.remove(key);
            self.bump_import_graph();
            self.index_dirty = true;
        }
    }

    fn record_initial_baseline(&mut self, key: &str, vfile: VirtualFile) {
        if self.contract_baselines.contains_key(key) {
            return;
        }
        let parsed = parse_virtual_file(&self.db, vfile);
        let source = SourceFile::new(key, vfile.text(&self.db).clone());
        let baseline = FileContractBaseline::from_ast(&source, &parsed.program);
        self.contract_baselines.insert(key.to_string(), baseline);
    }

    /// Evaluates the `W9001` contract-weakening guardrail for `key` against its stored baseline.
    fn check_contract_guardrail(
        &mut self,
        key: &str,
        vfile: VirtualFile,
        approve_contract_changes: bool,
    ) -> Vec<Diagnostic> {
        let parsed = parse_virtual_file(&self.db, vfile);
        let source = SourceFile::new(key, vfile.text(&self.db).clone());

        if let Some(baseline) = self.contract_baselines.get(key) {
            if approve_contract_changes {
                let updated = FileContractBaseline::from_ast(&source, &parsed.program);
                self.contract_baselines.insert(key.to_string(), updated);
                return Vec::new();
            }

            let warnings = detect_contract_weakening(baseline, &source, &parsed.program);
            if warnings.is_empty() && parsed.diagnostics.is_empty() {
                // Allow valid contract strengthening / additions to become the new baseline.
                let updated = FileContractBaseline::from_ast(&source, &parsed.program);
                self.contract_baselines.insert(key.to_string(), updated);
            }
            warnings
        } else {
            let baseline = FileContractBaseline::from_ast(&source, &parsed.program);
            self.contract_baselines.insert(key.to_string(), baseline);
            Vec::new()
        }
    }

    /// Builds a live workspace-wide diagnostics snapshot for `avocet://diagnostics/live` and
    /// `GET /mcp` SSE streams.
    pub fn live_diagnostics_snapshot(&mut self) -> Value {
        self.begin_workspace_request();
        let mut keys: Vec<String> = self.files.keys().cloned().collect();
        keys.sort();

        let mut all_diagnostics: Vec<Diagnostic> = Vec::new();
        let mut per_file: Vec<Value> = Vec::with_capacity(keys.len());

        for key in &keys {
            let report = if let Some(cached) = self.last_reports.get(key) {
                cached.clone()
            } else if let Some(&vfile) = self.files.get(key) {
                let vdeps = self.deps_for(key, vfile);
                let checked = check_virtual_file(&self.db, vfile, vdeps);
                let rep = AiJsonReport::from_diagnostics(checked.diagnostics);
                self.last_reports.insert(key.clone(), rep.clone());
                rep
            } else {
                continue;
            };

            per_file.push(json!({
                "file": key,
                "status": report.status,
                "errors": report.summary.errors,
                "warnings": report.summary.warnings
            }));
            all_diagnostics.extend(report.diagnostics);
        }

        let mut aggregated = AiJsonReport::from_diagnostics(all_diagnostics);
        if aggregated.diagnostics.iter().any(|d| d.code == "W9001") {
            aggregated.escalation_recommended = Some(true);
        }
        self.release_snapshots();

        json!({
            "uri": LIVE_DIAGNOSTICS_URI,
            "revision": self.revision,
            "files_checked": keys.len(),
            "report": aggregated,
            "per_file": per_file
        })
    }

    /// Returns the current in-memory content of a virtual buffer, if registered.
    pub fn virtual_buffer(&self, path: &str) -> Option<String> {
        let key = normalize_path(path);
        self.files.get(&key).map(|f| f.text(&self.db).clone())
    }

    /// Inserts or updates a virtual file inside the `salsa` incremental database.
    fn upsert_file(&mut self, path: &str, content: String) -> VirtualFile {
        let module = module_name_from_path(&normalize_path(path));
        self.upsert_module_file(path, content, module)
    }

    /// [`Self::upsert_file`] for a file other files `use` as `module`.
    fn upsert_module_file(&mut self, path: &str, content: String, module: String) -> VirtualFile {
        let key = normalize_path(path);
        if let Some(&vfile) = self.files.get(&key) {
            if vfile.text(&self.db) != &content {
                vfile.set_text(&mut self.db).to(content);
                self.dirty_imports.insert(key.clone());
                self.index_dirty = true;
            }
            vfile
        } else {
            let vfile = VirtualFile::new(&self.db, key.clone(), content, module.clone());
            let mod_name = module;
            self.module_to_file.insert(mod_name, key.clone());
            self.files.insert(key, vfile);
            self.bump_import_graph();
            self.index_dirty = true;
            vfile
        }
    }

    fn bump_import_graph(&mut self) {
        self.graph_generation = self.graph_generation.wrapping_add(1);
    }

    fn sync_dirty_imports(&mut self) {
        if self.dirty_imports.is_empty() {
            return;
        }
        let dirty: Vec<String> = self.dirty_imports.iter().cloned().collect();
        for key in dirty {
            if let Some(&vfile) = self.files.get(&key) {
                let _ = self.imports_for(&key, vfile);
            } else {
                self.dirty_imports.remove(&key);
            }
        }
    }

    fn imports_for(&mut self, key: &str, file: VirtualFile) -> Vec<String> {
        let was_dirty = self.dirty_imports.remove(key);
        if !was_dirty && let Some(imports) = self.imports_by_file.get(key) {
            return imports.clone();
        }
        let imports = parse_virtual_file(&self.db, file).imports.clone();
        let changed = was_dirty
            && self
                .imports_by_file
                .get(key)
                .is_none_or(|previous| previous != &imports);
        self.imports_by_file
            .insert(key.to_string(), imports.clone());
        if changed {
            self.bump_import_graph();
        }
        imports
    }

    fn begin_workspace_request(&mut self) {
        self.request_epoch = self.request_epoch.wrapping_add(1);
        self.release_snapshots();
    }

    /// Lets other processes replace snapshots again. An idle server must not block them.
    fn release_snapshots(&mut self) {
        self.snapshot_guards = avocet_pkg::SnapshotGuards::default();
    }

    fn discover_manifest_cached(&mut self, path: &Path) -> Option<PathBuf> {
        let directory = path.parent()?.to_path_buf();
        if let Some((epoch, manifest)) = self.manifest_discoveries.get(&directory)
            && *epoch == self.request_epoch
        {
            return manifest.clone();
        }
        let manifest = avocet_pkg::discover_manifest(path).ok();
        self.manifest_discoveries
            .insert(directory, (self.request_epoch, manifest.clone()));
        manifest
    }

    fn resolve_workspace_cached(
        &mut self,
        manifest_path: &Path,
    ) -> Result<(Arc<ResolvedWorkspace>, u64), String> {
        let manifest_path = fs::canonicalize(manifest_path).map_err(|error| {
            format!(
                "failed to canonicalize '{}': {error}",
                manifest_path.display()
            )
        })?;
        if let Some(cached) = self.workspaces.get_mut(&manifest_path) {
            if cached.scan_generation == self.workspace_scan_generation {
                if cached.validation_epoch == self.request_epoch {
                    return Ok((Arc::clone(&cached.workspace), cached.generation));
                }
                // Locked before the check, so that a snapshot found current stays so.
                let guards = cached.workspace.snapshots.lock();
                if workspace_is_current(cached) {
                    cached.validation_epoch = self.request_epoch;
                    self.snapshot_guards.extend(guards);
                    return Ok((Arc::clone(&cached.workspace), cached.generation));
                }
            }
        }

        let mut workspace = avocet_pkg::resolve_workspace_offline(&manifest_path)?;
        self.snapshot_guards
            .extend(workspace.snapshots.take_guards());
        self.reload_snapshot_files(&workspace);
        let workspace = Arc::new(workspace);
        let generation = self.next_workspace_generation;
        self.next_workspace_generation = self.next_workspace_generation.wrapping_add(1);
        if let Ok(fingerprint) = workspace_fingerprint(&workspace) {
            self.workspaces.insert(
                manifest_path,
                CachedWorkspace {
                    workspace: Arc::clone(&workspace),
                    fingerprint,
                    scan_generation: self.workspace_scan_generation,
                    generation,
                    validation_epoch: self.request_epoch,
                },
            );
        }
        Ok((workspace, generation))
    }

    /// Reads the loaded files of Git dependencies again. A snapshot keeps its path when its tag
    /// is accepted at another commit.
    fn reload_snapshot_files(&mut self, workspace: &ResolvedWorkspace) {
        let root = self.workspace_root.clone().unwrap_or_default();
        let snapshots: Vec<PathBuf> = workspace
            .packages
            .iter()
            .filter(|package| matches!(package.source, avocet_pkg::PackageSource::Git { .. }))
            .filter_map(|package| fs::canonicalize(package.manifest_path.parent()?).ok())
            .collect();
        let loaded: Vec<(String, PathBuf)> = self
            .resolver_loaded_files
            .iter()
            .filter_map(|key| Some((key.clone(), fs::canonicalize(root.join(key)).ok()?)))
            .filter(|(_, path)| snapshots.iter().any(|dir| path.starts_with(dir)))
            .collect();
        for (key, path) in loaded {
            if let Ok(text) = fs::read_to_string(&path)
                && let Some(&file) = self.files.get(&key)
                && file.text(&self.db) != &text
            {
                file.set_text(&mut self.db).to(text);
                self.dirty_imports.insert(key);
                self.index_dirty = true;
            }
        }
    }

    fn cache_prepared_package_deps(
        &mut self,
        workspace: &ResolvedWorkspace,
        workspace_generation: u64,
        discovered_manifest: &Path,
        root: Option<&Path>,
        prepared: PreparedPackageDeps,
    ) -> VirtualDeps {
        let graph_generation = self.graph_generation;
        for (file, deps) in prepared.modules {
            let key = file.path(&self.db).clone();
            let path = PathBuf::from(&key);
            let path = if path.is_absolute() {
                path
            } else if let Some(root) = root {
                root.join(path)
            } else {
                path
            };
            let resolved_path =
                map_path_to_workspace_root(&path, discovered_manifest, &workspace.root_dir);
            let Some(owner) = workspace
                .packages
                .iter()
                .find(|package| package.module_name_for_file(&resolved_path).is_some())
            else {
                continue;
            };
            let imports = self.imports_for(&key, file);
            let resolutions = Self::package_import_resolutions(workspace, owner, &imports);
            self.package_deps_cache.insert(
                key,
                CachedPackageDeps {
                    workspace_manifest: workspace.manifest_path.clone(),
                    workspace_generation,
                    graph_generation,
                    module: file.module(&self.db).clone(),
                    imports,
                    resolutions,
                    deps,
                },
            );
        }
        prepared.root
    }

    fn invalidate_changed_workspaces(&mut self) {
        self.sync_dirty_imports();
        let mut workspace_changed = false;
        for cached in self.workspaces.values_mut() {
            if cached.scan_generation != self.workspace_scan_generation {
                workspace_changed = true;
                continue;
            }
            if cached.validation_epoch == self.request_epoch {
                continue;
            }
            let guards = cached.workspace.snapshots.lock();
            if workspace_is_current(cached) {
                cached.validation_epoch = self.request_epoch;
                self.snapshot_guards.extend(guards);
            } else {
                workspace_changed = true;
            }
        }
        let module_deps_changed = self.package_deps_cache.iter().any(|(key, cached)| {
            let Some(workspace) = self.workspaces.get(&cached.workspace_manifest) else {
                return true;
            };
            if workspace.generation != cached.workspace_generation
                || cached.graph_generation != self.graph_generation
            {
                return true;
            }
            let Some(&vfile) = self.files.get(key) else {
                return true;
            };
            let Some(owner) = workspace
                .workspace
                .packages
                .iter()
                .find(|package| package.manifest_path == cached.workspace_manifest)
            else {
                return true;
            };
            let Some(imports) = self.imports_by_file.get(key) else {
                return true;
            };
            let resolutions =
                Self::package_import_resolutions(&workspace.workspace, owner, imports);
            imports != &cached.imports
                || vfile.module(&self.db) != &cached.module
                || resolutions != cached.resolutions
        });
        let local_cache = self
            .local_deps_cache
            .iter()
            .map(|(key, cached)| (key.clone(), cached.clone()))
            .collect::<Vec<_>>();
        let local_deps_changed = local_cache.into_iter().any(|(key, cached)| {
            if cached.graph_generation != self.graph_generation {
                return true;
            }
            let Some(&vfile) = self.files.get(&key) else {
                return true;
            };
            let imports = self.imports_for(&key, vfile);
            let resolutions = self.local_import_resolutions(&key, &imports);
            imports != cached.imports
                || vfile.module(&self.db) != &cached.module
                || resolutions != cached.resolutions
        });
        if workspace_changed || module_deps_changed || local_deps_changed {
            self.index_dirty = true;
        }
    }

    fn package_import_resolutions(
        workspace: &ResolvedWorkspace,
        owner: &ResolvedPackage,
        imports: &[String],
    ) -> Vec<ImportResolution> {
        imports
            .iter()
            .map(|written| match workspace.resolve_import(owner, written) {
                Ok(Some(module)) => ImportResolution::Module {
                    package: module.package,
                    name: module.name,
                    path: normalize_path(&module.path.to_string_lossy()),
                },
                Ok(None) => ImportResolution::NotModule,
                Err(reason) => ImportResolution::Error(reason),
            })
            .collect()
    }

    fn local_import_resolutions(
        &mut self,
        file_key: &str,
        imports: &[String],
    ) -> Vec<ImportResolution> {
        imports
            .iter()
            .map(|written| {
                if written == "std" || written.starts_with("std.") || written.contains(':') {
                    return ImportResolution::NotModule;
                }
                let stale_key = self.module_to_file.get(written).and_then(|key| {
                    if !self.resolver_loaded_files.contains(key) {
                        return None;
                    }
                    let path = PathBuf::from(key);
                    let path = if path.is_absolute() {
                        path
                    } else if let Some(root) = &self.workspace_root {
                        root.join(path)
                    } else {
                        path
                    };
                    (!path.is_file()).then(|| key.clone())
                });
                if let Some(stale_key) = stale_key {
                    self.remove_virtual_file(&stale_key);
                }
                if self
                    .module_to_file
                    .get(written)
                    .is_none_or(|key| !self.files.contains_key(key))
                {
                    self.module_to_file.remove(written);
                    self.load_sibling_module(file_key, written);
                }
                match self
                    .module_to_file
                    .get(written)
                    .and_then(|key| self.files.get(key).map(|file| (key, file)))
                {
                    Some((key, file)) => ImportResolution::Module {
                        package: String::new(),
                        name: file.module(&self.db).clone(),
                        path: key.clone(),
                    },
                    None => ImportResolution::NotModule,
                }
            })
            .collect()
    }

    fn local_imports(&mut self, file_key: &str, vfile: VirtualFile) -> Vec<(String, VirtualFile)> {
        let parsed_imports = self.imports_for(file_key, vfile);
        let _ = self.local_import_resolutions(file_key, &parsed_imports);
        let mut resolved = Vec::new();
        for imp in &parsed_imports {
            if imp == "std" || imp.starts_with("std.") || imp.contains(':') {
                continue;
            }
            if let Some(dep_key) = self.module_to_file.get(imp)
                && let Some(&dep_vf) = self.files.get(dep_key)
            {
                resolved.push((imp.clone(), dep_vf));
            }
        }
        resolved
    }

    /// Prepares local (non-package) dependencies before the files that `use` them, so each
    /// [`VirtualDeps`] input is stored once as an acyclic graph. Files that import each other
    /// (or themselves) form a strongly connected component; imports within that component are
    /// recorded as cyclic import errors instead of `VirtualImport` edges, keeping Salsa queries
    /// acyclic and producing the same inputs whichever file the walk starts from.
    fn prepare_local_deps(&mut self, file: VirtualFile, walk: &mut LocalDepsWalk) -> usize {
        let number = walk.visited.len();
        walk.visited.insert(file, number);
        let position = walk.open.len();
        walk.open.push((file, Vec::new()));
        let key = file.path(&self.db).clone();
        let imports = self.local_imports(&key, file);
        let mut lowest = number;
        for &(_, dep) in &imports {
            if walk.prepared.contains_key(&dep) {
                continue;
            }
            let reached = match walk.visited.get(&dep) {
                Some(&open) => open,
                None => self.prepare_local_deps(dep, walk),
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

    /// Resolves and updates the direct [`VirtualDeps`] input for `file_key` from its `use` items.
    fn deps_for(&mut self, file_key: &str, vfile: VirtualFile) -> VirtualDeps {
        self.sync_dirty_imports();
        let root = self
            .workspace_root
            .clone()
            .or_else(|| std::env::current_dir().ok());
        let path = root
            .as_ref()
            .map_or_else(|| PathBuf::from(file_key), |root| root.join(file_key));
        if let Some(manifest) = self.discover_manifest_cached(&path) {
            let (workspace, workspace_generation) = match self.resolve_workspace_cached(&manifest) {
                Ok(workspace) => workspace,
                Err(reason) => {
                    let errors = parse_virtual_file(&self.db, vfile)
                        .imports
                        .into_iter()
                        .filter(|path| path != "std" && !path.starts_with("std."))
                        .map(|path| (path, reason.clone().into()))
                        .collect();
                    return update_virtual_deps(
                        &mut self.db,
                        &mut self.file_deps,
                        vfile,
                        Vec::new(),
                        errors,
                        Vec::new(),
                    );
                }
            };
            let resolved_path = map_path_to_workspace_root(&path, &manifest, &workspace.root_dir);
            if let Some(owner) = workspace
                .packages
                .iter()
                .find(|pkg| pkg.module_name_for_file(&resolved_path).is_some())
                .or_else(|| {
                    workspace
                        .packages
                        .iter()
                        .find(|pkg| pkg.manifest_path == workspace.manifest_path)
                })
            {
                let owner = owner.clone();
                if let Some(name) = owner.module_name_for_file(&resolved_path)
                    && vfile.module(&self.db) != &name
                {
                    vfile.set_module(&mut self.db).to(name);
                    self.bump_import_graph();
                    self.index_dirty = true;
                }
                let parsed_imports = self.imports_for(file_key, vfile);
                let resolutions =
                    Self::package_import_resolutions(&workspace, &owner, &parsed_imports);
                if let Some(cached) = self.package_deps_cache.get(file_key)
                    && cached.workspace_generation == workspace_generation
                    && cached.graph_generation == self.graph_generation
                    && cached.module == *vfile.module(&self.db)
                    && cached.imports == parsed_imports
                    && cached.resolutions == resolutions
                    && self.file_deps.get(file_key).copied() == Some(cached.deps)
                {
                    return cached.deps;
                }

                let prepared = prepare_package_deps_all(
                    &mut self.db,
                    &mut self.file_deps,
                    &workspace,
                    &owner,
                    vfile,
                    |db, module| {
                        let absolute = normalize_path(&module.path.to_string_lossy());
                        let manifest_alias = manifest.parent().and_then(|raw_root| {
                            module
                                .path
                                .strip_prefix(&workspace.root_dir)
                                .ok()
                                .map(|rel| normalize_path(&raw_root.join(rel).to_string_lossy()))
                        });
                        let relative = root
                            .as_ref()
                            .and_then(|root| module.path.strip_prefix(root).ok());
                        let key = relative.map_or_else(
                            || absolute.clone(),
                            |path| normalize_path(&path.to_string_lossy()),
                        );
                        if let Some(&file) = self
                            .files
                            .get(&absolute)
                            .or_else(|| {
                                manifest_alias
                                    .as_deref()
                                    .and_then(|alias| self.files.get(alias))
                            })
                            .or_else(|| self.files.get(&key))
                        {
                            if file.module(db) != &module.name {
                                file.set_module(db).to(module.name);
                                self.graph_generation = self.graph_generation.wrapping_add(1);
                                self.index_dirty = true;
                            }
                            return Ok(file);
                        }
                        let text = fs::read_to_string(&module.path).map_err(|err| {
                            format!("Failed to read '{}': {err}", module.path.display())
                        })?;
                        let file = VirtualFile::new(db, key.clone(), text, module.name);
                        self.resolver_loaded_files.insert(key.clone());
                        self.files.insert(key, file);
                        self.graph_generation = self.graph_generation.wrapping_add(1);
                        self.index_dirty = true;
                        Ok(file)
                    },
                );
                let deps = self.cache_prepared_package_deps(
                    &workspace,
                    workspace_generation,
                    &manifest,
                    root.as_deref(),
                    prepared,
                );
                self.package_deps_cache.insert(
                    file_key.to_string(),
                    CachedPackageDeps {
                        workspace_manifest: workspace.manifest_path.clone(),
                        workspace_generation,
                        graph_generation: self.graph_generation,
                        module: vfile.module(&self.db).clone(),
                        imports: parsed_imports,
                        resolutions,
                        deps,
                    },
                );
                return deps;
            }
        }
        let parsed_imports = self.imports_for(file_key, vfile);
        let resolutions = self.local_import_resolutions(file_key, &parsed_imports);
        if let Some(cached) = self.local_deps_cache.get(file_key)
            && cached.graph_generation == self.graph_generation
            && cached.module == *vfile.module(&self.db)
            && cached.imports == parsed_imports
            && cached.resolutions == resolutions
            && self.file_deps.get(file_key).copied() == Some(cached.deps)
        {
            return cached.deps;
        }

        let mut walk = LocalDepsWalk::default();
        self.prepare_local_deps(vfile, &mut walk);
        let deps = walk.prepared[&vfile];
        let graph_generation = self.graph_generation;
        for (member, member_deps) in walk.prepared {
            let member_key = member.path(&self.db).clone();
            let member_imports = self.imports_for(&member_key, member);
            let member_resolutions = self.local_import_resolutions(&member_key, &member_imports);
            self.local_deps_cache.insert(
                member_key,
                CachedLocalDeps {
                    graph_generation,
                    module: member.module(&self.db).clone(),
                    imports: member_imports,
                    resolutions: member_resolutions,
                    deps: member_deps,
                },
            );
        }
        deps
    }

    /// Loads the file a `use module` of `file_key` names, as a single-file build does (LANG-5):
    /// `a/b.avo` under the directory of `file_key` or of one of its ancestors (the importing
    /// file may itself be a sibling module below the project root).
    fn load_sibling_module(&mut self, file_key: &str, module: &str) {
        if module == "std" || module.starts_with("std.") || module.contains(':') {
            return;
        }
        let relative: std::path::PathBuf = module.split('.').collect();
        let mut dir = Path::new(file_key).parent();
        while let Some(d) = dir {
            let candidate = d.join(&relative).with_extension("avo");
            if candidate.is_file() {
                let key = normalize_path(&candidate.to_string_lossy());
                if let Some(&existing) = self.files.get(&key) {
                    if existing.module(&self.db).as_str() != module {
                        existing.set_module(&mut self.db).to(module.to_string());
                        self.bump_import_graph();
                        self.index_dirty = true;
                    }
                    self.module_to_file.insert(module.to_string(), key);
                    return;
                }
                if let Ok(text) = fs::read_to_string(&candidate) {
                    self.upsert_module_file(&key, text, module.to_string());
                    self.resolver_loaded_files.insert(key);
                }
                return;
            }
            dir = d.parent();
        }
    }

    fn prune_unreferenced_resolver_files(&mut self) {
        let mut pending: Vec<String> = self
            .files
            .keys()
            .filter(|key| !self.resolver_loaded_files.contains(*key))
            .cloned()
            .collect();
        let mut reachable = HashSet::new();
        while let Some(key) = pending.pop() {
            if !reachable.insert(key.clone()) {
                continue;
            }
            let Some(deps) = self.file_deps.get(&key) else {
                continue;
            };
            for import in deps.imports(&self.db) {
                let dependency = normalize_path(import.file.path(&self.db));
                if self.files.contains_key(&dependency) {
                    pending.push(dependency);
                }
            }
        }

        let stale: Vec<String> = self
            .resolver_loaded_files
            .difference(&reachable)
            .cloned()
            .collect();
        for key in stale {
            self.remove_virtual_file(&key);
        }
    }

    /// Returns a memoized project-wide symbol index, refreshing only dirty `salsa` modules.
    fn project_index(&mut self) -> Arc<ProjectSymbolIndex> {
        self.begin_workspace_request();
        self.invalidate_changed_workspaces();
        if !self.index_dirty
            && let Some(idx) = &self.cached_index
        {
            return Arc::clone(idx);
        }

        let mut indexed = HashSet::new();
        let mut module_indices = HashMap::with_capacity(self.files.len());
        loop {
            let mut keys: Vec<String> = self
                .files
                .keys()
                .filter(|key| !indexed.contains(*key))
                .cloned()
                .collect();
            if keys.is_empty() {
                break;
            }
            keys.sort();
            for key in keys {
                indexed.insert(key.clone());
                if let Some(&vfile) = self.files.get(&key) {
                    let vdeps = self.deps_for(&key, vfile);
                    module_indices.insert(key, index_virtual_file(&self.db, vfile, vdeps));
                }
            }
        }

        self.prune_unreferenced_resolver_files();
        let mut keys: Vec<String> = self.files.keys().cloned().collect();
        keys.sort();
        let module_indices: Vec<Arc<ModuleIndex>> = keys
            .iter()
            .filter_map(|key| module_indices.remove(key))
            .collect();
        let index = Arc::new(ProjectSymbolIndex::build(&module_indices));
        self.cached_index = Some(Arc::clone(&index));
        self.index_dirty = false;
        index
    }

    /// Runs the JSON-RPC 2.0 stdio transport loop until EOF.
    ///
    /// Accepts both newline-delimited JSON-RPC (standard MCP stdio) and `Content-Length:` headers.
    pub fn serve_stdio<R: BufRead, W: Write>(
        &mut self,
        mut reader: R,
        mut writer: W,
    ) -> io::Result<()> {
        let mut line = String::new();
        loop {
            line.clear();
            let bytes_read = reader.read_line(&mut line)?;
            if bytes_read == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let payload = if let Some(rest) = trimmed
                .strip_prefix("Content-Length:")
                .or_else(|| trimmed.strip_prefix("content-length:"))
            {
                let len: usize = rest.trim().parse().unwrap_or(0);
                // Consume remaining header lines up to blank separator line
                loop {
                    line.clear();
                    let n = reader.read_line(&mut line)?;
                    if n == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                let mut buf = vec![0u8; len];
                reader.read_exact(&mut buf)?;
                String::from_utf8_lossy(&buf).into_owned()
            } else {
                trimmed.to_string()
            };

            if let Some(response) = self.handle_raw_message(&payload) {
                let serialized = serde_json::to_string(&response).map_err(io::Error::other)?;
                writeln!(writer, "{serialized}")?;
                writer.flush()?;
            }
        }
        Ok(())
    }

    /// Processes a single JSON-RPC 2.0 message string and returns an optional response value.
    pub fn handle_raw_message(&mut self, raw: &str) -> Option<Value> {
        let req: Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(err) => {
                return Some(json_rpc_error(
                    Value::Null,
                    -32700,
                    format!("Parse error: {err}"),
                ));
            }
        };
        self.handle_request(&req)
    }

    /// Processes a parsed JSON-RPC 2.0 request/notification.
    pub fn handle_request(&mut self, req: &Value) -> Option<Value> {
        let response = self.dispatch(req);
        self.release_snapshots();
        response
    }

    fn dispatch(&mut self, req: &Value) -> Option<Value> {
        let id = req.get("id").cloned();
        let Some(method) = req.get("method").and_then(Value::as_str) else {
            return id.map(|req_id| json_rpc_error(req_id, -32600, "Missing 'method' field"));
        };
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications carry no `id` and expect no reply.
        let req_id = id?;

        match method {
            "initialize" => Some(json_rpc_ok(
                req_id,
                json!({
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": {},
                        "resources": {}
                    },
                    "serverInfo": {
                        "name": "avocet-mcp",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )),
            "ping" => Some(json_rpc_ok(req_id, json!({}))),
            "tools/list" => Some(json_rpc_ok(req_id, tool_definitions())),
            "tools/call" => Some(self.handle_tool_call(req_id, &params)),
            "resources/list" => Some(json_rpc_ok(
                req_id,
                json!({
                    "resources": [
                        {
                            "uri": COMPACT_SPEC_URI,
                            "name": "Avocet Language Compact Specification",
                            "description": "Single-source-of-truth compact Avocet language specification (~3.0K tokens) embedded at compile time.",
                            "mimeType": "text/markdown"
                        },
                        {
                            "uri": PROJECT_API_INDEX_URI,
                            "name": "Avocet Project Public API Index",
                            "description": "Structured index of all `pub` structs, enums, traits, functions, methods, contracts, and invariants across the workspace.",
                            "mimeType": "application/json"
                        },
                        {
                            "uri": LIVE_DIAGNOSTICS_URI,
                            "name": "Avocet Live Workspace Diagnostics",
                            "description": "Aggregated real-time AI-JSON v1.0 diagnostics and guardrail alerts across all tracked workspace files.",
                            "mimeType": "application/json"
                        }
                    ]
                }),
            )),
            "resources/read" => {
                let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
                match uri {
                    COMPACT_SPEC_URI => Some(json_rpc_ok(
                        req_id,
                        json!({
                            "contents": [
                                {
                                    "uri": COMPACT_SPEC_URI,
                                    "mimeType": "text/markdown",
                                    "text": COMPACT_SPEC
                                }
                            ]
                        }),
                    )),
                    PROJECT_API_INDEX_URI => {
                        let api_index = self.project_index().public_api_index();
                        let text = serde_json::to_string_pretty(&api_index).unwrap_or_default();
                        Some(json_rpc_ok(
                            req_id,
                            json!({
                                "contents": [
                                    {
                                        "uri": PROJECT_API_INDEX_URI,
                                        "mimeType": "application/json",
                                        "text": text
                                    }
                                ]
                            }),
                        ))
                    }
                    LIVE_DIAGNOSTICS_URI => {
                        let snapshot = self.live_diagnostics_snapshot();
                        let text = serde_json::to_string_pretty(&snapshot).unwrap_or_default();
                        Some(json_rpc_ok(
                            req_id,
                            json!({
                                "contents": [
                                    {
                                        "uri": LIVE_DIAGNOSTICS_URI,
                                        "mimeType": "application/json",
                                        "text": text
                                    }
                                ]
                            }),
                        ))
                    }
                    _ => Some(json_rpc_error(
                        req_id,
                        -32602,
                        format!("Unknown resource URI: '{uri}'"),
                    )),
                }
            }
            other => Some(json_rpc_error(
                req_id,
                -32601,
                format!("Method not found: '{other}'"),
            )),
        }
    }

    fn handle_tool_call(&mut self, req_id: Value, params: &Value) -> Value {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return json_rpc_error(req_id, -32602, "Missing tool 'name'");
        };
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));

        let result = match name {
            "avocet_check" => self.tool_check(args),
            "avocet_apply_patch" => self.tool_apply_patch(args),
            "avocet_query_symbol" => self.tool_query_symbol(args),
            "avocet_run_tests" => self.tool_run_tests(args),
            "avocet_profile_hal" => crate::hal_profile::profile(args),
            "avocet_slice_context" => self.tool_slice_context(args),
            _ => Err(format!("Unknown tool: '{name}'")),
        };

        match result {
            Ok(payload) => {
                let text = serde_json::to_string_pretty(&payload).unwrap_or_default();
                json_rpc_ok(
                    req_id,
                    json!({
                        "content": [{ "type": "text", "text": text }],
                        "isError": false
                    }),
                )
            }
            Err(err_msg) => json_rpc_ok(
                req_id,
                json!({
                    "content": [{ "type": "text", "text": err_msg }],
                    "isError": true
                }),
            ),
        }
    }

    /// Executes `avocet_check` against in-memory `salsa` virtual buffers.
    pub fn tool_check(&mut self, raw_args: Value) -> Result<Value, String> {
        let args: CheckArgs = serde_json::from_value(raw_args)
            .map_err(|e| format!("Invalid avocet_check arguments: {e}"))?;

        self.begin_workspace_request();
        let start = Instant::now();
        let mut all_diagnostics: Vec<Diagnostic> = Vec::new();
        let mut per_file_diags: HashMap<String, Vec<Diagnostic>> = HashMap::new();

        // Upsert all provided virtual buffers first so cross-file `use` imports resolve
        // regardless of file ordering in the request payload.
        let mut batch: Vec<(String, VirtualFile)> = Vec::with_capacity(args.files.len());
        for file_arg in args.files {
            let key = normalize_path(&file_arg.path);
            let vfile = self.upsert_file(&key, file_arg.content);
            batch.push((key, vfile));
        }

        for (key, vfile) in batch {
            let vdeps = self.deps_for(&key, vfile);
            let checked = check_virtual_file(&self.db, vfile, vdeps);
            let mut diags = checked.diagnostics;

            // Enforce RFC-0002 `W9001: contract_weakened` guardrail against established baseline.
            let contract_warnings =
                self.check_contract_guardrail(&key, vfile, args.approve_contract_changes);
            diags.extend(contract_warnings);

            if !args.include_patches {
                for d in &mut diags {
                    d.patches.clear();
                }
            }
            per_file_diags.insert(key, diags.clone());
            all_diagnostics.extend(diags);
        }

        let mut report = AiJsonReport::from_diagnostics(all_diagnostics);
        self.revision += 1;

        // Cache per-file reports with matching deterministic diagnostic IDs for `avocet_apply_patch`
        for (file_key, diags) in per_file_diags {
            self.last_reports
                .insert(file_key, AiJsonReport::from_diagnostics(diags));
        }

        // Repeat-error & W9001 escalation guardrail (RFC-0002 §3)
        if self
            .repeat_tracker
            .record_and_should_escalate(&report.diagnostics)
        {
            report.escalation_recommended = Some(true);
        }

        let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
        let mut value = report
            .to_json_value()
            .map_err(|e| format!("Failed to serialize AI-JSON report: {e}"))?;
        if let Some(obj) = value.as_object_mut() {
            obj.insert("latency_ms".to_string(), json!(round2(latency_ms)));
        }
        Ok(value)
    }

    /// Executes `avocet_apply_patch` on a virtual buffer and immediately re-validates via `salsa`.
    pub fn tool_apply_patch(&mut self, raw_args: Value) -> Result<Value, String> {
        let args: ApplyPatchArgs = serde_json::from_value(raw_args)
            .map_err(|e| format!("Invalid avocet_apply_patch arguments: {e}"))?;

        self.begin_workspace_request();
        let start = Instant::now();
        let key = normalize_path(&args.file);

        let vfile = *self.files.get(&key).ok_or_else(|| {
            format!("Virtual buffer not found for '{key}'; run avocet_check first.")
        })?;

        // A diagnostic that the file causes in a module it uses has edits for that module.
        let patch = self.find_patch(&key, &args.patch_id)?;
        let mut edits: BTreeMap<String, Vec<TextEdit>> = BTreeMap::new();
        for edit in patch.edits {
            let target = normalize_path(&edit.file);
            edits.entry(target).or_default().push(edit);
        }
        if edits.is_empty() {
            return Err("patch contains no machine-applicable edits".to_string());
        }
        let mut changed = Vec::with_capacity(edits.len());
        for (target, edits) in edits {
            let file = *self
                .files
                .get(&target)
                .ok_or_else(|| format!("Virtual buffer not found for '{target}'."))?;
            let before = file.text(&self.db).clone();
            let after = apply_text_edits(&before, &edits)?;
            changed.push((target, file, before, after));
        }

        // Update salsa inputs in memory (no disk write) once every edit is known to apply.
        let mut diff = String::new();
        let mut other_files = Vec::new();
        for (target, file, before, after) in changed {
            diff.push_str(&format_diff(&target, &before, &after));
            file.set_text(&mut self.db).to(after.clone());
            self.dirty_imports.insert(target.clone());
            if target != key {
                self.last_reports.remove(&target);
                other_files.push(json!({ "file": target, "content": after }));
            }
        }
        self.index_dirty = true;

        // Re-validate immediately (including W9001 contract-weakening guardrail)
        let vdeps = self.deps_for(&key, vfile);
        let checked = check_virtual_file(&self.db, vfile, vdeps);
        let mut recheck_diags = checked.diagnostics;
        let contract_warnings = self.check_contract_guardrail(&key, vfile, false);
        recheck_diags.extend(contract_warnings);

        let mut recheck_report = AiJsonReport::from_diagnostics(recheck_diags);
        if self
            .repeat_tracker
            .record_and_should_escalate(&recheck_report.diagnostics)
        {
            recheck_report.escalation_recommended = Some(true);
        }
        self.revision += 1;
        self.last_reports
            .insert(key.clone(), recheck_report.clone());

        // Optionally run inline tests via Cranelift JIT if compilation succeeded
        let test_summary = if args.run_tests && recheck_report.status == ReportStatus::Ok {
            let run = run_file_tests(&self.db, vfile, vdeps, None)?;
            let diag_report = run.to_ai_json_report();
            Some(FileTestSummary {
                file: key.clone(),
                status: diag_report.status,
                passed: run.passed_count(),
                failed: run.failed_count(),
                compile_ms: round2(run.compile_ms),
                total_ms: round2(run.total_ms),
                outcomes: run.outcomes,
                diagnostics: diag_report,
            })
        } else {
            None
        };

        let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
        let mut response = json!({
            "file": key,
            "patch_id": args.patch_id,
            "applied": true,
            "diff": diff,
            "content": vfile.text(&self.db),
            "check": recheck_report,
            "tests": test_summary,
            "latency_ms": round2(latency_ms)
        });
        if !other_files.is_empty() {
            response["other_files"] = json!(other_files);
        }
        Ok(response)
    }

    /// Executes `avocet_run_tests` natively via Cranelift JIT using virtual buffers (falling back to disk).
    pub fn tool_run_tests(&mut self, raw_args: Value) -> Result<Value, String> {
        let args: RunTestsArgs = serde_json::from_value(raw_args)
            .map_err(|e| format!("Invalid avocet_run_tests arguments: {e}"))?;

        let start = Instant::now();
        let mut results: Vec<FileTestSummary> = Vec::with_capacity(args.target_files.len());
        let mut total_passed = 0usize;
        let mut total_failed = 0usize;

        for target in args.target_files {
            let key = normalize_path(&target);
            let vfile = if let Some(&existing) = self.files.get(&key) {
                existing
            } else {
                let disk_content = fs::read_to_string(&target)
                    .map_err(|e| format!("Failed to read '{target}': {e}"))?;
                self.upsert_file(&key, disk_content)
            };

            let vdeps = self.deps_for(&key, vfile);
            let checked = check_front_end(&self.db, vfile, vdeps);
            if checked.has_errors() {
                let report = AiJsonReport::from_diagnostics(checked.diagnostics);
                let err_count = report.summary.errors;
                total_failed += err_count;
                results.push(FileTestSummary {
                    file: key,
                    status: ReportStatus::Error,
                    passed: 0,
                    failed: err_count,
                    compile_ms: 0.0,
                    total_ms: 0.0,
                    outcomes: Vec::new(),
                    diagnostics: report,
                });
                continue;
            }
            let run = run_file_tests(&self.db, vfile, vdeps, args.filter.as_deref())?;
            let diag_report = run.to_ai_json_report();
            total_passed += run.passed_count();
            total_failed += run.failed_count();

            results.push(FileTestSummary {
                file: key,
                status: diag_report.status,
                passed: run.passed_count(),
                failed: run.failed_count(),
                compile_ms: round2(run.compile_ms),
                total_ms: round2(run.total_ms),
                outcomes: run.outcomes,
                diagnostics: diag_report,
            });
        }

        let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
        let overall = if total_failed == 0 { "ok" } else { "error" };
        Ok(json!({
            "status": overall,
            "summary": {
                "passed": total_passed,
                "failed": total_failed
            },
            "results": results,
            "latency_ms": round2(latency_ms)
        }))
    }

    /// Executes `avocet_query_symbol` returning exact signatures, contracts, invariants,
    /// struct/enum/trait members, usage examples, and transitive related symbols (`depth >= 2`).
    pub fn tool_query_symbol(&mut self, raw_args: Value) -> Result<Value, String> {
        let args: QuerySymbolArgs = serde_json::from_value(raw_args)
            .map_err(|e| format!("Invalid avocet_query_symbol arguments: {e}"))?;

        let start = Instant::now();
        // `c::sqlite3.h::sqlite3_open` (Rust-style separators) is `c:sqlite3.h:sqlite3_open`.
        let query = if args.query.starts_with("c::") || args.query.starts_with("py::") {
            args.query.replace("::", ":")
        } else {
            args.query.clone()
        };
        let foreign = if let Some(rest) = query.strip_prefix(avocet_ffi::C_MODULE_PREFIX) {
            Some(self.query_c_symbol(&args.query, rest)?)
        } else if let Some(rest) = query.strip_prefix(avocet_ffi::PY_MODULE_PREFIX) {
            Some(self.query_py_symbol(&args.query, rest)?)
        } else {
            None
        };
        if let Some(mut value) = foreign {
            if let Some(obj) = value.as_object_mut() {
                obj.insert(
                    "latency_ms".to_string(),
                    json!(round2(start.elapsed().as_secs_f64() * 1000.0)),
                );
            }
            return Ok(value);
        }
        let index = self.project_index();
        let resp = index.query(&args.query, args.depth);
        let latency_ms = start.elapsed().as_secs_f64() * 1000.0;

        let mut value = serde_json::to_value(&resp)
            .map_err(|e| format!("Failed to serialize query response: {e}"))?;
        if let Some(obj) = value.as_object_mut() {
            obj.insert("latency_ms".to_string(), json!(round2(latency_ms)));
        }
        Ok(value)
    }

    /// RFC-0004 §5 `avocet_query_symbol("c:<header>:<symbol>")`: scans the C header (next to any
    /// open `.avo` file, the working directory, or `AVOCET_C_INCLUDE_PATH`) and returns the C
    /// declaration with its projected Avocet signature. Also accepts the callee form
    /// `c:sqlite3.h.sqlite3_open` and a bare `c:sqlite3.h` header summary.
    fn query_c_symbol(&self, query: &str, rest: &str) -> Result<Value, String> {
        let (header_name, symbol) = match rest.split_once(':') {
            Some((h, s)) => (h, Some(s)),
            None => match rest.find(".h.") {
                Some(i) => (&rest[..i + 2], Some(&rest[i + 3..])),
                None => (rest, None),
            },
        };
        let symbol = symbol.filter(|s| !s.is_empty());
        let mut dirs: Vec<std::path::PathBuf> = self
            .files
            .keys()
            .filter_map(|k| Path::new(k).parent().map(Path::to_path_buf))
            .collect();
        if let Ok(cwd) = std::env::current_dir() {
            dirs.push(cwd);
        }
        let plans = self.open_native_plans();
        for plan in &plans {
            dirs.extend(plan.include_dirs.iter().map(|d| d.value.clone()));
        }
        let path = avocet_ffi::resolve_header(header_name, None, &dirs).ok_or_else(|| {
            format!(
                "C header '{header_name}' not found next to open files, in the working directory, or on AVOCET_C_INCLUDE_PATH"
            )
        })?;
        let header = avocet_ffi::load_c_header(&path, &dirs)
            .map_err(|e| format!("Failed to read '{}': {e}", path.display()))?;
        let alias =
            avocet_parser::foreign_default_alias(avocet_parser::ForeignLang::C, header_name);
        let resolved = path.to_string_lossy().replace('\\', "/");
        let link = native_link_libraries(&plans, header_name, &path);
        match avocet_ffi::describe_c_symbol(&header, symbol, &alias) {
            Some(info) => Ok(json!({
                "query": query,
                "found": true,
                "header": header_name,
                "resolved_path": resolved,
                "import": format!("use c \"{header_name}\" as {alias}"),
                "symbol": info,
                "link": link,
            })),
            None => {
                let sym = symbol.unwrap_or_default();
                let prefix: String = sym.chars().take(8).collect();
                let suggestions: Vec<&String> = header
                    .functions
                    .keys()
                    .filter(|n| n.starts_with(&prefix))
                    .take(8)
                    .collect();
                Ok(json!({
                    "query": query,
                    "found": false,
                    "header": header_name,
                    "resolved_path": resolved,
                    "message": format!("'{sym}' is not declared in '{header_name}'"),
                    "suggestions": suggestions,
                }))
            }
        }
    }

    /// The host `[native]` settings of the workspaces of the open files (NAT-4); a workspace
    /// whose settings are invalid is left out.
    fn open_native_plans(&self) -> Vec<avocet_pkg::NativePlan> {
        let root = self
            .workspace_root
            .clone()
            .or_else(|| std::env::current_dir().ok());
        let mut manifests: Vec<PathBuf> = Vec::new();
        for key in self.files.keys() {
            let path = root
                .as_ref()
                .map_or_else(|| PathBuf::from(key), |root| root.join(key));
            if let Ok(manifest) = avocet_pkg::discover_manifest(&path)
                && !manifests.contains(&manifest)
            {
                manifests.push(manifest);
            }
        }
        manifests
            .iter()
            .filter_map(|m| avocet_pkg::resolve_workspace_offline(m).ok())
            .filter_map(|w| w.native_plan(avocet_pkg::TargetOs::host()).ok())
            .collect()
    }

    /// RFC-0004 §4 `avocet_query_symbol("py:<module>:<symbol>")` (also `py:numpy.mean`,
    /// `py:numpy:linalg.norm`, or `py:numpy` for a module summary): reads the module's `.pyi`
    /// stubs (next to open files, in the working directory, on `AVOCET_PY_STUB_PATH`, or on the
    /// host interpreter's `sys.path`) and returns the projected Avocet call signature.
    fn query_py_symbol(&self, query: &str, rest: &str) -> Result<Value, String> {
        let (module, symbol) = match rest.split_once(':') {
            Some((m, s)) => (m, Some(s)),
            None => match rest.split_once('.') {
                Some((m, s)) => (m, Some(s)),
                None => (rest, None),
            },
        };
        let symbol = symbol.filter(|s| !s.is_empty());
        let mut dirs: Vec<std::path::PathBuf> = self
            .files
            .keys()
            .filter_map(|k| Path::new(k).parent().map(Path::to_path_buf))
            .collect();
        if let Ok(cwd) = std::env::current_dir() {
            dirs.push(cwd);
        }
        let mut stubs = avocet_ffi::PyStubSet::new(dirs);
        let resolved = stubs
            .file(module)
            .map(|f| f.path.to_string_lossy().replace('\\', "/"))
            .ok_or_else(|| {
                format!(
                    "No .pyi stub for Python module '{module}' next to open files, in the working directory, on AVOCET_PY_STUB_PATH, or on the host interpreter's sys.path (AVOCET_PYTHON)"
                )
            })?;
        let alias = avocet_parser::foreign_default_alias(avocet_parser::ForeignLang::Py, module);
        match avocet_ffi::describe_py_symbol(&mut stubs, module, symbol, &alias) {
            Some(info) => Ok(json!({
                "query": query,
                "found": true,
                "module": module,
                "resolved_path": resolved,
                "import": format!("use py \"{module}\" as {alias}"),
                "symbol": info,
            })),
            None => {
                let sym = symbol.unwrap_or_default();
                let prefix: String = sym.chars().take(4).collect();
                let suggestions: Vec<String> = stubs
                    .file(module)
                    .map(|f| f.public_names())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|n| n.starts_with(&prefix))
                    .take(8)
                    .collect();
                Ok(json!({
                    "query": query,
                    "found": false,
                    "module": module,
                    "resolved_path": resolved,
                    "message": format!("'{sym}' is not declared in the '{module}' stubs"),
                    "suggestions": suggestions,
                }))
            }
        }
    }

    /// Executes `avocet_slice_context` extracting a target symbol's full definition plus the
    /// minimal call-graph and type dependencies that fit within `max_tokens`.
    pub fn tool_slice_context(&mut self, raw_args: Value) -> Result<Value, String> {
        let args: SliceContextArgs = serde_json::from_value(raw_args)
            .map_err(|e| format!("Invalid avocet_slice_context arguments: {e}"))?;

        let start = Instant::now();
        let key = normalize_path(&args.file);

        // Fall back to loading `args.file` (and any referenced sibling `.avo` files) from disk
        // when the target file has not yet been sent via `avocet_check`.
        if !self.files.contains_key(&key) {
            let disk_path = Path::new(&args.file);
            if disk_path.is_file() {
                let content = fs::read_to_string(disk_path)
                    .map_err(|e| format!("Failed to read '{}': {e}", args.file))?;
                let vfile = self.upsert_file(&key, content);
                // Eagerly resolve direct local sibling imports on disk so cross-file slicing works.
                if let Some(parent) = disk_path.parent() {
                    let parsed = parse_virtual_file(&self.db, vfile);
                    for imp in &parsed.imports {
                        let rel_file = format!("{}.avo", imp.replace('.', "/"));
                        let candidate = parent.join(&rel_file);
                        if candidate.is_file() {
                            let imp_key = normalize_path(&candidate.to_string_lossy());
                            if !self.files.contains_key(&imp_key)
                                && let Ok(imp_src) = fs::read_to_string(&candidate)
                            {
                                self.upsert_file(&imp_key, imp_src);
                            }
                        }
                    }
                }
            }
        }

        let index = self.project_index();
        let slice = index.slice_context(&key, &args.symbol_name, args.max_tokens)?;
        let latency_ms = start.elapsed().as_secs_f64() * 1000.0;

        let mut value = serde_json::to_value(&slice)
            .map_err(|e| format!("Failed to serialize slice response: {e}"))?;
        if let Some(obj) = value.as_object_mut() {
            obj.insert("latency_ms".to_string(), json!(round2(latency_ms)));
        }
        Ok(value)
    }

    fn find_patch(&self, file_key: &str, patch_id: &str) -> Result<Patch, String> {
        let report = self.last_reports.get(file_key).ok_or_else(|| {
            format!("No cached diagnostics for '{file_key}'; run avocet_check first.")
        })?;

        // Support qualified `"diag_01:p1"` as well as short `"p1"`
        if let Some((diag_id, pid)) = patch_id.split_once(':') {
            for diag in &report.diagnostics {
                if diag.id == diag_id
                    && let Some(patch) = diag.patches.iter().find(|p| p.patch_id == pid)
                {
                    return Ok(patch.clone());
                }
            }
        } else {
            for diag in &report.diagnostics {
                if let Some(patch) = diag.patches.iter().find(|p| p.patch_id == patch_id) {
                    return Ok(patch.clone());
                }
            }
        }

        Err(format!(
            "Patch '{patch_id}' not found in cached diagnostics for '{file_key}'."
        ))
    }
}

fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
}

fn map_path_to_workspace_root(
    path: &Path,
    discovered_manifest: &Path,
    workspace_root: &Path,
) -> PathBuf {
    if let Some(raw_root) = discovered_manifest.parent()
        && let Ok(relative) = path.strip_prefix(raw_root)
    {
        return workspace_root.join(relative);
    }
    path.to_path_buf()
}

fn workspace_is_current(cached: &CachedWorkspace) -> bool {
    cached.workspace.snapshots.are_current()
        && workspace_fingerprint(&cached.workspace)
            .is_ok_and(|fingerprint| fingerprint == cached.fingerprint)
}

fn workspace_fingerprint(
    workspace: &ResolvedWorkspace,
) -> io::Result<Vec<(PathBuf, Option<Vec<u8>>)>> {
    let mut paths = vec![
        workspace.manifest_path.clone(),
        workspace.root_dir.join(avocet_pkg::LOCKFILE_NAME),
    ];
    paths.extend(
        workspace
            .packages
            .iter()
            .map(|package| package.manifest_path.clone()),
    );
    paths.sort();
    paths.dedup();

    paths
        .into_iter()
        .map(|path| {
            let contents = match fs::read(&path) {
                Ok(contents) => Some(contents),
                Err(error) if error.kind() == ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            Ok((path, contents))
        })
        .collect()
}

fn round2(ms: f64) -> f64 {
    (ms * 100.0).round() / 100.0
}

fn json_rpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn json_rpc_error(id: Value, code: i32, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into()
        }
    })
}

fn tool_definitions() -> Value {
    json!({
        "tools": [
            {
                "name": "avocet_check",
                "description": "Validate Avocet (.avo) virtual buffers in memory (parse, HIR type check, MIR MVS aliasing/mutability check) without writing to disk and return RFC-0002 AI-JSON v1.0 diagnostics.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "files": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "path": { "type": "string" },
                                    "content": { "type": "string" }
                                },
                                "required": ["path", "content"]
                            }
                        },
                        "include_patches": {
                            "type": "boolean",
                            "default": true
                        },
                        "approve_contract_changes": {
                            "type": "boolean",
                            "default": false
                        }
                    },
                    "required": ["files"]
                }
            },
            {
                "name": "avocet_apply_patch",
                "description": "Apply a compiler-generated deterministic patch_id (e.g. 'p1' or 'diag_01:p1') to an in-memory virtual buffer, immediately re-validate via salsa, and optionally execute inline tests.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file": { "type": "string" },
                        "patch_id": { "type": "string" },
                        "run_tests": { "type": "boolean", "default": false }
                    },
                    "required": ["file", "patch_id"]
                }
            },
            {
                "name": "avocet_query_symbol",
                "description": "Query exact signatures, requires/ensures contracts, struct invariants, fields/variants/methods, and usage examples for project or standard library symbols (e.g. 'std.http.get_json', 'bank.withdraw', 'Temperature'), and C header / Python stub symbols projected to Avocet types ('c:sqlite3.h:sqlite3_open', 'c:sqlite3.h:SQLITE_ROW', 'py:numpy:mean', 'py:math:sqrt').",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "depth": { "type": "integer", "minimum": 1, "maximum": 4, "default": 1 }
                    },
                    "required": ["query"]
                }
            },
            {
                "name": "avocet_run_tests",
                "description": "Compile and run inline `test` blocks with runtime requires/old/ensures contract verification via Cranelift JIT directly from in-memory virtual buffers (or disk).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target_files": {
                            "type": "array",
                            "items": { "type": "string" }
                        },
                        "filter": { "type": "string" }
                    },
                    "required": ["target_files"]
                }
            },
            {
                "name": "avocet_slice_context",
                "description": "Extract the minimal call-graph and type-dependency context required to edit a target symbol within a strict token budget (`max_tokens`), returning compressed signatures, contracts, and the call graph.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file": { "type": "string" },
                        "symbol_name": { "type": "string" },
                        "max_tokens": { "type": "integer", "minimum": 64, "default": 2000 }
                    },
                    "required": ["file", "symbol_name"]
                }
            },
            {
                "name": "avocet_profile_hal",
                "description": "Analyze JSON lines captured from stderr with AVOCET_HAL_TRACE=1. Summarizes transfer bytes, elapsed time, fallback reasons and identifies repeated GPU readback followed by upload of the same list.",
                "inputSchema": {
                    "type": "object",
                    "properties": {"trace": {"type": "string"}},
                    "required": ["trace"]
                }
            }
        ]
    })
}

/// The libraries a build links for `use c "header"` (NAT-4): every `[native] libs` entry
/// with its package, then the library the header implies unless the package whose
/// `include-dirs` hold the header declares `libs`.
fn native_link_libraries(
    plans: &[avocet_pkg::NativePlan],
    header_name: &str,
    header_path: &Path,
) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut replaced = false;
    for plan in plans {
        for lib in &plan.libs {
            let entry = json!({ "library": lib.value, "package": lib.package });
            if !out.contains(&entry) {
                out.push(entry);
            }
        }
        replaced |= plan.include_dirs.iter().any(|d| {
            header_path.starts_with(&d.value) && plan.replaces_header_libs.contains(&d.package)
        });
    }
    if !replaced && let Some(lib) = avocet_ffi::default_link_library(header_name) {
        let implied = json!({ "library": lib, "package": Value::Null, "implied_by_header": true });
        if !out.iter().any(|e| e["library"] == implied["library"]) {
            out.push(implied);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(server: &mut McpServer, files: &[(&str, &str)]) -> Value {
        let files: Vec<_> = files
            .iter()
            .map(|(path, content)| json!({ "path": path, "content": content }))
            .collect();
        server.tool_check(json!({ "files": files })).unwrap()
    }

    /// The number of Salsa inputs changed so far: each change starts a revision.
    fn revision(server: &McpServer) -> usize {
        let revision = salsa::plumbing::current_revision(&server.db);
        format!("{revision:?}")[1..].parse().unwrap()
    }

    /// A diagnostic that a file causes in a module it uses names that module in its edits.
    #[test]
    fn a_patch_changes_the_files_that_its_edits_name() {
        let mut server = McpServer::new();
        let lib = "pub fn one() -> i64 { return 2 }\n";
        let main = "use patched\npub fn main() { println(patched.one()) }\n";
        check(&mut server, &[("patched.avo", lib), ("main.avo", main)]);

        let source = SourceFile::new("patched.avo", lib);
        let two = lib.find('2').unwrap();
        let edit = source.text_edit(avocet_diag::ByteSpan::new(two, two + 1), "1");
        let mut patch = Patch::review_unsupported_operation("Return one", "");
        patch.patch_id = "p1".to_string();
        patch.edits = vec![edit];
        let diagnostic = Diagnostic::builder(avocet_diag::ErrorCode::E4001, "caused by 'main'")
            .with_patch(patch)
            .build();
        let report = AiJsonReport::from_diagnostics(vec![diagnostic]);
        server.last_reports.insert("main.avo".to_string(), report);

        let applied = server
            .tool_apply_patch(json!({ "file": "main.avo", "patch_id": "p1" }))
            .unwrap();
        let fixed = lib.replace('2', "1");
        assert_eq!(applied["content"], main);
        assert_eq!(
            applied["other_files"],
            json!([{ "file": "patched.avo", "content": fixed }])
        );
        assert_eq!(applied["check"]["status"], "ok", "{applied:#}");
        let text = server.files["patched.avo"].text(&server.db);
        assert_eq!(*text, fixed);
    }

    #[test]
    fn an_edit_changes_only_the_edited_text_input() {
        let mut server = McpServer::new();
        let main = "use mid\nuse lib\npub fn main() { println(mid.make().v + lib.N) }\n";
        let checked = check(
            &mut server,
            &[
                ("main.avo", main),
                (
                    "mid.avo",
                    "use lib\npub fn make() -> lib.Acc { return lib.Acc { v: 1 } }\n",
                ),
                (
                    "lib.avo",
                    "pub const N: i64 = 1\npub struct Acc { pub v: i64 }\n",
                ),
            ],
        );
        assert_eq!(checked["status"], "ok", "{checked:#}");
        for step in 0..3 {
            let before = revision(&server);
            let edited = main.replace(".v +", &format!(".v + {step} +"));
            check(&mut server, &[("main.avo", &edited)]);
            check(&mut server, &[("main.avo", &edited)]);
            assert_eq!(revision(&server) - before, 1, "only the text of 'main'");
        }
    }

    #[test]
    fn cyclic_imports_store_acyclic_stable_deps_and_preserve_unrelated_modules() {
        let mut server = McpServer::new();
        let unrelated = "pub fn square(x: i64) -> i64 { return x * x }\n";
        let leaf = "pub fn one() -> i64 { return 1 }\n";
        let a_cyclic =
            "use b\nuse leaf\npub fn fa(n: i64) -> i64 { return b.fb(n) + leaf.one() }\n";
        let b_cyclic =
            "use a\nuse leaf\npub fn fb(n: i64) -> i64 { return a.fa(n) + leaf.one() }\n";
        let a_clean = "use leaf\npub fn fa(n: i64) -> i64 { return n + leaf.one() }\n";

        let report = check(
            &mut server,
            &[
                ("unrelated.avo", unrelated),
                ("leaf.avo", leaf),
                ("a.avo", a_cyclic),
                ("b.avo", b_cyclic),
            ],
        );
        assert_eq!(report["status"], "error", "{report:#}");
        let diagnostics = report["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 2, "{report:#}");
        for (file, line, col) in [("a.avo", 1, 5), ("b.avo", 1, 5)] {
            assert!(
                diagnostics.iter().any(|d| d["code"] == "E4002"
                    && d["spans"][0]["file"] == file
                    && d["spans"][0]["line"] == line
                    && d["spans"][0]["col_start"] == col),
                "expected E4002 at {file}:{line}:{col}, got {report:#}"
            );
        }
        assert!(
            diagnostics.iter().all(|d| d["code"] != "E4017"),
            "unexpected E4017: {report:#}"
        );

        // Cyclic edges live in `errors` only; repeated checks in any order cause zero Salsa
        // revisions.
        let before = revision(&server);
        check(&mut server, &[("b.avo", b_cyclic), ("a.avo", a_cyclic)]);
        check(&mut server, &[("unrelated.avo", unrelated)]);
        assert_eq!(revision(&server), before);

        // Breaking the cycle clears E4002 on both files without mutating unrelated `VirtualDeps`.
        let unrelated_deps = server.file_deps["unrelated.avo"];
        let unrelated_imports_before = unrelated_deps.imports(&server.db).clone();
        let fixed = check(&mut server, &[("a.avo", a_clean), ("b.avo", b_cyclic)]);
        assert_eq!(fixed["status"], "ok", "{fixed:#}");
        assert_eq!(server.file_deps["unrelated.avo"], unrelated_deps);
        assert_eq!(
            unrelated_deps.imports(&server.db),
            &unrelated_imports_before
        );

        // Re-introducing the cycle restores E4002 on both files.
        let broken_again = check(&mut server, &[("a.avo", a_cyclic), ("b.avo", b_cyclic)]);
        assert_eq!(broken_again["status"], "error", "{broken_again:#}");
        assert_eq!(
            broken_again["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|d| d["code"] == "E4002")
                .count(),
            2,
            "{broken_again:#}"
        );
    }
}
