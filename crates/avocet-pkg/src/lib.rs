//! Avocet Package Manager (`avocet pkg`) manifest, lockfile, SHA-256 content hashing,
//! and local (`path`) / Git (`git`) dependency resolution (Week 30). Shared by the CLI and
//! the language server, which resolves offline ([`resolve_workspace_offline`]).
//!
//! Zero external TOML/crypto crate dependencies so the entire compiler workspace stays 100%
//! offline-buildable while producing deterministic `Avocet.toml` and `Avocet.lock` files.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as IoWrite;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(windows)]
use std::thread;
#[cfg(windows)]
use std::time::{Duration, Instant};

mod file_lock;
mod git;
mod git_dependency;
mod native;
mod snapshot;
mod version_tag;

pub use file_lock::{FileLock, LockMode};
use git_dependency::{GitDependencies, GitSource, lock_source};
use native::{BUILD_TABLE, NativeBuildDraft};
pub use native::{
    BuiltLibrary, NativeBuildSpec, NativeBuildUnit, NativeItem, NativeLanguage, NativeLibraryKind,
    NativePlan, NativeSourceId, NativeSpec, NativeStandard, NativeTable, TargetOs,
    lexical_normalize, shared_library_file_name,
};
use snapshot::{SnapshotCache, StagedSnapshot};
pub use snapshot::{SnapshotGuards, SnapshotUse};
use version_tag::validate_tag;

pub const MANIFEST_FILE: &str = "Avocet.toml";
pub const LOCKFILE_NAME: &str = "Avocet.lock";
pub const LOCKFILE_VERSION: u32 = 3;

static ATOMIC_FILE_SEQ: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static TRANSACTION_TEST_FAILURES: std::sync::OnceLock<std::sync::Mutex<BTreeSet<String>>> =
    std::sync::OnceLock::new();

/// Process-safe exclusive lock for dependency graph and source-cache transactions.
struct WorkspaceLock {
    _lock: FileLock,
}

impl WorkspaceLock {
    fn acquire(root: &Path) -> Result<Self, String> {
        let path = root.join(".avocet").join("workspace.lock");
        let lock = FileLock::wait(&path, LockMode::Exclusive).map_err(|error| {
            format!(
                "failed to acquire workspace lock '{}': {error}",
                path.display()
            )
        })?;
        Ok(Self { _lock: lock })
    }

    /// Starts a command that may change the workspace: waits for other commands, then finishes
    /// or removes what an interrupted one left.
    fn begin(manifest_path: &Path) -> Result<Self, String> {
        let root = manifest_path.parent().unwrap_or(Path::new("."));
        let lock = Self::acquire(root)?;
        recover_transaction(manifest_path)?;
        SnapshotCache::new(root).clear_staging();
        Ok(lock)
    }
}

/// Parsed `Avocet.toml` manifest supporting single packages, workspaces, and hybrid roots.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    pub package: Option<PackageMeta>,
    pub workspace: Option<WorkspaceMeta>,
    pub dependencies: BTreeMap<String, DependencySpec>,
    /// `[native]` and its platform tables (NAT-1).
    pub native: NativeSpec,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageMeta {
    pub name: String,
    pub version: String,
    pub edition: String,
    pub entry: Option<String>,
    pub exports: Vec<String>,
}

impl Default for PackageMeta {
    fn default() -> Self {
        Self {
            name: String::new(),
            version: "0.1.0".to_string(),
            edition: "2026".to_string(),
            entry: None,
            exports: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceMeta {
    pub members: Vec<String>,
    pub default_member: Option<String>,
}

/// Dependency declaration inside `[dependencies]`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DependencySpec {
    pub version: Option<String>,
    pub path: Option<String>,
    pub git: Option<String>,
    /// Release tag of a Git dependency (RFC-0032).
    pub tag: Option<String>,
}

impl DependencySpec {
    pub fn format_toml_inline(&self) -> String {
        if self.path.is_none()
            && self.git.is_none()
            && self.tag.is_none()
            && let Some(ver) = &self.version
        {
            return format!("\"{}\"", escape_toml_str(ver));
        }

        let mut parts = Vec::new();
        if let Some(p) = &self.path {
            parts.push(format!("path = \"{}\"", escape_toml_str(p)));
        }
        if let Some(g) = &self.git {
            parts.push(format!("git = \"{}\"", escape_toml_str(g)));
        }
        if let Some(t) = &self.tag {
            parts.push(format!("tag = \"{}\"", escape_toml_str(t)));
        }
        if let Some(v) = &self.version {
            parts.push(format!("version = \"{}\"", escape_toml_str(v)));
        }
        format!("{{ {} }}", parts.join(", "))
    }
}

/// Origin of a resolved package recorded in `Avocet.lock`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageSource {
    /// Local filesystem path (stored relative to workspace root when inside it, `/` normalized).
    Path(String),
    /// Commit `rev` of a Git repository, selected by the release tag `tag`.
    Git {
        url: String,
        tag: String,
        rev: String,
    },
}

impl PackageSource {
    pub fn lock_source_string(&self) -> String {
        match self {
            PackageSource::Path(rel) => format!("path:{rel}"),
            PackageSource::Git { url, .. } => lock_source(url),
        }
    }

    pub fn short_label(&self) -> String {
        match self {
            PackageSource::Path(rel) => format!("path:{rel}"),
            PackageSource::Git { url, tag, rev } => {
                let short = &rev[..rev.len().min(8)];
                format!("{}@{tag}, {short}", lock_source(url))
            }
        }
    }
}

/// Fully resolved package ready for multi-module parsing, HIR/MIR lowering, and codegen.
#[derive(Clone, Debug)]
pub struct ResolvedPackage {
    pub name: String,
    pub module_name: String,
    pub version: String,
    pub entry_file: PathBuf,
    pub manifest_path: PathBuf,
    pub exports: Vec<String>,
    pub has_main_entry: bool,
    pub source: PackageSource,
    /// Checksum of the package's files, computed during this resolution. Empty when it did not
    /// read them: for path packages offline, and for every package in an editor.
    pub checksum: String,
    pub declaration_fingerprint: String,
    pub dependencies: Vec<String>,
    pub is_workspace_member: bool,
    /// The package's `[native]` tables, as written.
    pub native: NativeSpec,
}

/// Topologically ordered workspace/project package graph.
#[derive(Clone, Debug)]
pub struct ResolvedWorkspace {
    pub root_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub workspace_members: Vec<String>,
    pub default_member: Option<String>,
    /// Ordered with dependencies BEFORE dependents.
    pub packages: Vec<ResolvedPackage>,
    /// Problems that did not stop the resolution, for the command to print.
    pub warnings: Vec<String>,
    /// Unavailable Git dependencies in an editor's read-only resolution.
    pub offline_issues: Vec<OfflineDependencyIssue>,
    /// The cached sources of Git dependencies. Keep this while the source files are in use: it
    /// holds locks that stop other processes from replacing them.
    pub snapshots: SnapshotUse,
}

/// Why an editor could not resolve a declared Git dependency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OfflineDependencyCause {
    MissingLock,
    StaleLock,
    MissingSnapshot,
}

/// A Git dependency omitted from read-only editor analysis and the reason it was omitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfflineDependencyIssue {
    pub owner: String,
    pub dependency: String,
    pub cause: OfflineDependencyCause,
}

impl OfflineDependencyIssue {
    /// Explains the problem and how to recover without assigning a diagnostic code.
    pub fn message(&self) -> String {
        let reason = match self.cause {
            OfflineDependencyCause::MissingLock => "the lockfile is missing",
            OfflineDependencyCause::StaleLock => "the lockfile does not match the Git dependency",
            OfflineDependencyCause::MissingSnapshot => "the locked source snapshot is unavailable",
        };
        let mut message = format!(
            "Git dependency '{}' cannot be analyzed because {reason}; run `avocet pkg lock` online in the workspace",
            self.dependency
        );
        if self.cause == OfflineDependencyCause::StaleLock {
            message.push_str(&format!("; if that reports an untagged or unrecoverable locked commit, run `avocet pkg update {}` to select a version (this can change the locked commit)", self.dependency));
        }
        message
    }
}

/// One package whose locked source changed during an explicit update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageUpdate {
    pub name: String,
    pub old_tag: Option<String>,
    pub new_tag: Option<String>,
    pub old_rev: Option<String>,
    pub new_rev: Option<String>,
}

impl ResolvedPackage {
    /// The directory of the package's manifest.
    pub fn root(&self) -> &Path {
        self.manifest_path.parent().unwrap_or(Path::new("."))
    }
}

impl ResolvedWorkspace {
    pub fn package_by_name(&self, name: &str) -> Option<&ResolvedPackage> {
        self.packages.iter().find(|p| p.name == name)
    }

    /// Returns the read-only resolution issue affecting an import, if any.
    pub fn offline_issue_for_import(
        &self,
        owner: &ResolvedPackage,
        import: &str,
    ) -> Option<&OfflineDependencyIssue> {
        let head = import.split('.').next()?;
        if head == "std" {
            return None;
        }
        self.offline_issues.iter().find(|issue| {
            issue.owner == owner.name
                && issue.dependency.replace('-', "_") == head
                && owner.dependencies.contains(&issue.dependency)
        })
    }

    /// Resolves an ordinary import within the importing package's scope.
    pub fn resolve_import(
        &self,
        owner: &ResolvedPackage,
        import: &str,
    ) -> Result<Option<ResolvedModule>, String> {
        let (head, tail) = import.split_once('.').unwrap_or((import, ""));
        if head == "std" {
            return Ok(None);
        }
        if let Some(dependency) = owner
            .dependencies
            .iter()
            .find(|name| name.replace('-', "_") == head)
        {
            if let Some(issue) = self.offline_issue_for_import(owner, import) {
                return Err(issue.message());
            }
            let package = self.package_by_name(dependency).ok_or_else(|| {
                format!("Dependency '{dependency}' is unavailable for import '{import}'.")
            })?;
            if tail.is_empty() {
                return Ok(Some(package.entry_module()));
            }
            let module = package.submodule(tail).ok_or_else(|| {
                format!("Module '{import}' does not exist in package '{dependency}'.")
            })?;
            if !package.exports.iter().any(|export| export == tail) {
                return Err(format!(
                    "Module '{import}' is private. Add '{tail}' to '[package].exports' in package '{dependency}' to expose it."
                ));
            }
            return Ok(Some(module));
        }
        owner
            .submodule(import)
            .map(Some)
            .ok_or_else(|| format!("Undefined module '{import}' in package '{}'.", owner.name))
    }

    /// Selects the executable entry package (`--package`, `default-member`, or sole `fn main()`).
    pub fn select_entry_package(&self, explicit: Option<&str>) -> Result<&ResolvedPackage, String> {
        if let Some(pkg_name) = explicit {
            return self.package_by_name(pkg_name).ok_or_else(|| {
                format!(
                    "package '{pkg_name}' not found in workspace '{}'",
                    self.manifest_path.display()
                )
            });
        }

        if let Some(def) = &self.default_member
            && let Some(pkg) = self.package_by_name(def)
        {
            return Ok(pkg);
        }

        let main_members: Vec<&ResolvedPackage> = self
            .packages
            .iter()
            .filter(|p| p.is_workspace_member && p.has_main_entry)
            .collect();
        if main_members.len() == 1 {
            return Ok(main_members[0]);
        }

        let all_members: Vec<&ResolvedPackage> = self
            .packages
            .iter()
            .filter(|p| p.is_workspace_member)
            .collect();
        if all_members.len() == 1 {
            return Ok(all_members[0]);
        }

        if main_members.is_empty() {
            let names: Vec<&str> = all_members.iter().map(|p| p.name.as_str()).collect();
            return Err(format!(
                "no executable workspace member with `fn main()` found (members: {}); pass `--package <name>`",
                names.join(", ")
            ));
        }

        let names: Vec<&str> = main_members.iter().map(|p| p.name.as_str()).collect();
        Err(format!(
            "multiple executable workspace members found ({}); pass `--package <name>` or set `default-member` in `[workspace]`",
            names.join(", ")
        ))
    }

    /// Builds a deterministic `Avocet.lock` model from this resolved graph.
    pub fn to_lockfile(&self) -> Lockfile {
        let mut pkgs: Vec<LockedPackage> = self
            .packages
            .iter()
            .map(|p| LockedPackage {
                name: p.name.clone(),
                version: p.version.clone(),
                source: p.source.lock_source_string(),
                tag: match &p.source {
                    PackageSource::Git { tag, .. } => Some(tag.clone()),
                    PackageSource::Path(_) => None,
                },
                rev: match &p.source {
                    PackageSource::Git { rev, .. } => Some(rev.clone()),
                    PackageSource::Path(_) => None,
                },
                checksum: match &p.source {
                    PackageSource::Path(_) => String::new(),
                    PackageSource::Git { .. } => p.checksum.clone(),
                },
                declaration_fingerprint: p.declaration_fingerprint.clone(),
                dependencies: p.dependencies.clone(),
            })
            .collect();
        pkgs.sort_by(|a, b| a.name.cmp(&b.name));
        Lockfile {
            lockfile_version: LOCKFILE_VERSION,
            packages: pkgs,
        }
    }

    /// Writes `Avocet.lock` next to the root `Avocet.toml` and returns its path.
    pub fn write_lockfile(&self) -> Result<PathBuf, String> {
        let _workspace_lock = WorkspaceLock::acquire(&self.root_dir)?;
        self.write_lockfile_locked()
    }

    fn write_lockfile_locked(&self) -> Result<PathBuf, String> {
        let lock_path = self.root_dir.join(LOCKFILE_NAME);
        let serialized = self.to_lockfile().to_toml_string();
        // Git may check the file out with CRLF. Rewriting it would only show it as modified.
        if fs::read_to_string(&lock_path)
            .is_ok_and(|existing| existing.replace("\r\n", "\n") == serialized)
        {
            return Ok(lock_path);
        }
        Self::atomic_replace_file(&lock_path, serialized.as_bytes())?;
        Ok(lock_path)
    }

    /// Replaces one file atomically. The temporary file is created beside the destination so the
    /// final rename stays on one filesystem. This is the lockfile transaction commit primitive.
    fn atomic_replace_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
        let parent = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create '{}': {e}", parent.display()))?;
        let label = match path.file_name().and_then(|name| name.to_str()) {
            Some(MANIFEST_FILE) => "manifest-atomic",
            Some(LOCKFILE_NAME) => "lock-atomic",
            _ => "file-atomic",
        };
        let seq = ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".avocet-tmp-{}-{seq}", std::process::id()));
        let result = (|| {
            transaction_test_fail(&format!("{label}-before-temp-create"))?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)
                .map_err(|e| {
                    format!("failed to create temporary file '{}': {e}", temp.display())
                })?;
            transaction_test_fail(&format!("{label}-after-temp-create"))?;
            file.write_all(bytes)
                .map_err(|e| format!("failed to write temporary file '{}': {e}", temp.display()))?;
            transaction_test_fail(&format!("{label}-after-temp-write"))?;
            file.sync_all()
                .map_err(|e| format!("failed to sync temporary file '{}': {e}", temp.display()))?;
            transaction_test_fail(&format!("{label}-after-temp-sync"))?;
            drop(file);
            transaction_test_fail(&format!("{label}-before-rename"))?;
            Self::replace_file(&temp, path)?;
            transaction_test_fail(&format!("{label}-after-rename"))?;
            transaction_test_fail(&format!("{label}-before-directory-sync"))?;
            sync_directory(parent)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }

    #[cfg(not(windows))]
    fn replace_file(temp: &Path, destination: &Path) -> Result<(), String> {
        fs::rename(temp, destination).map_err(|e| {
            format!(
                "failed to atomically replace '{}': {e}",
                destination.display()
            )
        })
    }

    #[cfg(windows)]
    #[allow(unsafe_code)]
    fn replace_file(temp: &Path, destination: &Path) -> Result<(), String> {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "Kernel32")]
        unsafe extern "system" {
            fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
        }
        let from: Vec<u16> = temp.as_os_str().encode_wide().chain(Some(0)).collect();
        let to: Vec<u16> = destination
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
        // Windows can report access denied for a destination held without delete sharing.
        // Retry that and sharing/lock violations without removing the destination.
        for attempt in 0..=4 {
            // SAFETY: both paths are NUL-terminated UTF-16 and point to live buffers.
            let ok = unsafe {
                MoveFileExW(
                    from.as_ptr(),
                    to.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            if ok != 0 {
                return Ok(());
            }
            let error = std::io::Error::last_os_error();
            if attempt == 4 || !matches!(error.raw_os_error(), Some(5 | 32 | 33)) {
                return Err(format!(
                    "failed to atomically replace '{}': {error}",
                    destination.display()
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        unreachable!()
    }

    /// Formats a human-readable ASCII dependency tree for `avocet pkg tree`.
    pub fn format_tree(&self) -> String {
        let by_name: HashMap<&str, &ResolvedPackage> =
            self.packages.iter().map(|p| (p.name.as_str(), p)).collect();
        let mut out = String::new();
        for (idx, member) in self.workspace_members.iter().enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            if let Some(pkg) = by_name.get(member.as_str()) {
                let _ = writeln!(
                    out,
                    "{} v{} ({})",
                    pkg.name,
                    pkg.version,
                    pkg.source.short_label()
                );
                let mut visited = BTreeSet::new();
                visited.insert(pkg.name.as_str());
                format_tree_children(pkg, &by_name, "", &mut visited, &mut out);
            }
        }
        out
    }
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> Result<(), String> {
    fs::File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| format!("failed to persist directory '{}': {error}", path.display()))
}

// MoveFileExW with MOVEFILE_WRITE_THROUGH is used for all Windows renames below.
#[cfg(windows)]
fn sync_directory(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn sync_directory(_path: &Path) -> Result<(), String> {
    Err("durable directory synchronization is unsupported on this platform".into())
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn durable_rename_directory(source: &Path, destination: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    let from: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    // Windows denies renaming a directory while any file inside it is open, even with full
    // sharing. Antivirus and indexing software can open the files just written here, and holds
    // of over 400 ms were seen under load. A failed call changes nothing, so retry it for a
    // limited time; a lasting denial is still reported.
    const RETRY_LIMIT: Duration = Duration::from_secs(5);
    let started = Instant::now();
    let mut delay = Duration::from_millis(5);
    loop {
        // SAFETY: both paths are NUL-terminated UTF-16 and point to live buffers.
        let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) };
        if ok != 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if started.elapsed() >= RETRY_LIMIT || !matches!(error.raw_os_error(), Some(5 | 32 | 33)) {
            return Err(format!(
                "failed to move '{}' to '{}': {error}",
                source.display(),
                destination.display()
            ));
        }
        thread::sleep(delay);
        delay = (delay * 2).min(Duration::from_millis(100));
    }
}

#[cfg(not(windows))]
fn durable_rename_directory(source: &Path, destination: &Path) -> Result<(), String> {
    fs::rename(source, destination).map_err(|error| {
        format!(
            "failed to move '{}' to '{}': {error}",
            source.display(),
            destination.display()
        )
    })?;
    sync_directory(destination.parent().unwrap_or(Path::new(".")))
}

fn write_synced_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| {
            format!(
                "failed to create journal file '{}': {error}",
                path.display()
            )
        })?;
    file.write_all(bytes)
        .map_err(|error| format!("failed to write journal file '{}': {error}", path.display()))?;
    file.sync_all().map_err(|error| {
        format!(
            "failed to persist journal file '{}': {error}",
            path.display()
        )
    })
}

fn bytes_digest(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("sha256:{}", hasher.finalize_hex())
}

#[derive(Clone, Debug)]
pub struct ResolvedModule {
    pub package: String,
    pub name: String,
    pub path: PathBuf,
}

impl ResolvedPackage {
    pub fn entry_module(&self) -> ResolvedModule {
        ResolvedModule {
            package: self.name.clone(),
            name: self.module_name.clone(),
            path: self.entry_file.clone(),
        }
    }

    pub fn submodule(&self, module: &str) -> Option<ResolvedModule> {
        if !valid_module_path(module) {
            return None;
        }
        let root = self.entry_file.parent()?;
        let relative: PathBuf = module.split('.').collect();
        let path = root.join(relative).with_extension("avo");
        if path == self.entry_file {
            return Some(self.entry_module());
        }
        path.is_file().then(|| ResolvedModule {
            package: self.name.clone(),
            name: format!("{}.{module}", self.module_name),
            path,
        })
    }

    pub fn module_name_for_file(&self, file: &Path) -> Option<String> {
        if file == self.entry_file {
            return Some(self.module_name.clone());
        }
        let relative = file.strip_prefix(self.entry_file.parent()?).ok()?;
        let without_ext = relative.with_extension("");
        let path = without_ext.to_str()?.replace(['/', '\\'], ".");
        valid_module_path(&path).then(|| format!("{}.{path}", self.module_name))
    }
}

fn valid_module_path(path: &str) -> bool {
    path.split('.').all(|segment| {
        let mut chars = segment.chars();
        chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
            && chars.all(|c| c == '_' || c.is_alphanumeric())
    })
}

fn format_tree_children<'a>(
    pkg: &'a ResolvedPackage,
    by_name: &HashMap<&'a str, &'a ResolvedPackage>,
    prefix: &str,
    visited: &mut BTreeSet<&'a str>,
    out: &mut String,
) {
    let total = pkg.dependencies.len();
    for (i, dep_name) in pkg.dependencies.iter().enumerate() {
        let is_last = i + 1 == total;
        let branch = if is_last { "└── " } else { "├── " };
        let next_prefix = format!("{prefix}{}", if is_last { "    " } else { "│   " });
        if let Some(dep) = by_name.get(dep_name.as_str()) {
            let already = !visited.insert(dep.name.as_str());
            let dup = if already { " (*)" } else { "" };
            let _ = writeln!(
                out,
                "{prefix}{branch}{} v{} ({}){dup}",
                dep.name,
                dep.version,
                dep.source.short_label()
            );
            if !already {
                format_tree_children(dep, by_name, &next_prefix, visited, out);
            }
        }
    }
}

/// Deterministic `Avocet.lock` lockfile representation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lockfile {
    pub lockfile_version: u32,
    pub packages: Vec<LockedPackage>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockedPackage {
    pub name: String,
    pub version: String,
    pub source: String,
    /// Release tag of a Git package. Lock v1 and v2 do not record it.
    pub tag: Option<String>,
    pub rev: Option<String>,
    pub checksum: String,
    pub declaration_fingerprint: String,
    pub dependencies: Vec<String>,
}

impl Lockfile {
    pub fn to_toml_string(&self) -> String {
        let mut out = String::new();
        out.push_str("# This file is automatically generated by `avocet pkg`.\n");
        out.push_str("# It is intended to be checked into version control.\n\n");
        let _ = writeln!(out, "lockfile_version = {}", self.lockfile_version);

        for pkg in &self.packages {
            out.push_str("\n[[package]]\n");
            let _ = writeln!(out, "name = \"{}\"", escape_toml_str(&pkg.name));
            let _ = writeln!(out, "version = \"{}\"", escape_toml_str(&pkg.version));
            let _ = writeln!(out, "source = \"{}\"", escape_toml_str(&pkg.source));
            if let Some(tag) = &pkg.tag {
                let _ = writeln!(out, "tag = \"{}\"", escape_toml_str(tag));
            }
            if let Some(rev) = &pkg.rev {
                let _ = writeln!(out, "rev = \"{}\"", escape_toml_str(rev));
            }
            let _ = writeln!(out, "checksum = \"{}\"", escape_toml_str(&pkg.checksum));
            let _ = writeln!(
                out,
                "declaration_fingerprint = \"{}\"",
                escape_toml_str(&pkg.declaration_fingerprint)
            );
            let deps: Vec<String> = pkg
                .dependencies
                .iter()
                .map(|d| format!("\"{}\"", escape_toml_str(d)))
                .collect();
            let _ = writeln!(out, "dependencies = [{}]", deps.join(", "));
        }
        out
    }

    pub fn parse(input: &str) -> Result<Self, String> {
        let mut lockfile_version = LOCKFILE_VERSION;
        let mut packages: Vec<LockedPackage> = Vec::new();
        let mut current: Option<LockedPackage> = None;

        for (line_no, raw) in logical_toml_lines(input) {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if line == "[[package]]" {
                if let Some(pkg) = current.take() {
                    packages.push(pkg);
                }
                current = Some(LockedPackage {
                    name: String::new(),
                    version: String::new(),
                    source: String::new(),
                    tag: None,
                    rev: None,
                    checksum: String::new(),
                    declaration_fingerprint: String::new(),
                    dependencies: Vec::new(),
                });
                continue;
            }
            let (key, val_raw) = split_key_value(line)
                .ok_or_else(|| format!("Avocet.lock line {line_no}: expected `key = value`"))?;
            if let Some(pkg) = &mut current {
                match key {
                    "name" => pkg.name = parse_toml_string(val_raw)?,
                    "version" => pkg.version = parse_toml_string(val_raw)?,
                    "source" => pkg.source = parse_toml_string(val_raw)?,
                    "tag" => pkg.tag = Some(parse_toml_string(val_raw)?),
                    "rev" => pkg.rev = Some(parse_toml_string(val_raw)?),
                    "checksum" => pkg.checksum = parse_toml_string(val_raw)?,
                    "declaration_fingerprint" => {
                        pkg.declaration_fingerprint = parse_toml_string(val_raw)?
                    }
                    "dependencies" => pkg.dependencies = parse_toml_string_array(val_raw)?,
                    other => {
                        return Err(format!(
                            "Avocet.lock line {line_no}: unknown package field '{other}'"
                        ));
                    }
                }
            } else if key == "lockfile_version" {
                lockfile_version = val_raw.trim().parse::<u32>().map_err(|_| {
                    format!("Avocet.lock line {line_no}: invalid lockfile_version '{val_raw}'")
                })?;
            }
        }

        if let Some(pkg) = current {
            packages.push(pkg);
        }

        Ok(Self {
            lockfile_version,
            packages,
        })
    }
}

impl Manifest {
    pub fn load(path: &Path) -> Result<Self, String> {
        let content = fs::read_to_string(path)
            .map_err(|e| format!("failed to read manifest '{}': {e}", path.display()))?;
        Self::parse(&content).map_err(|e| format!("invalid manifest '{}': {e}", path.display()))
    }

    pub fn parse(input: &str) -> Result<Self, String> {
        #[derive(Clone, Debug)]
        enum Section {
            Root,
            Package,
            Workspace,
            Dependencies,
            DependencySubtable(String),
            Native(Option<TargetOs>),
            NativeBuild,
        }

        let mut manifest = Manifest::default();
        let mut section = Section::Root;
        // The `[[native.build]]` item being read.
        let mut build: Option<NativeBuildDraft> = None;

        for (line_no, raw) in logical_toml_lines(input) {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                if let Some(done) = build.take() {
                    done.finish(&mut manifest.native.builds)?;
                }
                let header = line[1..line.len() - 1].trim();
                section = match header {
                    h if h
                        .strip_prefix('[')
                        .and_then(|h| h.strip_suffix(']'))
                        .is_some_and(|h| h.trim() == "native.build") =>
                    {
                        build = Some(NativeBuildDraft::new(line_no));
                        Section::NativeBuild
                    }
                    "package" => {
                        manifest.package.get_or_insert_with(PackageMeta::default);
                        Section::Package
                    }
                    "workspace" => {
                        manifest
                            .workspace
                            .get_or_insert_with(WorkspaceMeta::default);
                        Section::Workspace
                    }
                    "dependencies" => Section::Dependencies,
                    h if h.starts_with("dependencies.") => {
                        let dep_name = h.trim_start_matches("dependencies.").trim().to_string();
                        if dep_name.is_empty() {
                            return Err(format!("line {line_no}: empty dependency table name"));
                        }
                        manifest.dependencies.entry(dep_name.clone()).or_default();
                        Section::DependencySubtable(dep_name)
                    }
                    h if NativeSpec::section(h).is_some() => {
                        let os = NativeSpec::section(h)
                            .unwrap()
                            .map_err(|e| format!("line {line_no}: {e}"))?;
                        Section::Native(os)
                    }
                    other => {
                        return Err(format!("line {line_no}: unsupported section '[{other}]'"));
                    }
                };
                continue;
            }

            let (key, val_raw) = split_key_value(line)
                .ok_or_else(|| format!("line {line_no}: expected `key = value`"))?;

            match &section {
                Section::Root => {
                    return Err(format!(
                        "line {line_no}: unexpected top-level key '{key}' outside a section"
                    ));
                }
                Section::Package => {
                    let pkg = manifest.package.get_or_insert_with(PackageMeta::default);
                    match key {
                        "name" => pkg.name = parse_toml_string(val_raw)?,
                        "version" => pkg.version = parse_toml_string(val_raw)?,
                        "edition" => pkg.edition = parse_toml_string(val_raw)?,
                        "entry" => pkg.entry = Some(parse_toml_string(val_raw)?),
                        "exports" => pkg.exports = parse_toml_string_array(val_raw)?,
                        other => {
                            return Err(format!("line {line_no}: unknown [package] key '{other}'"));
                        }
                    }
                }
                Section::Workspace => {
                    let ws = manifest
                        .workspace
                        .get_or_insert_with(WorkspaceMeta::default);
                    match key {
                        "members" => ws.members = parse_toml_string_array(val_raw)?,
                        "default-member" | "default_member" => {
                            ws.default_member = Some(parse_toml_string(val_raw)?);
                        }
                        other => {
                            return Err(format!(
                                "line {line_no}: unknown [workspace] key '{other}'"
                            ));
                        }
                    }
                }
                Section::Dependencies => {
                    let spec = parse_dep_value(key, val_raw)?;
                    manifest.dependencies.insert(key.to_string(), spec);
                }
                Section::DependencySubtable(dep_name) => {
                    let spec = manifest.dependencies.entry(dep_name.clone()).or_default();
                    apply_dep_field(dep_name, spec, key, val_raw)?;
                }
                Section::Native(os) => {
                    let table = match os {
                        Some(os) => format!("native.{}", os.table_name()),
                        None => "native".to_string(),
                    };
                    manifest
                        .native
                        .table_mut(*os)
                        .apply(&table, key, val_raw)
                        .map_err(|e| format!("line {line_no}: {e}"))?;
                }
                Section::NativeBuild => {
                    let item = build.as_mut().expect("the section starts an item");
                    item.apply(key, val_raw)
                        .map_err(|e| format!("line {line_no}: {e}"))?;
                }
            }
        }
        if let Some(done) = build {
            done.finish(&mut manifest.native.builds)?;
        }

        if let Some(pkg) = &manifest.package
            && pkg.name.is_empty()
        {
            return Err("[package] section is missing required field `name`".to_string());
        }
        // `use std.fs` always means the library of the toolchain.
        let names = manifest.package.iter().map(|pkg| &pkg.name);
        if let Some(name) = names
            .chain(manifest.dependencies.keys())
            .find(|name| name.split('.').next() == Some("std"))
        {
            return Err(format!(
                "package name '{name}' is reserved for the standard library"
            ));
        }
        if let Some(pkg) = &manifest.package {
            for module in &pkg.exports {
                if !valid_module_path(module) {
                    return Err(format!(
                        "invalid module path '{module}' in '[package].exports'"
                    ));
                }
            }
        }
        if manifest.package.is_none() && !manifest.native.is_empty() {
            let table = if manifest.native.builds.is_empty() {
                "[native]"
            } else {
                BUILD_TABLE
            };
            return Err(format!(
                "{table} describes a package and requires a `[package]` section"
            ));
        }
        if manifest.package.is_none() && manifest.workspace.is_none() {
            return Err("manifest must define `[package]` and/or `[workspace]`".to_string());
        }
        Ok(manifest)
    }

    pub fn to_toml_string(&self) -> String {
        let mut out = String::new();
        if let Some(pkg) = &self.package {
            out.push_str("[package]\n");
            let _ = writeln!(out, "name = \"{}\"", escape_toml_str(&pkg.name));
            let _ = writeln!(out, "version = \"{}\"", escape_toml_str(&pkg.version));
            let _ = writeln!(out, "edition = \"{}\"", escape_toml_str(&pkg.edition));
            if let Some(entry) = &pkg.entry {
                let _ = writeln!(out, "entry = \"{}\"", escape_toml_str(entry));
            }
            if !pkg.exports.is_empty() {
                let exports: Vec<_> = pkg
                    .exports
                    .iter()
                    .map(|module| format!("\"{}\"", escape_toml_str(module)))
                    .collect();
                let _ = writeln!(out, "exports = [{}]", exports.join(", "));
            }
        }
        if let Some(ws) = &self.workspace {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str("[workspace]\n");
            let members: Vec<String> = ws
                .members
                .iter()
                .map(|m| format!("\"{}\"", escape_toml_str(m)))
                .collect();
            let _ = writeln!(out, "members = [{}]", members.join(", "));
            if let Some(def) = &ws.default_member {
                let _ = writeln!(out, "default-member = \"{}\"", escape_toml_str(def));
            }
        }
        if !self.dependencies.is_empty() || self.package.is_some() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str("[dependencies]\n");
            for (name, spec) in &self.dependencies {
                let _ = writeln!(out, "{name} = {}", spec.format_toml_inline());
            }
        }
        self.native.write_toml(&mut out);
        out
    }
}

/// Walks up from `start` (file or directory) to find the nearest `Avocet.toml`.
pub fn discover_manifest(start: &Path) -> Result<PathBuf, String> {
    let candidate = if start.is_file() {
        if start.file_name().and_then(|s| s.to_str()) == Some(MANIFEST_FILE) {
            return Ok(start.to_path_buf());
        }
        start.parent().unwrap_or(start)
    } else {
        start
    };

    let abs = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("failed to read current directory: {e}"))?
            .join(candidate)
    };

    for dir in abs.ancestors() {
        let m = dir.join(MANIFEST_FILE);
        if m.is_file() {
            return Ok(m);
        }
    }

    Err(format!(
        "could not find `{MANIFEST_FILE}` in '{}' or any parent directory",
        start.display()
    ))
}

/// Initializes a new Avocet package directory with `Avocet.toml` and `src/main.avo` (or `src/lib.avo`).
pub fn init_package(dir: &Path, name: Option<&str>, is_lib: bool) -> Result<PathBuf, String> {
    fs::create_dir_all(dir)
        .map_err(|e| format!("failed to create directory '{}': {e}", dir.display()))?;
    let manifest_path = dir.join(MANIFEST_FILE);
    if manifest_path.exists() {
        return Err(format!(
            "`{MANIFEST_FILE}` already exists at '{}'",
            manifest_path.display()
        ));
    }

    let inferred_name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("avocet_pkg");
    let pkg_name = name.unwrap_or(inferred_name).replace(' ', "_");

    let manifest = Manifest {
        package: Some(PackageMeta {
            name: pkg_name.clone(),
            version: "0.1.0".to_string(),
            edition: "2026".to_string(),
            entry: None,
            exports: Vec::new(),
        }),
        workspace: None,
        dependencies: BTreeMap::new(),
        native: NativeSpec::default(),
    };
    fs::write(&manifest_path, manifest.to_toml_string())
        .map_err(|e| format!("failed to write '{}': {e}", manifest_path.display()))?;

    let src_dir = dir.join("src");
    fs::create_dir_all(&src_dir)
        .map_err(|e| format!("failed to create '{}': {e}", src_dir.display()))?;
    let entry_path = if is_lib {
        src_dir.join("lib.avo")
    } else {
        src_dir.join("main.avo")
    };
    if !entry_path.exists() {
        let starter = if is_lib {
            format!(
                "pub fn add(a: i64, b: i64) -> i64 {{\n    return a + b\n}}\n\ntest \"{pkg_name} add\" {{\n    assert add(2, 3) == 5\n}}\n"
            )
        } else {
            format!(
                "pub fn answer() -> i64 {{\n    return 42\n}}\n\npub fn main() {{\n    println(answer())\n}}\n\ntest \"{pkg_name} answer\" {{\n    assert answer() == 42\n}}\n"
            )
        };
        fs::write(&entry_path, starter)
            .map_err(|e| format!("failed to write '{}': {e}", entry_path.display()))?;
    }

    Ok(manifest_path)
}

/// Publishes a package snapshot and a deterministic version record to a local directory
/// registry. The registry layout is `packages/<name>/<version>/` plus
/// `index/<name>/<version>.toml`.
pub fn publish_local_package(
    manifest_path: &Path,
    registry_root: &Path,
) -> Result<(String, String, String), String> {
    let manifest_path = discover_manifest(manifest_path)?;
    let manifest = Manifest::load(&manifest_path)?;
    let package = manifest
        .package
        .as_ref()
        .ok_or_else(|| "cannot publish a virtual workspace; pass a package manifest".to_string())?;
    validate_registry_component("package name", &package.name)?;
    validate_registry_component("package version", &package.version)?;

    let package_root = manifest_path.parent().ok_or_else(|| {
        format!(
            "manifest '{}' has no parent directory",
            manifest_path.display()
        )
    })?;
    let published_dir = registry_root
        .join("packages")
        .join(&package.name)
        .join(&package.version);
    let index_dir = registry_root.join("index").join(&package.name);
    let index_file = index_dir.join(format!("{}.toml", package.version));
    if published_dir.exists() || index_file.exists() {
        return Err(format!(
            "{} {} is already published in registry '{}'",
            package.name,
            package.version,
            registry_root.display()
        ));
    }

    let packages_parent = published_dir
        .parent()
        .expect("version path has package parent");
    let index_temp = index_dir.join(format!(".{}.{}.tmp", package.version, std::process::id()));
    fs::create_dir_all(packages_parent)
        .and_then(|_| fs::create_dir_all(&index_dir))
        .map_err(|e| {
            format!(
                "failed to create local registry '{}': {e}",
                registry_root.display()
            )
        })?;
    let package_temp = published_dir.with_extension(format!("{}.tmp", std::process::id()));
    let result = (|| {
        let package_root = canonicalize_clean(package_root)?;
        let packages_parent = canonicalize_clean(packages_parent)?;
        if let Ok(relative) = packages_parent.strip_prefix(&package_root)
            && !relative
                .components()
                .any(|component| is_package_artifact(component.as_os_str()))
        {
            return Err("registry package directory is inside the package being published".into());
        }
        copy_package_tree(&package_root, &package_temp)?;
        let checksum = compute_package_checksum(&package_temp)?;
        fs::write(
            &index_temp,
            format!(
                "protocol_version = 1\nname = \"{}\"\nversion = \"{}\"\nchecksum = \"{}\"\npackage = \"../../packages/{}/{}\"\n",
                escape_toml_str(&package.name),
                escape_toml_str(&package.version),
                checksum,
                escape_toml_str(&package.name),
                escape_toml_str(&package.version),
            ),
        )
        .map_err(|e| format!("failed to write registry index '{}': {e}", index_temp.display()))?;
        fs::rename(&package_temp, &published_dir).map_err(|e| {
            format!(
                "failed to publish package into '{}': {e}",
                published_dir.display()
            )
        })?;
        if let Err(e) = fs::rename(&index_temp, &index_file) {
            let _ = fs::remove_dir_all(&published_dir);
            return Err(format!(
                "failed to publish registry index '{}': {e}",
                index_file.display()
            ));
        }
        Ok(checksum)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&package_temp);
        let _ = fs::remove_file(&index_temp);
    }
    let checksum = result?;
    Ok((package.name.clone(), package.version.clone(), checksum))
}

/// Resolves and verifies a package version from the local registry index protocol.
pub fn resolve_local_registry_package(
    registry_root: &Path,
    name: &str,
    version: &str,
) -> Result<PathBuf, String> {
    validate_registry_component("package name", name)?;
    validate_registry_component("package version", version)?;
    let index_path = registry_root
        .join("index")
        .join(name)
        .join(format!("{version}.toml"));
    let index = fs::read_to_string(&index_path).map_err(|e| {
        format!(
            "failed to read registry index '{}': {e}",
            index_path.display()
        )
    })?;
    let mut protocol = None;
    let mut indexed_name = None;
    let mut indexed_version = None;
    let mut expected_checksum = None;
    let mut package_rel = None;
    for (_, line) in logical_toml_lines(&index) {
        let Some((key, raw)) = split_key_value(&line) else {
            continue;
        };
        match key {
            "protocol_version" => protocol = raw.parse::<u32>().ok(),
            "name" => indexed_name = Some(parse_toml_string(raw)?),
            "version" => indexed_version = Some(parse_toml_string(raw)?),
            "checksum" => expected_checksum = Some(parse_toml_string(raw)?),
            "package" => package_rel = Some(parse_toml_string(raw)?),
            other => {
                return Err(format!(
                    "unknown registry index field '{other}' in '{}'",
                    index_path.display()
                ));
            }
        }
    }
    if protocol != Some(1)
        || indexed_name.as_deref() != Some(name)
        || indexed_version.as_deref() != Some(version)
    {
        return Err(format!(
            "registry index '{}' has an unsupported protocol or mismatched package identity",
            index_path.display()
        ));
    }
    let expected_checksum = expected_checksum
        .ok_or_else(|| format!("registry index '{}' has no checksum", index_path.display()))?;
    let package_rel = package_rel.ok_or_else(|| {
        format!(
            "registry index '{}' has no package path",
            index_path.display()
        )
    })?;
    let registry_root = canonicalize_clean(registry_root)?;
    let package_dir = canonicalize_clean(
        &index_path
            .parent()
            .expect("index path has a parent")
            .join(package_rel),
    )?;
    if !package_dir.starts_with(&registry_root) {
        return Err(format!(
            "registry index '{}' points outside registry root",
            index_path.display()
        ));
    }
    let package_manifest = Manifest::load(&package_dir.join(MANIFEST_FILE))?;
    let package_meta = package_manifest.package.ok_or_else(|| {
        format!(
            "published package '{}' is a virtual workspace",
            package_dir.display()
        )
    })?;
    if package_meta.name != name || package_meta.version != version {
        return Err(format!(
            "published package at '{}' does not match registry index identity",
            package_dir.display()
        ));
    }
    let actual_checksum = compute_package_checksum(&package_dir)?;
    if actual_checksum != expected_checksum {
        return Err(format!(
            "checksum mismatch for {name} {version}: index has {expected_checksum}, package has {actual_checksum}"
        ));
    }
    Ok(package_dir)
}

/// Whether `value` can name a package or version component: non-empty, not `.` or `..`, and
/// only ASCII letters, digits, `-`, `_`, `.`, and `+`.
fn is_registry_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
}

/// Package version format shared by publishing and the `since` argument of `@deprecated` and
/// `@experimental` (RFC-0020). Only the format is checked; versions are not compared.
pub fn is_valid_package_version(version: &str) -> bool {
    is_registry_component(version)
}

fn validate_registry_component(label: &str, value: &str) -> Result<(), String> {
    if !is_registry_component(value) {
        return Err(format!("invalid {label} '{value}' for local registry path"));
    }
    Ok(())
}

fn copy_package_tree(source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination).map_err(|e| {
        format!(
            "failed to create package snapshot '{}': {e}",
            destination.display()
        )
    })?;
    for entry in fs::read_dir(source)
        .map_err(|e| format!("failed to read package '{}': {e}", source.display()))?
    {
        let entry = entry.map_err(|e| format!("package directory entry error: {e}"))?;
        let name = entry.file_name();
        if is_package_artifact(&name) {
            continue;
        }
        let from = entry.path();
        let to = destination.join(&name);
        let kind = entry
            .file_type()
            .map_err(|e| format!("failed to inspect '{}': {e}", from.display()))?;
        if kind.is_symlink() {
            return Err(format!("cannot publish symlink '{}'", from.display()));
        }
        if kind.is_dir() {
            copy_package_tree(&from, &to)?;
        } else if kind.is_file() {
            fs::copy(&from, &to).map_err(|e| {
                format!(
                    "failed to copy '{}' into package snapshot: {e}",
                    from.display()
                )
            })?;
        }
    }
    Ok(())
}

fn is_package_artifact(name: &std::ffi::OsStr) -> bool {
    name == ".git" || name == ".avocet" || name == "target"
}

/// Adds or updates a dependency entry in `Avocet.toml`, then resolves and refreshes `Avocet.lock`.
pub fn add_dependency(
    manifest_path: &Path,
    dep_name: &str,
    spec: DependencySpec,
) -> Result<ResolvedWorkspace, String> {
    if spec.path.is_none() && spec.git.is_none() {
        return Err(format!(
            "dependency '{dep_name}' must specify either `--path <dir>` or `--git <url>`"
        ));
    }
    if let Some(tag) = &spec.tag {
        validate_tag(tag).map_err(|error| format!("dependency '{dep_name}': {error}"))?;
    }
    let _workspace_lock = WorkspaceLock::begin(manifest_path)?;
    let mut manifest = Manifest::load(manifest_path)?;
    if manifest.package.is_none() {
        return Err(format!(
            "'{}' is a virtual workspace manifest; run `avocet pkg add` inside a member package or pass `--manifest-path <member>/Avocet.toml`",
            manifest_path.display()
        ));
    }
    manifest.dependencies.insert(dep_name.to_string(), spec);
    replace_manifest_and_lock(manifest_path, &manifest)
}

/// Removes one direct dependency and refreshes the lockfile transactionally for normal errors.
pub fn remove_dependency(
    manifest_path: &Path,
    dep_name: &str,
) -> Result<ResolvedWorkspace, String> {
    let _workspace_lock = WorkspaceLock::begin(manifest_path)?;
    let mut manifest = Manifest::load(manifest_path)?;
    if manifest.package.is_none() {
        return Err(format!(
            "'{}' is a virtual workspace manifest",
            manifest_path.display()
        ));
    }
    if manifest.dependencies.remove(dep_name).is_none() {
        return Err(format!(
            "dependency '{dep_name}' is not declared in '{}'",
            manifest_path.display()
        ));
    }
    replace_manifest_and_lock(manifest_path, &manifest)
}

/// Removes staging and committed directories left by a process that was killed. The caller holds
/// the workspace lock, so none is in use, and only `manifest-lock` itself is needed to recover.
/// The directory names are unique per process, so one that cannot be removed blocks nothing.
fn remove_leftover_transactions(transactions: &Path) {
    let Ok(entries) = fs::read_dir(transactions) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("manifest-lock-stage-") || name.starts_with("manifest-lock-committed-")
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn replace_manifest_and_lock(
    manifest_path: &Path,
    candidate: &Manifest,
) -> Result<ResolvedWorkspace, String> {
    let previous_manifest = fs::read(manifest_path)
        .map_err(|e| format!("failed to read '{}': {e}", manifest_path.display()))?;
    let parent = manifest_path.parent().unwrap_or(Path::new("."));
    let lock_path = parent.join(LOCKFILE_NAME);
    let previous_lock = fs::read(&lock_path).ok();
    let journal = parent
        .join(".avocet")
        .join("transactions")
        .join("manifest-lock");
    if journal.exists() {
        return Err(
            "TRANSACTION_INCOMPLETE: an earlier manifest/lock transaction needs recovery".into(),
        );
    }
    let journal_parent = journal.parent().expect("journal has parent");
    transaction_test_fail("journal-directory-create")?;
    fs::create_dir_all(journal_parent)
        .map_err(|e| format!("failed to create recovery journal directory: {e}"))?;
    remove_leftover_transactions(journal_parent);
    let staging = journal_parent.join(format!(
        "manifest-lock-stage-{}-{}",
        std::process::id(),
        ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    transaction_test_fail("journal-staging-create")?;
    fs::create_dir(&staging)
        .map_err(|e| format!("failed to create recovery journal staging: {e}"))?;
    let journal_write = (|| {
        write_synced_file(&staging.join("manifest.backup"), &previous_manifest)?;
        transaction_test_fail("journal-manifest-backup")?;
        if let Some(bytes) = &previous_lock {
            write_synced_file(&staging.join("lock.backup"), bytes)?;
        }
        transaction_test_fail("journal-lock-backup")?;
        write_synced_file(
            &staging.join("lock-existed"),
            if previous_lock.is_some() {
                &b"yes"[..]
            } else {
                &b"no"[..]
            },
        )?;
        transaction_test_fail("journal-lock-marker")?;
        transaction_test_fail("journal-directory-sync")?;
        sync_directory(&staging)?;
        transaction_test_crash("journal-staged");
        transaction_test_fail("journal-activate")?;
        durable_rename_directory(&staging, &journal)?;
        transaction_test_fail("journal-active")?;
        Ok(())
    })();
    if let Err(error) = journal_write {
        let _ = fs::remove_dir_all(&staging);
        if journal.exists() {
            let _ = recover_transaction(manifest_path);
        }
        return Err(error);
    }
    transaction_test_fail("manifest-replace").map_err(|error| {
        match recover_transaction(manifest_path) {
            Ok(()) => error,
            Err(recovery_error) => format!("{error}; TRANSACTION_INCOMPLETE: {recovery_error}"),
        }
    })?;
    if let Err(error) =
        ResolvedWorkspace::atomic_replace_file(manifest_path, candidate.to_toml_string().as_bytes())
    {
        return match recover_transaction(manifest_path) {
            Ok(()) => Err(error),
            Err(recovery_error) => {
                Err(format!("{error}; TRANSACTION_INCOMPLETE: {recovery_error}"))
            }
        };
    }
    transaction_test_crash("after-manifest-replace");
    let result = (|| {
        transaction_test_fail("manifest-committed")?;
        let mut resolution = resolve_workspace_with(manifest_path, Resolve::Fetch, None)?;
        resolution.lock_replaced_snapshots()?;
        let candidate_lock = resolution.workspace.to_lockfile().to_toml_string();
        transaction_test_fail("lock-digest")?;
        write_synced_file(
            &journal.join("new-lock-digest"),
            bytes_digest(candidate_lock.as_bytes()).as_bytes(),
        )?;
        transaction_test_fail("lock-digest-sync")?;
        sync_directory(&journal)?;
        transaction_test_fail("lock-digest-committed")?;
        transaction_test_crash("after-new-lock-digest");
        transaction_test_fail("lock-replace")?;
        resolution.workspace.write_lockfile_locked()?;
        transaction_test_fail("lock-committed")?;
        transaction_test_crash("after-lock-replace");
        Ok(resolution)
    })();
    match result {
        Ok(resolution) => match finalize_transaction(&journal) {
            Ok(()) => resolution.publish(),
            Err(error) => Err(format!(
                "lock transaction committed; recovery journal finalization failed: {error}"
            )),
        },
        Err(error) => {
            let recover = recover_transaction(manifest_path);
            match recover {
                Ok(()) => Err(error),
                Err(restore_error) => {
                    Err(format!("{error}; TRANSACTION_INCOMPLETE: {restore_error}"))
                }
            }
        }
    }
}

fn restore_transaction(journal: &Path, manifest: &Path, lock: &Path) -> Result<(), String> {
    transaction_test_fail("restore-manifest")?;
    transaction_test_fail("restore-manifest-read")?;
    let old_manifest = fs::read(journal.join("manifest.backup"))
        .map_err(|e| format!("cannot read manifest recovery backup: {e}"))?;
    ResolvedWorkspace::atomic_replace_file(manifest, &old_manifest)?;
    transaction_test_fail("restore-lock-marker")?;
    transaction_test_fail("restore-lock-marker-read")?;
    let lock_existed = fs::read_to_string(journal.join("lock-existed"))
        .map_err(|e| format!("cannot read lock recovery marker: {e}"))?
        == "yes";
    if lock_existed {
        transaction_test_fail("restore-lock")?;
        transaction_test_fail("restore-lock-read")?;
        let old_lock = fs::read(journal.join("lock.backup"))
            .map_err(|e| format!("cannot read lock recovery backup: {e}"))?;
        ResolvedWorkspace::atomic_replace_file(lock, &old_lock)?;
    } else if lock.exists() {
        transaction_test_fail("restore-remove-lock")?;
        fs::remove_file(lock).map_err(|e| format!("cannot remove candidate lock: {e}"))?;
    }
    transaction_test_fail("restore-journal-cleanup")?;
    fs::remove_dir_all(journal).map_err(|e| format!("cannot clear recovery journal: {e}"))?;
    sync_directory(journal.parent().unwrap_or(Path::new(".")))?;
    Ok(())
}

fn finalize_transaction(journal: &Path) -> Result<(), String> {
    transaction_test_fail("finalize-rename")?;
    let parent = journal.parent().unwrap_or(Path::new("."));
    let committed = parent.join(format!(
        "manifest-lock-committed-{}-{}",
        std::process::id(),
        ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    durable_rename_directory(journal, &committed)?;
    transaction_test_crash("after-finalize-rename");
    // Cleanup is best effort after moving the commit marker out of the active journal path.
    let _ = fs::remove_dir_all(committed);
    Ok(())
}

fn recover_transaction(manifest_path: &Path) -> Result<(), String> {
    let parent = manifest_path.parent().unwrap_or(Path::new("."));
    let journal = parent
        .join(".avocet")
        .join("transactions")
        .join("manifest-lock");
    if !journal.exists() {
        return Ok(());
    }
    let digest_path = journal.join("new-lock-digest");
    if digest_path.exists() {
        transaction_test_fail("recover-digest-read")?;
        let expected = fs::read_to_string(&digest_path).map_err(|error| {
            format!("TRANSACTION_INCOMPLETE: cannot read commit digest: {error}")
        })?;
        transaction_test_fail("recover-candidate-lock-read")?;
        let current_lock = fs::read(parent.join(LOCKFILE_NAME)).map_err(|error| {
            format!("TRANSACTION_INCOMPLETE: cannot read candidate lockfile: {error}")
        })?;
        if bytes_digest(&current_lock) == expected {
            return finalize_transaction(&journal);
        }
    }
    restore_transaction(&journal, manifest_path, &parent.join(LOCKFILE_NAME)).map_err(|error| {
        if error.contains("TRANSACTION_INCOMPLETE") {
            error
        } else {
            format!("TRANSACTION_INCOMPLETE: {error}")
        }
    })
}

fn transaction_test_crash(point: &str) {
    #[cfg(test)]
    if std::env::var("AVOCET_TEST_CRASH_TXN").is_ok_and(|requested| requested == point) {
        std::process::abort();
    }
    #[cfg(not(test))]
    let _ = point;
}

fn transaction_test_fail(point: &str) -> Result<(), String> {
    #[cfg(test)]
    if std::env::var("AVOCET_TEST_FAIL_TXN").is_ok_and(|requested| {
        requested
            .split(',')
            .any(|candidate| candidate.trim() == point)
    }) {
        let fired =
            TRANSACTION_TEST_FAILURES.get_or_init(|| std::sync::Mutex::new(BTreeSet::new()));
        let mut fired = fired.lock().expect("transaction failure lock poisoned");
        if fired.insert(point.to_owned()) {
            return Err(format!("injected transaction failure at {point}"));
        }
    }
    #[cfg(not(test))]
    let _ = point;
    Ok(())
}

/// Read-only resolver entry points must not repair a transaction by changing workspace files.
fn ensure_transaction_complete(manifest_path: &Path) -> Result<(), String> {
    let journal = manifest_path
        .parent()
        .unwrap_or(Path::new("."))
        .join(".avocet")
        .join("transactions")
        .join("manifest-lock");
    if journal.exists() {
        return Err(
            "TRANSACTION_INCOMPLETE: an earlier manifest/lock transaction needs CLI recovery"
                .into(),
        );
    }
    Ok(())
}

/// Resolves a single-package or multi-package workspace manifest into a topologically sorted
/// package graph with verified local/Git sources and SHA-256 content checksums.
pub fn resolve_workspace(manifest_path: &Path) -> Result<ResolvedWorkspace, String> {
    resolve_workspace_with_policy(manifest_path, false, false)
}

/// Resolves a workspace under CLI lock/offline policy. `locked` rejects any graph change and never
/// writes the lock; `offline` uses only already cached immutable Git snapshots.
pub fn resolve_workspace_with_policy(
    manifest_path: &Path,
    locked: bool,
    offline: bool,
) -> Result<ResolvedWorkspace, String> {
    let _workspace_lock = WorkspaceLock::begin(manifest_path)?;
    let mode = match (locked, offline) {
        (true, true) => Resolve::Frozen,
        (false, true) => Resolve::OfflineStrict,
        (true, false) => Resolve::Locked,
        (false, false) => Resolve::Fetch,
    };
    let resolution = resolve_workspace_with(manifest_path, mode, None)?;
    let resolved = &resolution.workspace;
    if locked {
        let lock_path = resolved.root_dir.join(LOCKFILE_NAME);
        let text = fs::read_to_string(&lock_path).map_err(|_| {
            format!(
                "LOCK_OUT_OF_DATE: '{}' is required by --locked",
                lock_path.display()
            )
        })?;
        let existing = Lockfile::parse(&text).map_err(|error| format!("LOCK_INVALID: {error}"))?;
        if existing != resolved.to_lockfile() {
            return Err(format!(
                "LOCK_OUT_OF_DATE: '{}' would change; remove --locked or run `avocet pkg lock`",
                lock_path.display()
            ));
        }
        return resolution.commit(false);
    }
    resolution.commit(true)
}

/// Moves Git dependencies without a declared tag to the highest stable tag, and writes the lock
/// unless `dry_run` is set. A tag that names another commit now is accepted only for the
/// packages in `names`; an empty list updates every package and keeps such commits.
pub fn update_dependencies(
    manifest_path: &Path,
    names: &[String],
    dry_run: bool,
) -> Result<(ResolvedWorkspace, Vec<PackageUpdate>), String> {
    let _workspace_lock = WorkspaceLock::begin(manifest_path)?;
    let lock_path = manifest_path
        .parent()
        .unwrap_or(Path::new("."))
        .join(LOCKFILE_NAME);
    let previous = fs::read_to_string(&lock_path)
        .ok()
        .and_then(|text| Lockfile::parse(&text).ok())
        .map(|lock| {
            lock.packages
                .into_iter()
                .map(|pkg| (pkg.name.clone(), pkg))
                .collect::<HashMap<_, _>>()
        })
        .unwrap_or_default();
    let selected = (!names.is_empty()).then(|| names.iter().cloned().collect::<BTreeSet<_>>());
    let mode = if dry_run {
        Resolve::UpdateDryRun
    } else {
        Resolve::Update
    };
    let resolution = resolve_workspace_with(manifest_path, mode, selected)?;
    let resolved = &resolution.workspace;
    if !names.is_empty() {
        let found: BTreeSet<_> = resolved.packages.iter().map(|p| p.name.clone()).collect();
        for name in names {
            if !found.contains(name) {
                return Err(format!(
                    "package '{name}' is not in the resolved dependency graph"
                ));
            }
        }
    }
    let current = resolved.to_lockfile();
    let next: HashMap<_, _> = current
        .packages
        .iter()
        .map(|pkg| (pkg.name.clone(), pkg))
        .collect();
    let mut changed_names = BTreeSet::new();
    for pkg in &current.packages {
        if previous
            .get(&pkg.name)
            .is_none_or(|old| source_changed(old, pkg))
        {
            changed_names.insert(pkg.name.clone());
        }
    }
    for name in previous.keys() {
        if !next.contains_key(name) {
            changed_names.insert(name.clone());
        }
    }
    let changes = changed_names
        .into_iter()
        .map(|name| PackageUpdate {
            old_tag: previous.get(&name).and_then(|pkg| pkg.tag.clone()),
            new_tag: next.get(&name).and_then(|pkg| pkg.tag.clone()),
            old_rev: previous.get(&name).and_then(|pkg| pkg.rev.clone()),
            new_rev: next.get(&name).and_then(|pkg| pkg.rev.clone()),
            name,
        })
        .collect();
    let resolved = if dry_run {
        resolution.workspace
    } else {
        resolution.commit(true)?
    };
    Ok((resolved, changes))
}

/// Lock v1 and v2 append a declared tag to the source and do not record a selected one, which
/// is a change of the file format and not of the package.
fn source_changed(old: &LockedPackage, new: &LockedPackage) -> bool {
    let repository = |package: &LockedPackage| match package.rev {
        Some(_) => package
            .source
            .split('#')
            .next()
            .unwrap_or_default()
            .to_owned(),
        None => package.source.clone(),
    };
    old.rev != new.rev
        || repository(old) != repository(new)
        || old.tag.is_some() && old.tag != new.tag
}

/// Resolves the package graph without side effects, for an editor. A Git dependency is taken
/// from its snapshot under `.avocet/deps` and left out when there is none for the locked commit
/// (its `use` then reports an undefined module until a build fetches it). No checksum is
/// computed, and nothing is fetched or written.
pub fn resolve_workspace_offline(manifest_path: &Path) -> Result<ResolvedWorkspace, String> {
    ensure_transaction_complete(manifest_path)?;
    Ok(resolve_workspace_with(manifest_path, Resolve::Offline, None)?.workspace)
}

/// Resolves cached sources for `pkg lock --check`. Unlike editor resolution, this requires every
/// locked transitive source so declaration agreement can be checked completely.
pub fn resolve_workspace_lock_check(manifest_path: &Path) -> Result<ResolvedWorkspace, String> {
    ensure_transaction_complete(manifest_path)?;
    Ok(resolve_workspace_with(manifest_path, Resolve::LockCheck, None)?.workspace)
}

/// Resolves only cached sources and verifies their snapshots against the locked checksums.
pub fn resolve_workspace_verify_sources(manifest_path: &Path) -> Result<ResolvedWorkspace, String> {
    ensure_transaction_complete(manifest_path)?;
    Ok(resolve_workspace_with(manifest_path, Resolve::VerifySources, None)?.workspace)
}

/// Whether resolution may fetch Git dependencies and hash package contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Resolve {
    Fetch,
    /// `--locked`: like `Fetch`, for a lock that must not change.
    Locked,
    Update,
    UpdateDryRun,
    /// For an editor: leaves out what is missing.
    Offline,
    OfflineStrict,
    Frozen,
    LockCheck,
    VerifySources,
}

impl Resolve {
    fn is_online(self) -> bool {
        matches!(
            self,
            Self::Fetch | Self::Locked | Self::Update | Self::UpdateDryRun
        )
    }

    fn is_update(self) -> bool {
        matches!(self, Self::Update | Self::UpdateDryRun)
    }

    /// Whether the caller holds the workspace lock and may create files in `.avocet`.
    fn may_write(self) -> bool {
        !matches!(self, Self::Offline | Self::LockCheck | Self::VerifySources)
    }

    /// Whether the snapshots of Git dependencies are read completely.
    fn verifies_sources(self) -> bool {
        !matches!(self, Self::Offline | Self::LockCheck)
    }
}

/// A resolved workspace whose newly fetched sources are not in the cache yet. Its paths are
/// those the sources have after [`Resolution::commit`].
struct Resolution {
    workspace: ResolvedWorkspace,
    cache: SnapshotCache,
    staged: Vec<StagedSnapshot>,
    replaced: Vec<FileLock>,
}

impl Resolution {
    /// Locks the snapshots that [`Self::publish`] writes. Until then nothing has changed.
    fn lock_replaced_snapshots(&mut self) -> Result<(), String> {
        for staged in &self.staged {
            self.replaced
                .push(self.cache.lock_exclusive(&staged.metadata.id)?);
        }
        Ok(())
    }

    fn commit(mut self, write_lock: bool) -> Result<ResolvedWorkspace, String> {
        self.lock_replaced_snapshots()?;
        if write_lock {
            self.workspace.write_lockfile_locked()?;
        }
        transaction_test_crash("snapshot-lock-committed");
        self.publish()
    }

    /// Publishes the staged sources after `Avocet.lock` was written. The caller still holds the
    /// workspace lock, so no other command can take the snapshot locks in between.
    fn publish(self) -> Result<ResolvedWorkspace, String> {
        let Self {
            mut workspace,
            cache,
            staged,
            replaced,
        } = self;
        let ids: Vec<_> = staged.iter().map(|s| s.metadata.id.clone()).collect();
        for snapshot in staged {
            let folder = snapshot.metadata.id.folder();
            cache.publish(snapshot).map_err(|error| {
                format!(
                    "`{LOCKFILE_NAME}` is up to date, but the source of '{folder}' could not be stored; run the command again while online: {error}"
                )
            })?;
        }
        drop(replaced);
        for id in ids {
            if let Some(lock) = cache.lock_shared(&id, true)? {
                workspace.snapshots.hold(lock);
            }
        }
        Ok(workspace)
    }
}

fn resolve_workspace_with(
    manifest_path: &Path,
    mode: Resolve,
    update_names: Option<BTreeSet<String>>,
) -> Result<Resolution, String> {
    let canonical_manifest = canonicalize_clean(manifest_path)?;
    let root_dir = canonical_manifest
        .parent()
        .ok_or_else(|| format!("invalid manifest path '{}'", manifest_path.display()))?
        .to_path_buf();

    let root_manifest = Manifest::load(&canonical_manifest)?;
    let lock_path = root_dir.join(LOCKFILE_NAME);
    let (lockfile_version, locked_packages): (u32, HashMap<String, LockedPackage>) =
        if lock_path.is_file() {
            let text = fs::read_to_string(&lock_path)
                .map_err(|e| format!("failed to read '{}': {e}", lock_path.display()))?;
            let lock = Lockfile::parse(&text).map_err(|e| format!("LOCK_INVALID: {e}"))?;
            if lock.lockfile_version > LOCKFILE_VERSION {
                return Err(format!(
                    "LOCK_INVALID: unsupported lockfile version {}",
                    lock.lockfile_version
                ));
            }
            (
                lock.lockfile_version,
                lock.packages
                    .into_iter()
                    .map(|p| (p.name.clone(), p))
                    .collect(),
            )
        } else if matches!(mode, Resolve::Frozen | Resolve::Locked) {
            return Err(format!(
                "LOCK_OUT_OF_DATE: '{}' is required by --locked",
                lock_path.display()
            ));
        } else {
            (LOCKFILE_VERSION, HashMap::new())
        };
    if mode == Resolve::Locked && lockfile_version != LOCKFILE_VERSION {
        return Err(format!(
            "LOCK_OUT_OF_DATE: '{}' uses lockfile version {lockfile_version}; run `avocet pkg lock` to migrate it",
            lock_path.display()
        ));
    }

    struct LoadedPkg {
        name: String,
        version: String,
        entry_file: PathBuf,
        manifest_path: PathBuf,
        exports: Vec<String>,
        has_main_entry: bool,
        source: PackageSource,
        checksum: String,
        declaration_fingerprint: String,
        dep_names: Vec<String>,
        is_workspace_member: bool,
        native: NativeSpec,
    }

    struct ResolverState {
        workspace_root: PathBuf,
        mode: Resolve,
        git: GitDependencies,
        loaded: HashMap<String, LoadedPkg>,
        dir_by_name: HashMap<String, PathBuf>,
        offline_issues: Vec<OfflineDependencyIssue>,
    }

    impl ResolverState {
        /// The locked checksum covers the package's manifest, so a disagreement here means that
        /// `Avocet.lock` was edited. Offline commands report it instead of rewriting the entry.
        fn check_locked_declaration(
            &self,
            pkg_name: &str,
            version: &str,
            declaration_fingerprint: &str,
        ) -> Result<(), String> {
            if self.git.locked(pkg_name).is_some_and(|locked| {
                locked.version == version
                    && locked.declaration_fingerprint == declaration_fingerprint
            }) {
                return Ok(());
            }
            Err(format!(
                "LOCK_OUT_OF_DATE: '{}' does not match manifest for Git dependency '{pkg_name}'; run `avocet pkg lock` online",
                self.workspace_root.join(LOCKFILE_NAME).display()
            ))
        }

        fn load_recursive(
            &mut self,
            pkg_dir: &Path,
            source: PackageSource,
            git: Option<GitSource>,
            is_workspace_member: bool,
            expected_name: Option<&str>,
        ) -> Result<String, String> {
            let pkg_dir = canonicalize_clean(pkg_dir)?;
            let manifest_path = pkg_dir.join(MANIFEST_FILE);
            if !manifest_path.is_file() {
                return Err(format!(
                    "expected `{MANIFEST_FILE}` in dependency directory '{}'",
                    pkg_dir.display()
                ));
            }
            let manifest = Manifest::load(&manifest_path)?;
            let declaration_fingerprint = compute_manifest_fingerprint(&manifest);
            let meta = manifest.package.ok_or_else(|| {
                format!(
                    "'{}' does not define a `[package]` section",
                    manifest_path.display()
                )
            })?;
            let pkg_name = meta.name.clone();
            if let Some(exp) = expected_name
                && exp != pkg_name
            {
                return Err(format!(
                    "dependency declared as '{exp}' in manifest, but '{}' declares package name '{pkg_name}'",
                    manifest_path.display()
                ));
            }

            if let Some(existing_dir) = self.dir_by_name.get(&pkg_name) {
                if existing_dir != &pkg_dir {
                    let existing = self.loaded.get(&pkg_name).map_or_else(
                        || existing_dir.display().to_string(),
                        |package| package.source.short_label(),
                    );
                    return Err(format!(
                        "conflicting package '{pkg_name}': resolved to both '{existing}' and '{}'",
                        source.short_label()
                    ));
                }
                if is_workspace_member && let Some(existing) = self.loaded.get_mut(&pkg_name) {
                    existing.is_workspace_member = true;
                }
                return Ok(pkg_name);
            }

            let entry_file = resolve_entry_file(&pkg_dir, meta.entry.as_deref())?;
            let entry_src = fs::read_to_string(&entry_file)
                .map_err(|e| format!("failed to read '{}': {e}", entry_file.display()))?;
            let has_main_entry = source_has_main_entry(&entry_src);
            let checksum = match (&git, &source) {
                (Some(git), PackageSource::Git { tag, .. }) => {
                    if matches!(self.mode, Resolve::OfflineStrict | Resolve::Frozen) {
                        self.check_locked_declaration(
                            &pkg_name,
                            &meta.version,
                            &declaration_fingerprint,
                        )?;
                    }
                    if git.fetched && tag.strip_prefix('v').unwrap_or(tag) != meta.version {
                        self.git.warnings.push(format!(
                            "tag '{tag}' of '{pkg_name}' does not match the version '{}' in its {MANIFEST_FILE}",
                            meta.version
                        ));
                    }
                    git.checksum.clone()
                }
                _ if self.mode.is_online() || self.mode == Resolve::VerifySources => {
                    compute_package_checksum(&pkg_dir)?
                }
                _ => String::new(),
            };

            // Reserve entry before recursing so mutual dependencies don't infinitely recurse
            // during loading (cycle detection runs cleanly in topological sort right after).
            self.dir_by_name.insert(pkg_name.clone(), pkg_dir.clone());
            self.loaded.insert(
                pkg_name.clone(),
                LoadedPkg {
                    name: pkg_name.clone(),
                    version: meta.version.clone(),
                    entry_file,
                    manifest_path,
                    exports: meta.exports,
                    has_main_entry,
                    source,
                    checksum,
                    declaration_fingerprint,
                    dep_names: Vec::new(),
                    is_workspace_member,
                    native: manifest.native.clone(),
                },
            );

            let mut dep_names = Vec::new();
            for (dep_name, dep_spec) in &manifest.dependencies {
                let (dep_dir, dep_source, git) = if let Some(rel_path) = &dep_spec.path {
                    let target = pkg_dir.join(rel_path);
                    if !target.is_dir() {
                        return Err(format!(
                            "path dependency '{dep_name}' does not exist at '{}'",
                            target.display()
                        ));
                    }
                    let dir = canonicalize_clean(&target)?;
                    let relative = normalize_rel_path(&self.workspace_root, &dir);
                    (dir, PackageSource::Path(relative), None)
                } else if let Some(url) = &dep_spec.git {
                    let Some(git) = self.git.resolve(dep_name, dep_spec, url)? else {
                        if self.mode == Resolve::Offline {
                            self.offline_issues.push(OfflineDependencyIssue {
                                owner: pkg_name.clone(),
                                dependency: dep_name.clone(),
                                cause: self.git.offline_cause(dep_name, dep_spec, url),
                            });
                        }
                        dep_names.push(dep_name.clone());
                        continue;
                    };
                    (git.dir.clone(), git.source.clone(), Some(git))
                } else {
                    return Err(format!(
                        "dependency '{dep_name}' requires a `path` or `git` source (central registry not yet enabled in v0.1.0-beta.1)"
                    ));
                };
                let staged = git.as_ref().is_some_and(|git| git.fetched);
                let resolved_name = self
                    .load_recursive(&dep_dir, dep_source, git, false, Some(dep_name))
                    .map_err(|error| {
                        // The staging directory is gone when the user reads the error.
                        if staged {
                            error.replace(&*dep_dir.to_string_lossy(), dep_name)
                        } else {
                            error
                        }
                    })?;
                dep_names.push(resolved_name);
            }
            dep_names.sort();
            dep_names.dedup();
            if let Some(entry) = self.loaded.get_mut(&pkg_name) {
                entry.dep_names = dep_names;
            }
            Ok(pkg_name)
        }
    }

    let mut state = ResolverState {
        workspace_root: root_dir.clone(),
        mode,
        git: GitDependencies::new(
            &root_dir,
            mode,
            lockfile_version,
            locked_packages,
            update_names,
        ),
        loaded: HashMap::new(),
        dir_by_name: HashMap::new(),
        offline_issues: Vec::new(),
    };

    let mut workspace_members = Vec::new();
    let mut default_member_name: Option<String> = None;

    if let Some(ws) = &root_manifest.workspace {
        for member_rel in &ws.members {
            let member_dir = root_dir.join(member_rel);
            let rel_norm = normalize_rel_path(&root_dir, &member_dir);
            let member_name = state.load_recursive(
                &member_dir,
                PackageSource::Path(rel_norm),
                None,
                true,
                None,
            )?;
            if ws.default_member.as_deref() == Some(member_rel.as_str())
                || ws.default_member.as_deref() == Some(member_name.as_str())
            {
                default_member_name = Some(member_name.clone());
            }
            workspace_members.push(member_name);
        }
    }

    if root_manifest.package.is_some() {
        let root_name = state.load_recursive(
            &root_dir,
            PackageSource::Path(".".to_string()),
            None,
            true,
            None,
        )?;
        if !workspace_members.contains(&root_name) {
            workspace_members.push(root_name);
        }
    }

    if workspace_members.is_empty() {
        return Err(format!(
            "manifest '{}' defines no packages or workspace members",
            canonical_manifest.display()
        ));
    }

    // Topological sort with cycle detection (dependencies before dependents).
    #[derive(Copy, Clone, PartialEq, Eq)]
    enum Visit {
        Visiting,
        Visited,
    }

    fn dfs_topo(
        name: &str,
        loaded: &HashMap<String, LoadedPkg>,
        marks: &mut HashMap<String, Visit>,
        stack: &mut Vec<String>,
        order: &mut Vec<String>,
    ) -> Result<(), String> {
        match marks.get(name) {
            Some(Visit::Visited) => return Ok(()),
            Some(Visit::Visiting) => {
                let start = stack.iter().position(|s| s == name).unwrap_or(0);
                let mut cycle: Vec<&str> = stack[start..].iter().map(String::as_str).collect();
                cycle.push(name);
                return Err(format!("dependency cycle detected: {}", cycle.join(" -> ")));
            }
            None => {}
        }

        marks.insert(name.to_string(), Visit::Visiting);
        stack.push(name.to_string());
        if let Some(pkg) = loaded.get(name) {
            for dep in &pkg.dep_names {
                dfs_topo(dep, loaded, marks, stack, order)?;
            }
        }
        stack.pop();
        marks.insert(name.to_string(), Visit::Visited);
        order.push(name.to_string());
        Ok(())
    }

    let mut marks = HashMap::new();
    let mut stack = Vec::new();
    let mut topo_order = Vec::new();
    let mut roots_sorted = workspace_members.clone();
    roots_sorted.sort();
    for root in &roots_sorted {
        dfs_topo(root, &state.loaded, &mut marks, &mut stack, &mut topo_order)?;
    }

    let mut packages = Vec::with_capacity(topo_order.len());
    let mut module_names = BTreeSet::new();
    for name in topo_order {
        if let Some(pkg) = state.loaded.remove(&name) {
            let module_name = pkg.name.replace('-', "_");
            if !module_names.insert(module_name.clone()) {
                return Err(format!(
                    "multiple packages resolve to module name '{module_name}'"
                ));
            }
            packages.push(ResolvedPackage {
                module_name,
                name: pkg.name,
                version: pkg.version,
                entry_file: pkg.entry_file,
                manifest_path: pkg.manifest_path,
                exports: pkg.exports,
                has_main_entry: pkg.has_main_entry,
                source: pkg.source,
                checksum: pkg.checksum,
                declaration_fingerprint: pkg.declaration_fingerprint,
                dependencies: pkg.dep_names,
                is_workspace_member: pkg.is_workspace_member,
                native: pkg.native,
            });
        }
    }

    let GitDependencies {
        staged,
        snapshots,
        warnings,
        ..
    } = state.git;
    for snapshot in &staged {
        for package in &mut packages {
            relocate_package(&root_dir, package, snapshot);
        }
    }
    Ok(Resolution {
        cache: SnapshotCache::new(&root_dir),
        workspace: ResolvedWorkspace {
            root_dir,
            manifest_path: canonical_manifest,
            workspace_members,
            default_member: default_member_name,
            packages,
            warnings,
            offline_issues: state.offline_issues,
            snapshots,
        },
        staged,
        replaced: Vec::new(),
    })
}

/// Rewrites the paths of a package that was read from a staged source, including a package that
/// is a path dependency inside it, to where the source is published.
fn relocate_package(root_dir: &Path, package: &mut ResolvedPackage, staged: &StagedSnapshot) {
    let relocate = |path: &Path| {
        path.strip_prefix(&staged.source)
            .map(|relative| staged.destination.join(relative))
    };
    let (Ok(manifest_path), Ok(entry_file)) = (
        relocate(&package.manifest_path),
        relocate(&package.entry_file),
    ) else {
        return;
    };
    if let PackageSource::Path(relative) = &mut package.source {
        let dir = manifest_path.parent().unwrap_or(&manifest_path);
        *relative = normalize_rel_path(root_dir, dir);
    }
    package.manifest_path = manifest_path;
    package.entry_file = entry_file;
}

fn source_has_main_entry(src: &str) -> bool {
    src.lines().any(|line| {
        let code = line.split("//").next().unwrap_or("");
        code.contains("fn main(") || code.contains("fn main (")
    })
}

fn resolve_entry_file(pkg_dir: &Path, explicit: Option<&str>) -> Result<PathBuf, String> {
    if let Some(entry) = explicit {
        let p = pkg_dir.join(entry);
        if p.is_file() {
            return Ok(p);
        }
        return Err(format!(
            "configured entry file '{}' not found in '{}'",
            entry,
            pkg_dir.display()
        ));
    }
    let main_avo = pkg_dir.join("src").join("main.avo");
    if main_avo.is_file() {
        return Ok(main_avo);
    }
    let lib_avo = pkg_dir.join("src").join("lib.avo");
    if lib_avo.is_file() {
        return Ok(lib_avo);
    }
    Err(format!(
        "package at '{}' has neither `src/main.avo` nor `src/lib.avo` (or set `entry = \"...\"` in `[package]`)",
        pkg_dir.display()
    ))
}

fn canonicalize_clean(path: &Path) -> Result<PathBuf, String> {
    let canon = fs::canonicalize(path)
        .map_err(|e| format!("failed to canonicalize '{}': {e}", path.display()))?;
    #[cfg(windows)]
    {
        let s = canon.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(stripped));
        }
    }
    Ok(canon)
}

/// `target` relative to `base`, `/`-separated: `lib` below it, `../shared/lib` beside it
/// (TOOL-3), so `Avocet.lock` stays valid wherever the checkout lives. A target with no
/// relative path from `base` (another drive) stays absolute.
fn normalize_rel_path(base: &Path, target: &Path) -> String {
    if let Ok(rel) = target.strip_prefix(base) {
        let s = rel.to_string_lossy().replace('\\', "/");
        return if s.is_empty() { ".".to_string() } else { s };
    }
    let base_parts: Vec<_> = base.components().collect();
    let target_parts: Vec<_> = target.components().collect();
    let common = base_parts
        .iter()
        .zip(&target_parts)
        .take_while(|(a, b)| a == b)
        .count();
    if common == 0 {
        return target.to_string_lossy().replace('\\', "/");
    }
    let mut parts: Vec<String> = vec!["..".to_string(); base_parts.len() - common];
    parts.extend(
        target_parts[common..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );
    parts.join("/")
}

fn is_valid_sha256_digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn compute_manifest_fingerprint(manifest: &Manifest) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"AVOCET-DECLARATION\0v2\0");
    hasher.update(manifest.to_toml_string().as_bytes());
    format!("sha256:{}", hasher.finalize_hex())
}

/// Computes a deterministic digest over regular package input files.
pub fn compute_package_checksum(pkg_dir: &Path) -> Result<String, String> {
    let mut files = Vec::new();
    collect_package_files(pkg_dir, &mut files)?;
    files.sort_by(|a, b| {
        normalize_rel_path(pkg_dir, a)
            .as_bytes()
            .cmp(normalize_rel_path(pkg_dir, b).as_bytes())
    });
    let mut hasher = Sha256::new();
    hasher.update(b"AVOCET-PACKAGE-SOURCE\0v2\0");
    for file in files {
        let rel = normalize_rel_path(pkg_dir, &file);
        let content =
            fs::read(&file).map_err(|e| format!("failed to hash '{}': {e}", file.display()))?;
        let metadata = fs::symlink_metadata(&file)
            .map_err(|e| format!("failed to stat '{}': {e}", file.display()))?;
        hash_source_entry(
            &mut hasher,
            rel.as_bytes(),
            if metadata.permissions().readonly() {
                0
            } else {
                1
            },
            &content,
        );
    }
    Ok(format!("sha256:{}", hasher.finalize_hex()))
}

fn hash_source_entry(hasher: &mut Sha256, path: &[u8], mode: u8, content: &[u8]) {
    hasher.update(&(path.len() as u64).to_be_bytes());
    hasher.update(path);
    hasher.update(&[mode]);
    hasher.update(&(content.len() as u64).to_be_bytes());
    hasher.update(content);
}

fn collect_package_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory '{}': {e}", dir.display()))?
    {
        let entry = entry.map_err(|e| format!("directory entry error: {e}"))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|e| format!("failed to inspect '{}': {e}", path.display()))?;
        if kind.is_symlink() {
            return Err(format!(
                "package input symlink is not supported: '{}'",
                path.display()
            ));
        }
        if kind.is_dir() {
            if !is_package_artifact(&entry.file_name()) {
                collect_package_files(&path, out)?;
            }
        } else if kind.is_file() && entry.file_name() != LOCKFILE_NAME {
            out.push(path);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency TOML parser helpers
// ---------------------------------------------------------------------------

fn strip_toml_comment(line: &str) -> &str {
    let mut in_str = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
        } else if ch == '#' {
            return &line[..idx];
        }
    }
    line
}

/// Joins multi-line `[...]` and `{...}` TOML values into single logical lines, each with the
/// number of its first line. Blank and comment lines are left out.
fn logical_toml_lines(input: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut acc = String::new();
    let mut bracket_depth: i32 = 0;
    let mut brace_depth: i32 = 0;

    for (idx, raw) in input.lines().enumerate() {
        let cleaned = strip_toml_comment(raw).trim();
        if cleaned.is_empty() && bracket_depth == 0 && brace_depth == 0 {
            continue;
        }
        if acc.is_empty() {
            start = idx + 1;
        } else {
            acc.push(' ');
        }
        acc.push_str(cleaned);

        let mut in_str = false;
        let mut escaped = false;
        for ch in cleaned.chars() {
            if in_str {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_str = false;
                }
            } else {
                match ch {
                    '"' => in_str = true,
                    '[' => bracket_depth += 1,
                    ']' => bracket_depth -= 1,
                    '{' => brace_depth += 1,
                    '}' => brace_depth -= 1,
                    _ => {}
                }
            }
        }

        if bracket_depth <= 0 && brace_depth <= 0 {
            bracket_depth = 0;
            brace_depth = 0;
            out.push((start, std::mem::take(&mut acc)));
        }
    }

    if !acc.is_empty() {
        out.push((start, acc));
    }
    out
}

fn split_key_value(line: &str) -> Option<(&str, &str)> {
    let eq = line.find('=')?;
    let key = line[..eq].trim().trim_matches('"');
    let val = line[eq + 1..].trim();
    if key.is_empty() || val.is_empty() {
        return None;
    }
    Some((key, val))
}

fn parse_toml_string(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if !(s.starts_with('"') && s.ends_with('"') && s.len() >= 2) {
        return Err(format!("expected double-quoted string, got '{s}'"));
    }
    let inner = &s[1..s.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => return Err("unterminated string escape".to_string()),
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

fn parse_toml_string_array(raw: &str) -> Result<Vec<String>, String> {
    let s = raw.trim();
    if !(s.starts_with('[') && s.ends_with(']')) {
        return Err(format!("expected array '[...]', got '{s}'"));
    }
    let inner = s[1..s.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    for part in split_top_level_commas(inner) {
        let p = part.trim();
        if !p.is_empty() {
            items.push(parse_toml_string(p)?);
        }
    }
    Ok(items)
}

fn parse_dep_value(name: &str, raw: &str) -> Result<DependencySpec, String> {
    let s = raw.trim();
    if s.starts_with('"') {
        return Ok(DependencySpec {
            version: Some(parse_toml_string(s)?),
            ..DependencySpec::default()
        });
    }
    if !(s.starts_with('{') && s.ends_with('}')) {
        return Err(format!(
            "expected version string or inline table '{{ ... }}', got '{s}'"
        ));
    }
    let inner = s[1..s.len() - 1].trim();
    let mut spec = DependencySpec::default();
    if inner.is_empty() {
        return Ok(spec);
    }
    for part in split_top_level_commas(inner) {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let (k, v) =
            split_key_value(p).ok_or_else(|| format!("invalid inline dependency field '{p}'"))?;
        apply_dep_field(name, &mut spec, k, v)?;
    }
    Ok(spec)
}

fn apply_dep_field(
    name: &str,
    spec: &mut DependencySpec,
    key: &str,
    val_raw: &str,
) -> Result<(), String> {
    let val = parse_toml_string(val_raw)?;
    match key {
        "version" => spec.version = Some(val),
        "path" => spec.path = Some(val),
        "git" => spec.git = Some(val),
        "tag" => {
            validate_tag(&val).map_err(|error| format!("dependency '{name}': {error}"))?;
            spec.tag = Some(val);
        }
        "branch" | "rev" => return Err(unsupported_git_ref(name, key)),
        other => return Err(format!("unknown dependency key '{other}'")),
    }
    Ok(())
}

/// The error for selecting a Git dependency by branch or commit, in a manifest or in `pkg add`.
pub fn unsupported_git_ref(name: &str, key: &str) -> String {
    format!(
        "GIT_REF_UNSUPPORTED: dependency '{name}' uses `{key}`, but Git dependencies select a release tag; use `tag = \"v1.2.0\"`, or omit `{key}` to use the highest stable tag. For unreleased changes, use a pre-release tag such as 'v1.2.0-rc.1' or a `path` dependency"
    )
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_str = false;
    let mut escaped = false;
    let mut depth = 0i32;

    for (idx, ch) in s.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else {
            match ch {
                '"' => in_str = true,
                '[' | '{' => depth += 1,
                ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(&s[start..idx]);
                    start = idx + 1;
                }
                _ => {}
            }
        }
    }
    parts.push(&s[start..]);
    parts
}

fn escape_toml_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Pure-Rust FIPS 180-4 SHA-256 implementation (zero external crates)
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bits: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_bits: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bits = self.total_bits.wrapping_add((data.len() as u64) * 8);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_bits;
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut hex = String::with_capacity(64);
        for word in self.state {
            let _ = write!(hex, "{word:08x}");
        }
        hex
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_cannot_take_the_name_of_the_standard_library() {
        for manifest in [
            "[package]\nname = \"std\"\n",
            "[package]\nname = \"std.fs\"\n",
            "[package]\nname = \"app\"\n\n[dependencies]\nstd = { path = \"../std\" }\n",
            "[package]\nname = \"app\"\n\n[dependencies.std]\npath = \"../std\"\n",
        ] {
            let error = Manifest::parse(manifest).unwrap_err();
            assert!(
                error.contains("is reserved for the standard library"),
                "{manifest}: {error}"
            );
        }
        for name in ["standard", "std-extra", "my_std"] {
            Manifest::parse(&format!("[package]\nname = \"{name}\"\n")).unwrap();
        }
    }

    #[test]
    fn recovery_journal_restores_manifest_and_lock_after_interruption() {
        let root = std::env::temp_dir().join(format!("avocet_recovery_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".avocet/transactions/manifest-lock")).unwrap();
        let manifest = root.join(MANIFEST_FILE);
        let lock = root.join(LOCKFILE_NAME);
        fs::write(&manifest, b"new manifest").unwrap();
        fs::write(&lock, b"new lock").unwrap();
        let journal = root.join(".avocet/transactions/manifest-lock");
        fs::write(journal.join("manifest.backup"), b"old manifest").unwrap();
        fs::write(journal.join("lock.backup"), b"old lock").unwrap();
        fs::write(journal.join("lock-existed"), b"yes").unwrap();
        let read_only = ensure_transaction_complete(&manifest).unwrap_err();
        assert!(read_only.contains("TRANSACTION_INCOMPLETE"));
        assert_eq!(fs::read(&manifest).unwrap(), b"new manifest");
        assert_eq!(fs::read(&lock).unwrap(), b"new lock");
        recover_transaction(&manifest).unwrap();
        assert_eq!(fs::read(&manifest).unwrap(), b"old manifest");
        assert_eq!(fs::read(&lock).unwrap(), b"old lock");
        assert!(!journal.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn transaction_crash_child() {
        let Ok(root) = std::env::var("AVOCET_TEST_CRASH_ROOT") else {
            return;
        };
        let root = PathBuf::from(root);
        let manifest = root.join(MANIFEST_FILE);
        let spec = DependencySpec {
            path: Some("dep".into()),
            ..DependencySpec::default()
        };
        let _ = add_dependency(&manifest, "dep", spec);
        panic!("transaction crash hook did not terminate the child process");
    }

    #[test]
    fn transaction_fail_child() {
        let Ok(root) = std::env::var("AVOCET_TEST_FAIL_ROOT") else {
            return;
        };
        let root = PathBuf::from(root);
        let manifest = root.join(MANIFEST_FILE);
        let spec = DependencySpec {
            path: Some("dep".into()),
            ..DependencySpec::default()
        };
        match add_dependency(&manifest, "dep", spec) {
            Ok(_) => panic!("transaction failure hook did not fail the child process"),
            Err(error) => println!("{error}"),
        }
    }

    #[test]
    fn process_crash_recovers_before_or_after_lock_commit() {
        for point in [
            "after-manifest-replace",
            "after-new-lock-digest",
            "after-lock-replace",
        ] {
            let root = std::env::temp_dir().join(format!(
                "avocet_crash_recovery_{}_{}",
                std::process::id(),
                point
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("src")).unwrap();
            fs::create_dir_all(root.join("dep/src")).unwrap();
            fs::write(
                root.join(MANIFEST_FILE),
                b"[package]\nname = \"app\"\nentry = \"src/lib.avo\"\n",
            )
            .unwrap();
            fs::write(root.join("src/lib.avo"), b"pub fn app() {}\n").unwrap();
            fs::write(
                root.join("dep/Avocet.toml"),
                b"[package]\nname = \"dep\"\nentry = \"src/lib.avo\"\n",
            )
            .unwrap();
            fs::write(root.join("dep/src/lib.avo"), b"pub fn dep() {}\n").unwrap();
            resolve_workspace(&root.join(MANIFEST_FILE)).unwrap();
            let old_manifest = fs::read(root.join(MANIFEST_FILE)).unwrap();
            let old_lock = fs::read(root.join(LOCKFILE_NAME)).unwrap();

            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::transaction_crash_child", "--nocapture"])
                .current_dir(&root)
                .env("AVOCET_TEST_CRASH_ROOT", &root)
                .env("AVOCET_TEST_CRASH_TXN", point)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(!child.success(), "child did not crash at {point}");

            let interrupted_lock = fs::read(root.join(LOCKFILE_NAME)).unwrap();
            if point != "after-lock-replace" {
                assert_eq!(interrupted_lock, old_lock, "{point}");
            } else {
                let parsed =
                    Lockfile::parse(std::str::from_utf8(&interrupted_lock).unwrap()).unwrap();
                assert!(parsed.packages.iter().any(|package| package.name == "dep"));
                assert_eq!(parsed.to_toml_string().as_bytes(), interrupted_lock);
            }
            assert!(
                ensure_transaction_complete(&root.join(MANIFEST_FILE))
                    .unwrap_err()
                    .contains("TRANSACTION_INCOMPLETE")
            );
            recover_transaction(&root.join(MANIFEST_FILE)).unwrap();
            let manifest = fs::read_to_string(root.join(MANIFEST_FILE)).unwrap();
            let lock = fs::read(root.join(LOCKFILE_NAME)).unwrap();
            if point == "after-lock-replace" {
                assert!(manifest.contains("dep = { path = \"dep\" }"));
                assert!(String::from_utf8_lossy(&lock).contains("name = \"dep\""));
                assert_eq!(lock, interrupted_lock);
            } else {
                assert_eq!(manifest.as_bytes(), old_manifest);
                assert_eq!(lock, old_lock);
            }
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    fn leftover_transaction_directories_do_not_block_later_changes() {
        for point in ["journal-staged", "after-finalize-rename"] {
            let root = std::env::temp_dir().join(format!(
                "avocet_leftover_staging_{}_{point}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("src")).unwrap();
            fs::create_dir_all(root.join("dep/src")).unwrap();
            let manifest = root.join(MANIFEST_FILE);
            let original = b"[package]\nname = \"app\"\nentry = \"src/lib.avo\"\n";
            fs::write(&manifest, original).unwrap();
            fs::write(root.join("src/lib.avo"), b"pub fn app() {}\n").unwrap();
            fs::write(
                root.join("dep/Avocet.toml"),
                b"[package]\nname = \"dep\"\nentry = \"src/lib.avo\"\n",
            )
            .unwrap();
            fs::write(root.join("dep/src/lib.avo"), b"pub fn dep() {}\n").unwrap();
            let child = |test: &str, crash: &str| {
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", test, "--nocapture"])
                    .current_dir(&root)
                    .env("AVOCET_TEST_CRASH_ROOT", &root)
                    .env("AVOCET_TEST_ADD_ROOT", &root)
                    .env("AVOCET_TEST_CRASH_TXN", crash)
                    .output()
                    .unwrap()
            };
            let transactions = root.join(".avocet/transactions");
            let leftovers = || fs::read_dir(&transactions).unwrap().count();

            assert!(
                !child("tests::transaction_crash_child", point)
                    .status
                    .success()
            );
            assert_eq!(leftovers(), 1, "{point}");
            assert!(!transactions.join("manifest-lock").exists(), "{point}");
            if point == "journal-staged" {
                assert_eq!(fs::read(&manifest).unwrap(), original);
            }
            // Versions before this fix always used this name.
            fs::create_dir_all(transactions.join("manifest-lock-stage-0")).unwrap();

            // A new process starts its directory numbers from zero again.
            let retry = child("tests::transaction_add_child", "none");
            assert!(
                retry.status.success(),
                "{point}: {}",
                String::from_utf8_lossy(&retry.stderr)
            );
            assert!(fs::read_to_string(&manifest).unwrap().contains("dep = "));
            assert_eq!(leftovers(), 0, "{point}");
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    fn transaction_add_child() {
        let Ok(root) = std::env::var("AVOCET_TEST_ADD_ROOT") else {
            return;
        };
        let spec = DependencySpec {
            path: Some("dep".into()),
            ..DependencySpec::default()
        };
        add_dependency(&PathBuf::from(root).join(MANIFEST_FILE), "dep", spec).unwrap();
    }

    #[test]
    fn transaction_failure_injection_covers_replace_and_recovery_boundaries() {
        fn prepare_workspace(root: &Path) -> (PathBuf, Vec<u8>, Vec<u8>) {
            fs::create_dir_all(root.join("src")).unwrap();
            fs::create_dir_all(root.join("dep/src")).unwrap();
            fs::write(
                root.join(MANIFEST_FILE),
                b"[package]\nname = \"app\"\nentry = \"src/lib.avo\"\n",
            )
            .unwrap();
            fs::write(root.join("src/lib.avo"), b"pub fn app() {}\n").unwrap();
            fs::write(
                root.join("dep/Avocet.toml"),
                b"[package]\nname = \"dep\"\nentry = \"src/lib.avo\"\n",
            )
            .unwrap();
            fs::write(root.join("dep/src/lib.avo"), b"pub fn dep() {}\n").unwrap();
            resolve_workspace(&root.join(MANIFEST_FILE)).unwrap();
            (
                root.join(MANIFEST_FILE),
                fs::read(root.join(MANIFEST_FILE)).unwrap(),
                fs::read(root.join(LOCKFILE_NAME)).unwrap(),
            )
        }

        fn run_failure(root: &Path, point: &str) -> (PathBuf, Vec<u8>, Vec<u8>, String) {
            let (manifest, old_manifest, old_lock) = prepare_workspace(root);
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::transaction_fail_child", "--nocapture"])
                .current_dir(root)
                .env("AVOCET_TEST_FAIL_ROOT", root)
                .env("AVOCET_TEST_FAIL_TXN", point)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "transaction fail child failed unexpectedly at {point}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            (
                manifest,
                old_manifest,
                old_lock,
                String::from_utf8_lossy(&output.stdout).into_owned(),
            )
        }

        let failures_before_commit = [
            "journal-directory-create",
            "journal-staging-create",
            "journal-manifest-backup",
            "journal-lock-backup",
            "journal-lock-marker",
            "journal-directory-sync",
            "journal-activate",
            "journal-active",
            "manifest-replace",
            "manifest-committed",
            "lock-digest",
            "lock-digest-sync",
            "lock-digest-committed",
            "lock-replace",
            "manifest-atomic-before-temp-create",
            "manifest-atomic-after-temp-create",
            "manifest-atomic-after-temp-write",
            "manifest-atomic-after-temp-sync",
            "manifest-atomic-before-rename",
            "manifest-atomic-after-rename",
            "manifest-atomic-before-directory-sync",
            "lock-atomic-before-temp-create",
            "lock-atomic-after-temp-create",
            "lock-atomic-after-temp-write",
            "lock-atomic-after-temp-sync",
            "lock-atomic-before-rename",
        ];
        for point in failures_before_commit {
            let root = std::env::temp_dir().join(format!(
                "avocet_txn_fail_{point}_{}_{}",
                std::process::id(),
                ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            let (manifest, old_manifest, old_lock, output) = run_failure(&root, point);
            assert!(
                output.contains("injected transaction failure"),
                "{point}: {output}"
            );
            assert_eq!(fs::read(&manifest).unwrap(), old_manifest, "{point}");
            assert_eq!(
                fs::read(manifest.parent().unwrap().join(LOCKFILE_NAME)).unwrap(),
                old_lock,
                "{point}"
            );
            assert!(
                !manifest
                    .parent()
                    .unwrap()
                    .join(".avocet/transactions/manifest-lock")
                    .exists(),
                "{point}"
            );
            let _ = fs::remove_dir_all(root);
        }

        for point in [
            "lock-committed",
            "lock-atomic-after-rename",
            "lock-atomic-before-directory-sync",
            "finalize-rename",
        ] {
            let root = std::env::temp_dir().join(format!(
                "avocet_txn_commit_fail_{point}_{}_{}",
                std::process::id(),
                ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            let (manifest, old_manifest, old_lock, output) = run_failure(&root, point);
            assert!(
                output.contains("injected transaction failure"),
                "{point}: {output}"
            );
            assert_ne!(fs::read(&manifest).unwrap(), old_manifest, "{point}");
            assert_ne!(
                fs::read(manifest.parent().unwrap().join(LOCKFILE_NAME)).unwrap(),
                old_lock,
                "{point}"
            );
            if point == "finalize-rename" {
                assert!(output.contains("lock transaction committed"), "{output}");
                assert!(
                    manifest
                        .parent()
                        .unwrap()
                        .join(".avocet/transactions/manifest-lock")
                        .exists()
                );
                recover_transaction(&manifest).unwrap();
            }
            assert!(
                !manifest
                    .parent()
                    .unwrap()
                    .join(".avocet/transactions/manifest-lock")
                    .exists(),
                "{point}"
            );
            let _ = fs::remove_dir_all(root);
        }

        for point in [
            "restore-manifest",
            "restore-manifest-read",
            "restore-lock-marker",
            "restore-lock-marker-read",
            "restore-lock",
            "restore-lock-read",
            "restore-journal-cleanup",
        ] {
            let root = std::env::temp_dir().join(format!(
                "avocet_txn_recovery_fail_{point}_{}_{}",
                std::process::id(),
                ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            let requested = format!("manifest-committed,{point}");
            let (manifest, old_manifest, old_lock, output) = run_failure(&root, &requested);
            assert!(
                output.contains("TRANSACTION_INCOMPLETE"),
                "{point}: {output}"
            );
            assert!(ensure_transaction_complete(&manifest).is_err(), "{point}");
            recover_transaction(&manifest).unwrap();
            assert_eq!(fs::read(&manifest).unwrap(), old_manifest, "{point}");
            assert_eq!(
                fs::read(manifest.parent().unwrap().join(LOCKFILE_NAME)).unwrap(),
                old_lock,
                "{point}"
            );
            assert!(
                !manifest
                    .parent()
                    .unwrap()
                    .join(".avocet/transactions/manifest-lock")
                    .exists(),
                "{point}"
            );
            let _ = fs::remove_dir_all(root);
        }

        for (point, fail_at, committed) in [
            ("recover-digest-read", "lock-digest-committed", false),
            ("recover-candidate-lock-read", "lock-committed", true),
        ] {
            let root = std::env::temp_dir().join(format!(
                "avocet_txn_commit_recovery_fail_{point}_{}_{}",
                std::process::id(),
                ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            let requested = format!("{fail_at},{point}");
            let (manifest, old_manifest, old_lock, output) = run_failure(&root, &requested);
            assert!(
                output.contains("TRANSACTION_INCOMPLETE"),
                "{point}: {output}"
            );
            assert!(ensure_transaction_complete(&manifest).is_err(), "{point}");
            recover_transaction(&manifest).unwrap();
            let manifest_after = fs::read(&manifest).unwrap();
            let lock_after = fs::read(manifest.parent().unwrap().join(LOCKFILE_NAME)).unwrap();
            if committed {
                assert_ne!(manifest_after, old_manifest, "{point}");
                assert_ne!(lock_after, old_lock, "{point}");
            } else {
                assert_eq!(manifest_after, old_manifest, "{point}");
                assert_eq!(lock_after, old_lock, "{point}");
            }
            assert!(
                !manifest
                    .parent()
                    .unwrap()
                    .join(".avocet/transactions/manifest-lock")
                    .exists(),
                "{point}"
            );
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    fn workspace_lock_serializes_thread_handles() {
        let root =
            std::env::temp_dir().join(format!("avocet_workspace_lock_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let first = WorkspaceLock::acquire(&root).unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        let other_root = root.clone();
        let worker = std::thread::spawn(move || {
            let second = WorkspaceLock::acquire(&other_root).unwrap();
            send.send(()).unwrap();
            drop(second);
        });
        assert!(
            receive
                .recv_timeout(std::time::Duration::from_millis(100))
                .is_err()
        );
        drop(first);
        receive
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        worker.join().unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn workspace_lock_child_process() {
        let Ok(root) = std::env::var("AVOCET_TEST_LOCK_ROOT") else {
            return;
        };
        let root = PathBuf::from(root);
        let _lock = WorkspaceLock::acquire(&root).unwrap();
        fs::write(root.join("lock-acquired"), b"yes").unwrap();
    }

    #[test]
    fn workspace_lock_serializes_separate_processes() {
        let root = std::env::temp_dir().join(format!("avocet_lock_process_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let lock = WorkspaceLock::acquire(&root).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::workspace_lock_child_process",
                "--nocapture",
            ])
            .env("AVOCET_TEST_LOCK_ROOT", &root)
            .current_dir(&root)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!root.join("lock-acquired").exists());
        drop(lock);
        let status = child.wait().unwrap();
        assert!(status.success());
        assert!(root.join("lock-acquired").is_file());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn package_digest_preserves_binary_and_line_ending_bytes() {
        let dir = std::env::temp_dir().join(format!("avocet_digest_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Avocet.toml"), b"[package]\nname = \"bytes\"\n").unwrap();
        fs::write(dir.join("payload.bin"), [0, 13, 10, 255]).unwrap();
        let first = compute_package_checksum(&dir).unwrap();
        fs::write(dir.join("payload.bin"), [0, 10, 255]).unwrap();
        let second = compute_package_checksum(&dir).unwrap();
        assert_ne!(first, second);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn atomic_replace_preserves_complete_file_contents() {
        let dir = std::env::temp_dir().join(format!("avocet_atomic_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Avocet.lock");
        fs::write(&path, b"old complete lock").unwrap();
        ResolvedWorkspace::atomic_replace_file(&path, b"new complete lock").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new complete lock");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(windows)]
    #[test]
    // The lint concerns Unix modes; here this only clears the Windows read-only attribute.
    #[allow(clippy::permissions_set_readonly_false)]
    fn atomic_replace_retries_windows_sharing_conflicts_and_preserves_old_on_failure() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir =
            std::env::temp_dir().join(format!("avocet_atomic_sharing_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(LOCKFILE_NAME);
        fs::write(&path, b"old complete lock").unwrap();
        let blocker = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let error =
            ResolvedWorkspace::atomic_replace_file(&path, b"new complete lock").unwrap_err();
        assert!(error.contains("failed to atomically replace"), "{error}");
        drop(blocker);
        assert_eq!(fs::read(&path).unwrap(), b"old complete lock");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        let blocker = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(75));
            drop(blocker);
        });
        ResolvedWorkspace::atomic_replace_file(&path, b"new complete lock").unwrap();
        release.join().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new complete lock");

        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions).unwrap();
        assert!(ResolvedWorkspace::atomic_replace_file(&path, b"another lock").is_err());
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&path, permissions).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new complete lock");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(windows)]
    #[test]
    fn journal_rename_waits_for_open_files_and_reports_lasting_denial() {
        let dir =
            std::env::temp_dir().join(format!("avocet_journal_rename_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let staging = dir.join("staging");
        let journal = dir.join("manifest-lock");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("manifest.backup"), b"old manifest").unwrap();

        // Windows denies the rename while any file inside the directory is open.
        let blocker = fs::File::open(staging.join("manifest.backup")).unwrap();
        let error = durable_rename_directory(&staging, &journal).unwrap_err();
        assert!(error.contains("failed to move"), "{error}");
        assert!(error.contains("os error 5"), "{error}");
        assert_eq!(
            fs::read(staging.join("manifest.backup")).unwrap(),
            b"old manifest"
        );
        assert!(!journal.exists());

        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            drop(blocker);
        });
        durable_rename_directory(&staging, &journal).unwrap();
        release.join().unwrap();
        assert!(!staging.exists());
        assert_eq!(
            fs::read(journal.join("manifest.backup")).unwrap(),
            b"old manifest"
        );

        // Only access and sharing errors are retried.
        let started = std::time::Instant::now();
        assert!(durable_rename_directory(&staging, &dir.join("other")).is_err());
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn sha256_matches_fips_180_4_vectors() {
        let mut h_empty = Sha256::new();
        h_empty.update(b"");
        assert_eq!(
            h_empty.finalize_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        let mut h_abc = Sha256::new();
        h_abc.update(b"abc");
        assert_eq!(
            h_abc.finalize_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn manifest_round_trip_workspace_and_dependencies() {
        let src = r#"
# Workspace + package manifest
[package]
name = "demo_app"
version = "0.2.0"
edition = "2026"

[workspace]
members = [
    "packages/math",
    "packages/app",
]
default-member = "packages/app"

[dependencies]
math = { path = "packages/math" }
greeter = { git = "https://example.com/greeter.git", tag = "v0.1.0" }
"#;
        let parsed = Manifest::parse(src).expect("valid manifest");
        assert_eq!(parsed.package.as_ref().unwrap().name, "demo_app");
        assert_eq!(parsed.workspace.as_ref().unwrap().members.len(), 2);
        assert_eq!(
            parsed.dependencies.get("math").unwrap().path.as_deref(),
            Some("packages/math")
        );
        assert_eq!(
            parsed.dependencies.get("greeter").unwrap().tag.as_deref(),
            Some("v0.1.0")
        );

        let reparsed = Manifest::parse(&parsed.to_toml_string()).expect("reparse");
        assert_eq!(parsed, reparsed);
    }

    #[test]
    fn lockfile_round_trip_is_deterministic() {
        let lock = Lockfile {
            lockfile_version: LOCKFILE_VERSION,
            packages: vec![
                LockedPackage {
                    name: "app".to_string(),
                    version: "0.1.0".to_string(),
                    source: "path:packages/app".to_string(),
                    tag: None,
                    rev: None,
                    checksum: "sha256:abcd".to_string(),
                    declaration_fingerprint: "sha256:1111".to_string(),
                    dependencies: vec!["math".to_string()],
                },
                LockedPackage {
                    name: "math".to_string(),
                    version: "0.1.0".to_string(),
                    source: "git:https://example.com/math.git".to_string(),
                    tag: Some("v1.0.0".to_string()),
                    rev: Some("0123456789abcdef0123456789abcdef01234567".to_string()),
                    checksum: "sha256:1234".to_string(),
                    declaration_fingerprint: "sha256:2222".to_string(),
                    dependencies: vec![],
                },
            ],
        };
        let text = lock.to_toml_string();
        let parsed = Lockfile::parse(&text).expect("parse lockfile");
        assert_eq!(lock, parsed);
        assert_eq!(text, parsed.to_toml_string());
    }
}
