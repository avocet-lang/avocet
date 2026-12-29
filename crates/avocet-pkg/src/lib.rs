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
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(windows)]
use std::thread;
#[cfg(windows)]
use std::time::{Duration, Instant};

mod native;

pub use native::{NativeItem, NativePlan, NativeSpec, NativeTable, TargetOs};

pub const MANIFEST_FILE: &str = "Avocet.toml";
pub const LOCKFILE_NAME: &str = "Avocet.lock";
pub const LOCKFILE_VERSION: u32 = 2;

static ATOMIC_FILE_SEQ: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static TRANSACTION_TEST_FAILURES: std::sync::OnceLock<std::sync::Mutex<BTreeSet<String>>> =
    std::sync::OnceLock::new();

/// Process-safe exclusive lock for dependency graph and source-cache transactions.
struct WorkspaceLock {
    file: fs::File,
}

impl WorkspaceLock {
    fn acquire(root: &Path) -> Result<Self, String> {
        let path = root.join(".avocet").join("workspace.lock");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("failed to create workspace lock directory: {error}"))?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| {
                format!(
                    "failed to open workspace lock '{}': {error}",
                    path.display()
                )
            })?;
        lock_file(&file).map_err(|error| {
            format!(
                "failed to acquire workspace lock '{}': {error}",
                path.display()
            )
        })?;
        Ok(Self { file })
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn lock_file(file: &fs::File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    loop {
        // SAFETY: `file` owns a valid descriptor for this call, and flock does not retain it.
        let result = unsafe { flock(file.as_raw_fd(), 2) };
        if result == 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn lock_file(file: &fs::File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn LockFile(
            file: *mut std::ffi::c_void,
            offset_low: u32,
            offset_high: u32,
            count_low: u32,
            count_high: u32,
        ) -> i32;
    }
    loop {
        // SAFETY: the handle belongs to the live `File` and the byte range is valid.
        let result = unsafe { LockFile(file.as_raw_handle().cast(), 0, 0, u32::MAX, u32::MAX) };
        if result != 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(33) {
            return Err(error);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(not(any(unix, windows)))]
fn lock_file(_file: &fs::File) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "process-safe workspace locks are unsupported on this platform",
    ))
}

#[allow(unsafe_code)]
impl Drop for WorkspaceLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            unsafe extern "C" {
                fn flock(fd: i32, operation: i32) -> i32;
            }
            // SAFETY: `file` remains open and owns the descriptor until Drop completes.
            let _ = unsafe { flock(self.file.as_raw_fd(), 8) };
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            #[link(name = "Kernel32")]
            unsafe extern "system" {
                fn UnlockFile(
                    file: *mut std::ffi::c_void,
                    offset_low: u32,
                    offset_high: u32,
                    count_low: u32,
                    count_high: u32,
                ) -> i32;
            }
            // SAFETY: `file` remains open and owns the handle until Drop completes.
            let _ =
                unsafe { UnlockFile(self.file.as_raw_handle().cast(), 0, 0, u32::MAX, u32::MAX) };
        }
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
    pub branch: Option<String>,
    pub tag: Option<String>,
    pub rev: Option<String>,
}

impl DependencySpec {
    pub fn git_ref(&self) -> Option<&str> {
        self.rev
            .as_deref()
            .or(self.tag.as_deref())
            .or(self.branch.as_deref())
    }

    pub fn format_toml_inline(&self) -> String {
        if self.path.is_none()
            && self.git.is_none()
            && self.branch.is_none()
            && self.tag.is_none()
            && self.rev.is_none()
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
        if let Some(b) = &self.branch {
            parts.push(format!("branch = \"{}\"", escape_toml_str(b)));
        }
        if let Some(t) = &self.tag {
            parts.push(format!("tag = \"{}\"", escape_toml_str(t)));
        }
        if let Some(r) = &self.rev {
            parts.push(format!("rev = \"{}\"", escape_toml_str(r)));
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
    /// Git repository checkout with exact resolved commit SHA.
    Git {
        url: String,
        reference: Option<String>,
        rev: String,
    },
}

impl PackageSource {
    pub fn lock_source_string(&self) -> String {
        match self {
            PackageSource::Path(rel) => format!("path:{rel}"),
            PackageSource::Git { url, reference, .. } => match reference {
                Some(r) => format!("git:{}#{r}", sanitize_git_url(url)),
                None => format!("git:{}", sanitize_git_url(url)),
            },
        }
    }

    pub fn short_label(&self) -> String {
        match self {
            PackageSource::Path(rel) => format!("path:{rel}"),
            PackageSource::Git { url, rev, .. } => {
                let short = &rev[..rev.len().min(8)];
                format!("git:{}@{short}", sanitize_git_url(url))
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
    /// Verified content checksum computed from package sources or Git blobs during this
    /// resolution. Empty when resolution did not verify source contents (offline modes).
    pub checksum: String,
    /// Unverified checksum carried over from an existing lock v2 entry for an unchanged Git
    /// dependency during offline resolution. Used only to preserve `Avocet.lock`; must not be
    /// treated as a verified content digest.
    pub locked_checksum: Option<String>,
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
}

/// One package whose locked source changed during an explicit update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageUpdate {
    pub name: String,
    pub old_rev: Option<String>,
    pub new_rev: Option<String>,
}

impl ResolvedWorkspace {
    pub fn package_by_name(&self, name: &str) -> Option<&ResolvedPackage> {
        self.packages.iter().find(|p| p.name == name)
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
                rev: match &p.source {
                    PackageSource::Git { rev, .. } => Some(rev.clone()),
                    PackageSource::Path(_) => None,
                },
                checksum: match &p.source {
                    PackageSource::Path(_) => String::new(),
                    PackageSource::Git { .. } => {
                        if !p.checksum.is_empty() {
                            p.checksum.clone()
                        } else {
                            p.locked_checksum.clone().unwrap_or_default()
                        }
                    }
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
        if fs::read(&lock_path).is_ok_and(|existing| existing == serialized.as_bytes()) {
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
                "failed to activate recovery journal '{}': {error}",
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
            "failed to activate recovery journal '{}': {error}",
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

        for (line_no, raw) in logical_toml_lines(input).into_iter().enumerate() {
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
                    rev: None,
                    checksum: String::new(),
                    declaration_fingerprint: String::new(),
                    dependencies: Vec::new(),
                });
                continue;
            }
            let (key, val_raw) = split_key_value(line).ok_or_else(|| {
                format!("Avocet.lock line {}: expected `key = value`", line_no + 1)
            })?;
            if let Some(pkg) = &mut current {
                match key {
                    "name" => pkg.name = parse_toml_string(val_raw)?,
                    "version" => pkg.version = parse_toml_string(val_raw)?,
                    "source" => pkg.source = parse_toml_string(val_raw)?,
                    "rev" => pkg.rev = Some(parse_toml_string(val_raw)?),
                    "checksum" => pkg.checksum = parse_toml_string(val_raw)?,
                    "declaration_fingerprint" => {
                        pkg.declaration_fingerprint = parse_toml_string(val_raw)?
                    }
                    "dependencies" => pkg.dependencies = parse_toml_string_array(val_raw)?,
                    other => {
                        return Err(format!(
                            "Avocet.lock line {}: unknown package field '{other}'",
                            line_no + 1
                        ));
                    }
                }
            } else if key == "lockfile_version" {
                lockfile_version = val_raw.trim().parse::<u32>().map_err(|_| {
                    format!(
                        "Avocet.lock line {}: invalid lockfile_version '{val_raw}'",
                        line_no + 1
                    )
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
        }

        let mut manifest = Manifest::default();
        let mut section = Section::Root;

        for (idx, raw) in logical_toml_lines(input).into_iter().enumerate() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                let header = line[1..line.len() - 1].trim();
                section = match header {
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
                            return Err(format!("line {}: empty dependency table name", idx + 1));
                        }
                        manifest.dependencies.entry(dep_name.clone()).or_default();
                        Section::DependencySubtable(dep_name)
                    }
                    h if NativeSpec::section(h).is_some() => {
                        let os = NativeSpec::section(h)
                            .unwrap()
                            .map_err(|e| format!("line {}: {e}", idx + 1))?;
                        Section::Native(os)
                    }
                    other => {
                        return Err(format!("line {}: unsupported section '[{other}]'", idx + 1));
                    }
                };
                continue;
            }

            let (key, val_raw) = split_key_value(line)
                .ok_or_else(|| format!("line {}: expected `key = value`", idx + 1))?;

            match &section {
                Section::Root => {
                    return Err(format!(
                        "line {}: unexpected top-level key '{key}' outside a section",
                        idx + 1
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
                            return Err(format!(
                                "line {}: unknown [package] key '{other}'",
                                idx + 1
                            ));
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
                                "line {}: unknown [workspace] key '{other}'",
                                idx + 1
                            ));
                        }
                    }
                }
                Section::Dependencies => {
                    let spec = parse_dep_value(val_raw)?;
                    manifest.dependencies.insert(key.to_string(), spec);
                }
                Section::DependencySubtable(dep_name) => {
                    let spec = manifest.dependencies.entry(dep_name.clone()).or_default();
                    apply_dep_field(spec, key, val_raw)?;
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
                        .map_err(|e| format!("line {}: {e}", idx + 1))?;
                }
            }
        }

        if let Some(pkg) = &manifest.package
            && pkg.name.is_empty()
        {
            return Err("[package] section is missing required field `name`".to_string());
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
            return Err(
                "[native] describes a package and requires a `[package]` section".to_string(),
            );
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
    for line in logical_toml_lines(&index) {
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
    let _workspace_lock = WorkspaceLock::acquire(manifest_path.parent().unwrap_or(Path::new(".")))?;
    recover_transaction(manifest_path)?;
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
    let _workspace_lock = WorkspaceLock::acquire(manifest_path.parent().unwrap_or(Path::new(".")))?;
    recover_transaction(manifest_path)?;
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
        let resolved = resolve_workspace_with(manifest_path, Resolve::Fetch, None)?;
        let candidate_lock = resolved.to_lockfile().to_toml_string();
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
        resolved.write_lockfile_locked()?;
        transaction_test_fail("lock-committed")?;
        transaction_test_crash("after-lock-replace");
        Ok(resolved)
    })();
    match result {
        Ok(resolved) => match finalize_transaction(&journal) {
            Ok(()) => Ok(resolved),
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
    let _workspace_lock = WorkspaceLock::acquire(manifest_path.parent().unwrap_or(Path::new(".")))?;
    recover_transaction(manifest_path)?;
    let mode = match (locked, offline) {
        (true, true) => Resolve::Frozen,
        (false, true) => Resolve::OfflineStrict,
        (_, false) => Resolve::Fetch,
    };
    let resolved = resolve_workspace_with(manifest_path, mode, None)?;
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
    } else {
        resolved.write_lockfile_locked()?;
    }
    Ok(resolved)
}

/// Explicitly refreshes all or selected mutable Git dependencies and optionally writes the lock.
pub fn update_dependencies(
    manifest_path: &Path,
    names: &[String],
    dry_run: bool,
) -> Result<(ResolvedWorkspace, Vec<PackageUpdate>), String> {
    let _workspace_lock = WorkspaceLock::acquire(manifest_path.parent().unwrap_or(Path::new(".")))?;
    recover_transaction(manifest_path)?;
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
    let resolved = resolve_workspace_with(manifest_path, mode, selected)?;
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
    if !dry_run {
        resolved.write_lockfile_locked()?;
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
            .is_none_or(|old| old.source != pkg.source || old.rev != pkg.rev)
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
            old_rev: previous.get(&name).and_then(|pkg| pkg.rev.clone()),
            new_rev: next.get(&name).and_then(|pkg| pkg.rev.clone()),
            name,
        })
        .collect();
    Ok((resolved, changes))
}

/// Resolves the package graph without side effects, for an editor. A Git dependency is
/// taken from its existing checkout under `.avocet/deps` and left out when there is none (its
/// `use` then reports an undefined module until a build fetches it). No checksum is
/// computed, and nothing is cloned, fetched or written.
pub fn resolve_workspace_offline(manifest_path: &Path) -> Result<ResolvedWorkspace, String> {
    ensure_transaction_complete(manifest_path)?;
    resolve_workspace_with(manifest_path, Resolve::Offline, None)
}

/// Resolves cached sources for `pkg lock --check`. Unlike editor resolution, this requires every
/// locked transitive source so declaration agreement can be checked completely.
pub fn resolve_workspace_lock_check(manifest_path: &Path) -> Result<ResolvedWorkspace, String> {
    ensure_transaction_complete(manifest_path)?;
    resolve_workspace_with(manifest_path, Resolve::LockCheck, None)
}

/// Resolves only cached sources and verifies their immutable snapshot contents against Git blobs.
pub fn resolve_workspace_verify_sources(manifest_path: &Path) -> Result<ResolvedWorkspace, String> {
    ensure_transaction_complete(manifest_path)?;
    resolve_workspace_with(manifest_path, Resolve::VerifySources, None)
}

/// Whether resolution may fetch Git dependencies and hash package contents.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Resolve {
    Fetch,
    Update,
    UpdateDryRun,
    Offline,
    OfflineStrict,
    Frozen,
    LockCheck,
    VerifySources,
}

fn resolve_workspace_with(
    manifest_path: &Path,
    mode: Resolve,
    update_names: Option<BTreeSet<String>>,
) -> Result<ResolvedWorkspace, String> {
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
        } else if mode == Resolve::Frozen {
            return Err(format!(
                "LOCK_OUT_OF_DATE: '{}' is required by --locked",
                lock_path.display()
            ));
        } else {
            (LOCKFILE_VERSION, HashMap::new())
        };

    struct LoadedPkg {
        name: String,
        version: String,
        entry_file: PathBuf,
        manifest_path: PathBuf,
        exports: Vec<String>,
        has_main_entry: bool,
        source: PackageSource,
        checksum: String,
        locked_checksum: Option<String>,
        declaration_fingerprint: String,
        dep_names: Vec<String>,
        is_workspace_member: bool,
        native: NativeSpec,
    }

    struct ResolverState {
        workspace_root: PathBuf,
        mode: Resolve,
        lockfile_version: u32,
        locked_packages: HashMap<String, LockedPackage>,
        update_names: Option<BTreeSet<String>>,
        update_candidates: HashMap<(String, String), String>,
        loaded: HashMap<String, LoadedPkg>,
        dir_by_name: HashMap<String, PathBuf>,
    }

    impl ResolverState {
        fn carry_over_git_checksum(
            &self,
            pkg_name: &str,
            version: &str,
            source: &PackageSource,
            declaration_fingerprint: &str,
        ) -> Result<String, String> {
            let lock_path = self.workspace_root.join(LOCKFILE_NAME);
            if self.lockfile_version != LOCKFILE_VERSION {
                return Err(format!(
                    "LOCK_OUT_OF_DATE: '{}' uses lockfile version {}; run `avocet pkg lock` online to migrate Git dependency '{pkg_name}'",
                    lock_path.display(),
                    self.lockfile_version
                ));
            }
            let PackageSource::Git { rev, .. } = source else {
                return Err(format!(
                    "LOCK_OUT_OF_DATE: expected Git source for '{pkg_name}'"
                ));
            };
            let Some(locked) = self.locked_packages.get(pkg_name) else {
                return Err(format!(
                    "LOCK_OUT_OF_DATE: '{}' has no locked entry for Git dependency '{pkg_name}'; run `avocet pkg lock` online",
                    lock_path.display()
                ));
            };
            if rev.is_empty()
                || locked.source != source.lock_source_string()
                || locked.rev.as_deref() != Some(rev.as_str())
            {
                return Err(format!(
                    "LOCK_OUT_OF_DATE: '{}' does not match source or revision for Git dependency '{pkg_name}'; run `avocet pkg lock` online",
                    lock_path.display()
                ));
            }
            if locked.version != version
                || locked.declaration_fingerprint != declaration_fingerprint
            {
                return Err(format!(
                    "LOCK_OUT_OF_DATE: '{}' does not match manifest for Git dependency '{pkg_name}'; run `avocet pkg lock` online",
                    lock_path.display()
                ));
            }
            if !is_valid_sha256_digest(&locked.checksum) {
                return Err(format!(
                    "LOCK_OUT_OF_DATE: '{}' is missing a valid checksum for Git dependency '{pkg_name}'; run `avocet pkg lock` online",
                    lock_path.display()
                ));
            }
            Ok(locked.checksum.clone())
        }

        fn load_recursive(
            &mut self,
            pkg_dir: &Path,
            source: PackageSource,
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
                    return Err(format!(
                        "conflicting package '{pkg_name}': resolved to both '{}' and '{}'",
                        existing_dir.display(),
                        pkg_dir.display()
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
            let (checksum, locked_checksum) = match self.mode {
                Resolve::Fetch | Resolve::Update | Resolve::UpdateDryRun => {
                    let computed = match &source {
                        PackageSource::Git { rev, .. } => {
                            let repository = repository_path(&self.workspace_root, &pkg_name);
                            compute_git_tree_checksum(
                                &repository,
                                &pkg_dir,
                                rev,
                                self.mode != Resolve::UpdateDryRun,
                            )?
                        }
                        PackageSource::Path(_) => compute_package_checksum(&pkg_dir)?,
                    };
                    (computed, None)
                }
                Resolve::Offline | Resolve::LockCheck => (String::new(), None),
                Resolve::OfflineStrict | Resolve::Frozen => match &source {
                    PackageSource::Path(_) => (String::new(), None),
                    PackageSource::Git { .. } => {
                        let carried = self.carry_over_git_checksum(
                            &pkg_name,
                            &meta.version,
                            &source,
                            &declaration_fingerprint,
                        )?;
                        (String::new(), Some(carried))
                    }
                },
                Resolve::VerifySources => {
                    let computed = match &source {
                        PackageSource::Git { rev, .. } => {
                            let repository = repository_path(&self.workspace_root, &pkg_name);
                            compute_git_tree_checksum(&repository, &pkg_dir, rev, true)?
                        }
                        PackageSource::Path(_) => compute_package_checksum(&pkg_dir)?,
                    };
                    (computed, None)
                }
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
                    locked_checksum,
                    declaration_fingerprint,
                    dep_names: Vec::new(),
                    is_workspace_member,
                    native: manifest.native.clone(),
                },
            );

            let mut dep_names = Vec::new();
            for (dep_name, dep_spec) in &manifest.dependencies {
                let Some((dep_dir, dep_source)) = resolve_dependency_source(
                    &self.workspace_root,
                    &pkg_dir,
                    dep_name,
                    dep_spec,
                    self.mode,
                    self.lockfile_version,
                    self.locked_packages.get(dep_name),
                    self.update_names
                        .as_ref()
                        .is_none_or(|names| names.contains(dep_name)),
                    &mut self.update_candidates,
                )?
                else {
                    dep_names.push(dep_name.clone());
                    continue;
                };
                let resolved_name =
                    self.load_recursive(&dep_dir, dep_source, false, Some(dep_name))?;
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
        lockfile_version,
        locked_packages,
        update_names,
        update_candidates: HashMap::new(),
        loaded: HashMap::new(),
        dir_by_name: HashMap::new(),
    };

    let mut workspace_members = Vec::new();
    let mut default_member_name: Option<String> = None;

    if let Some(ws) = &root_manifest.workspace {
        for member_rel in &ws.members {
            let member_dir = root_dir.join(member_rel);
            let rel_norm = normalize_rel_path(&root_dir, &member_dir);
            let member_name =
                state.load_recursive(&member_dir, PackageSource::Path(rel_norm), true, None)?;
            if ws.default_member.as_deref() == Some(member_rel.as_str())
                || ws.default_member.as_deref() == Some(member_name.as_str())
            {
                default_member_name = Some(member_name.clone());
            }
            workspace_members.push(member_name);
        }
    }

    if root_manifest.package.is_some() {
        let root_name =
            state.load_recursive(&root_dir, PackageSource::Path(".".to_string()), true, None)?;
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
                locked_checksum: pkg.locked_checksum,
                declaration_fingerprint: pkg.declaration_fingerprint,
                dependencies: pkg.dep_names,
                is_workspace_member: pkg.is_workspace_member,
                native: pkg.native,
            });
        }
    }

    Ok(ResolvedWorkspace {
        root_dir,
        manifest_path: canonical_manifest,
        workspace_members,
        default_member: default_member_name,
        packages,
    })
}

#[allow(clippy::too_many_arguments)]
fn resolve_dependency_source(
    workspace_root: &Path,
    declaring_pkg_dir: &Path,
    dep_name: &str,
    spec: &DependencySpec,
    mode: Resolve,
    lockfile_version: u32,
    locked: Option<&LockedPackage>,
    update_selected: bool,
    update_candidates: &mut HashMap<(String, String), String>,
) -> Result<Option<(PathBuf, PackageSource)>, String> {
    if let Some(rel_path) = &spec.path {
        let target = declaring_pkg_dir.join(rel_path);
        if !target.is_dir() {
            return Err(format!(
                "path dependency '{dep_name}' does not exist at '{}'",
                target.display()
            ));
        }
        let canon = canonicalize_clean(&target)?;
        let rel_norm = normalize_rel_path(workspace_root, &canon);
        return Ok(Some((canon, PackageSource::Path(rel_norm))));
    }

    if let Some(git_url) = &spec.git {
        validate_git_source(git_url)?;
        let stable_url = sanitize_git_url(git_url);
        let update_key = (
            stable_url.clone(),
            spec.git_ref().unwrap_or("HEAD").to_string(),
        );
        let requested_source = match spec.git_ref() {
            Some(r) => format!("git:{stable_url}#{r}"),
            None => format!("git:{stable_url}"),
        };
        let mut pinned = spec.clone();
        if !matches!(mode, Resolve::Update | Resolve::UpdateDryRun)
            || !update_selected
            || spec.tag.is_some()
            || spec.rev.is_some()
        {
            if let Some(lock) = locked.filter(|l| l.source == requested_source && l.rev.is_some()) {
                pinned.branch = None;
                pinned.tag = None;
                pinned.rev = lock.rev.clone();
            }
        }
        let effective = if pinned.rev.is_some() { &pinned } else { spec };
        let legacy_locked_entry = (lockfile_version == 1)
            .then_some(locked)
            .flatten()
            .filter(|lock| lock.source == requested_source);
        let legacy_locked_rev = legacy_locked_entry.and_then(|lock| lock.rev.as_deref());
        let explicit_mutable_update = matches!(mode, Resolve::Update | Resolve::UpdateDryRun)
            && update_selected
            && spec.tag.is_none()
            && spec.rev.is_none();
        if legacy_locked_entry.is_some() && legacy_locked_rev.is_none() && !explicit_mutable_update
        {
            return Err(lock_v1_recovery_diagnostic(dep_name, spec, None));
        }
        let (checkout_dir, rev) = match mode {
            Resolve::Fetch => {
                match checkout_git_dependency(
                    workspace_root,
                    dep_name,
                    git_url,
                    effective,
                    false,
                    true,
                ) {
                    Ok(resolved) => resolved,
                    Err(error) => {
                        let unavailable_legacy_rev = legacy_locked_rev.is_some_and(|legacy_rev| {
                            let repository = repository_path(workspace_root, dep_name);
                            repository.join(".git").exists()
                                && !git_has_commit(&repository, legacy_rev)
                        });
                        if unavailable_legacy_rev {
                            return Err(lock_v1_recovery_diagnostic(
                                dep_name,
                                spec,
                                legacy_locked_rev,
                            ));
                        }
                        return Err(error);
                    }
                }
            }
            Resolve::Update | Resolve::UpdateDryRun
                if update_selected && spec.tag.is_none() && spec.rev.is_none() =>
            {
                let (checkout, rev) = if let Some(candidate) = update_candidates.get(&update_key) {
                    let mut fixed = spec.clone();
                    fixed.branch = None;
                    fixed.tag = None;
                    fixed.rev = Some(candidate.clone());
                    checkout_git_dependency(
                        workspace_root,
                        dep_name,
                        git_url,
                        &fixed,
                        false,
                        mode == Resolve::Update,
                    )?
                } else {
                    checkout_git_dependency(
                        workspace_root,
                        dep_name,
                        git_url,
                        spec,
                        true,
                        mode == Resolve::Update,
                    )?
                };
                update_candidates.insert(update_key, rev.clone());
                (checkout, rev)
            }
            Resolve::Update | Resolve::UpdateDryRun => {
                checkout_git_dependency(workspace_root, dep_name, git_url, effective, false, true)?
            }
            Resolve::Offline
            | Resolve::OfflineStrict
            | Resolve::Frozen
            | Resolve::LockCheck
            | Resolve::VerifySources => {
                if matches!(mode, Resolve::OfflineStrict | Resolve::Frozen)
                    && lockfile_version != LOCKFILE_VERSION
                {
                    return Err(format!(
                        "LOCK_OUT_OF_DATE: '{}' uses lockfile version {lockfile_version}; run `avocet pkg lock` online to migrate Git dependency '{dep_name}'",
                        workspace_root.join(LOCKFILE_NAME).display()
                    ));
                }
                let Some((locked_rev, checkout)) = locked.and_then(|l| {
                    let rev = l.rev.as_deref()?;
                    (l.source == requested_source && !rev.is_empty())
                        .then(|| (rev, snapshot_path(workspace_root, dep_name, rev)))
                }) else {
                    if mode == Resolve::Frozen {
                        return Err(format!(
                            "LOCK_OUT_OF_DATE: '{}' has no locked revision matching dependency '{dep_name}'; remove --locked or run `avocet pkg lock`",
                            workspace_root.join(LOCKFILE_NAME).display()
                        ));
                    }
                    if matches!(mode, Resolve::LockCheck | Resolve::OfflineStrict) {
                        return Err(format!(
                            "SOURCE_UNAVAILABLE: lock has no resolved source for dependency '{dep_name}'"
                        ));
                    }
                    return Ok(None);
                };
                if !checkout.join(MANIFEST_FILE).is_file() {
                    if matches!(
                        mode,
                        Resolve::LockCheck | Resolve::OfflineStrict | Resolve::Frozen
                    ) {
                        return Err(format!(
                            "SOURCE_UNAVAILABLE: cached source for dependency '{dep_name}' is missing"
                        ));
                    }
                    return Ok(None);
                }
                (canonicalize_clean(&checkout)?, locked_rev.to_owned())
            }
        };
        return Ok(Some((
            checkout_dir,
            PackageSource::Git {
                url: stable_url,
                reference: spec.git_ref().map(ToOwned::to_owned),
                rev,
            },
        )));
    }

    Err(format!(
        "dependency '{dep_name}' requires a `path` or `git` source (central registry not yet enabled in v0.1.0-beta.1)"
    ))
}

fn lock_v1_recovery_diagnostic(
    dep_name: &str,
    spec: &DependencySpec,
    locked_rev: Option<&str>,
) -> String {
    let locked_rev = locked_rev.unwrap_or("<missing from lock v1>");
    let recovery = if let Some(tag) = &spec.tag {
        format!(
            "Dependency '{dep_name}' is pinned to tag '{tag}'. Restore the exact recorded commit or explicitly change the tag in Avocet.toml and run `avocet pkg lock`. A moved tag or different SHA will not be accepted implicitly."
        )
    } else if let Some(rev) = &spec.rev {
        format!(
            "Dependency '{dep_name}' is pinned to rev '{rev}'. Restore the exact recorded commit or explicitly change the rev in Avocet.toml and run `avocet pkg lock`. A different SHA will not be accepted implicitly."
        )
    } else {
        format!(
            "Dependency '{dep_name}' uses a mutable Git reference. Restore the recorded commit or run `avocet pkg update {dep_name}` to explicitly select the current remote commit. Normal resolution will not replace the recorded SHA."
        )
    };
    format!(
        "LOCK_V1_RECOVERY_REQUIRED: cannot recover the SHA '{locked_rev}' recorded for dependency '{dep_name}' in lock v1. {recovery}"
    )
}

fn checkout_git_dependency(
    workspace_root: &Path,
    dep_name: &str,
    git_url: &str,
    spec: &DependencySpec,
    update: bool,
    publish_snapshot: bool,
) -> Result<(PathBuf, String), String> {
    validate_cache_package_name(dep_name)?;
    let checkout_dir = repository_path(workspace_root, dep_name);
    let cache_root = checkout_dir
        .parent()
        .expect("repository cache path has parent");
    fs::create_dir_all(cache_root)
        .map_err(|e| format!("failed to create '{}': {e}", cache_root.display()))?;

    let is_local = Path::new(git_url).is_dir();
    let remote_changed = checkout_dir.join(".git").exists()
        && !is_local
        && git_origin_url(&checkout_dir).is_some_and(|existing| {
            normalize_git_cache_url(&existing) != normalize_git_cache_url(git_url)
        });
    if is_local {
        // Names can move, but a full commit ID that the cache has needs nothing from the source.
        let cached = checkout_dir.join(".git").exists()
            && spec
                .rev
                .as_deref()
                .is_some_and(|rev| is_full_commit_id(rev) && git_has_commit(&checkout_dir, rev));
        if !cached {
            if checkout_dir.exists() {
                remove_dir_all_force(&checkout_dir);
            }
            let local_repo = canonicalize_clean(Path::new(git_url))?;
            fetch_local_git_repo(&local_repo, &checkout_dir, dep_name, spec.git_ref())?;
        }
    } else if !checkout_dir.join(".git").exists() || remote_changed {
        if checkout_dir.exists() {
            remove_dir_all_force(&checkout_dir);
        }
        let out = git_command()
            .args(["-c", "advice.detachedHead=false", "clone", "--quiet"])
            .arg(git_url)
            .arg(&checkout_dir)
            .output()
            .map_err(|e| format!("failed to invoke `git` for dependency '{dep_name}': {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "`git clone` failed for dependency '{dep_name}' (Git diagnostics omitted to protect credentials)"
            ));
        }
    } else if let Some(target_ref) = spec.git_ref()
        && !git_has_commit(&checkout_dir, target_ref)
    {
        // Best-effort fetch of a reference the checkout does not have yet. A fetch moves only
        // remote refs, so it cannot change a checkout without a reference or one whose
        // reference is already present; skipping it there keeps builds off the network.
        let _ = git_command()
            .arg("-C")
            .arg(&checkout_dir)
            .args(["fetch", "--all", "--tags", "--quiet"])
            .output();
    }

    let update_ref = if update {
        let branch = if let Some(branch) = &spec.branch {
            branch.clone()
        } else {
            let out = git_command()
                .arg("-C")
                .arg(&checkout_dir)
                .args(["ls-remote", "--symref", git_url, "HEAD"])
                .output()
                .map_err(|e| format!("failed to query remote default branch: {e}"))?;
            if !out.status.success() {
                return Err("failed to query remote default branch (Git diagnostics omitted to protect credentials)".into());
            }
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .find_map(|line| {
                    line.strip_prefix("ref: refs/heads/").and_then(|tail| {
                        tail.split_once('\t').map(|(branch, _)| branch.to_string())
                    })
                })
                .ok_or_else(|| "remote HEAD does not identify a default branch".to_string())?
        };
        let source_ref = format!("refs/heads/{branch}");
        if is_local {
            // The refs were fetched above. A second read could see a different commit.
            Some(source_ref)
        } else {
            let dest_ref = format!("refs/remotes/origin/{branch}");
            let refspec = format!("+{source_ref}:{dest_ref}");
            let out = git_command()
                .arg("-C")
                .arg(&checkout_dir)
                .args(["fetch", "--quiet", git_url])
                .arg(refspec)
                .output()
                .map_err(|e| format!("failed to fetch update ref: {e}"))?;
            if !out.status.success() {
                return Err(
                    "failed to fetch update ref (Git diagnostics omitted to protect credentials)"
                        .into(),
                );
            }
            Some(dest_ref)
        }
    } else {
        None
    };
    let target_ref = update_ref.as_deref().or_else(|| spec.git_ref());
    if let Some(target_ref) = target_ref {
        let out = git_command()
            .arg("-C")
            .arg(&checkout_dir)
            .args([
                "-c",
                "advice.detachedHead=false",
                "checkout",
                "--force",
                "--quiet",
                target_ref,
            ])
            .output()
            .map_err(|e| {
                format!("failed to invoke `git checkout` for dependency '{dep_name}': {e}")
            })?;
        if !out.status.success() {
            return Err(format!(
                "`git checkout {target_ref}` failed for dependency '{dep_name}' (Git diagnostics omitted to protect credentials)"
            ));
        }
    }

    let rev_out = git_command()
        .arg("-C")
        .arg(&checkout_dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .map_err(|e| format!("failed to resolve git revision for '{dep_name}': {e}"))?;
    if !rev_out.status.success() {
        return Err(format!(
            "`git rev-parse HEAD` failed for dependency '{dep_name}' (Git diagnostics omitted to protect credentials)"
        ));
    }
    let rev = String::from_utf8_lossy(&rev_out.stdout).trim().to_string();
    let repo = canonicalize_clean(&checkout_dir)?;
    let snapshot = snapshot_path(workspace_root, dep_name, &rev);
    if !snapshot.exists() && publish_snapshot {
        let parent = snapshot.parent().expect("snapshot has parent");
        fs::create_dir_all(parent).map_err(|e| format!("failed to create snapshot cache: {e}"))?;
        let stage_root = workspace_root.join(".avocet").join("deps").join("staging");
        fs::create_dir_all(&stage_root)
            .map_err(|e| format!("failed to create snapshot staging: {e}"))?;
        let stage = stage_root.join(format!(
            "{}-{}",
            std::process::id(),
            ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        materialize_git_snapshot(&repo, &rev, &stage)?;
        if let Err(e) = fs::rename(&stage, &snapshot) {
            let _ = fs::remove_dir_all(&stage);
            if !snapshot.exists() {
                return Err(format!("failed to publish immutable source snapshot: {e}"));
            }
        }
        make_snapshot_read_only(&snapshot)?;
    }
    let source = if snapshot.exists() {
        snapshot.as_path()
    } else {
        repo.as_path()
    };
    Ok((canonicalize_clean(source)?, rev))
}

/// Whether `rev` is a complete SHA-1 or SHA-256 commit ID rather than a name or a prefix.
fn is_full_commit_id(rev: &str) -> bool {
    matches!(rev.len(), 40 | 64) && rev.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether `reference` names a commit in the checkout's repository.
fn git_has_commit(checkout_dir: &Path, reference: &str) -> bool {
    git_commit_id(checkout_dir, reference).is_some()
}

/// The full ID of the commit that `reference` names in the repository.
fn git_commit_id(repository: &Path, reference: &str) -> Option<String> {
    let out = git_command()
        .arg("-C")
        .arg(repository)
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("{reference}^{{commit}}"))
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn validate_cache_package_name(pkg_name: &str) -> Result<(), String> {
    if pkg_name.is_empty()
        || pkg_name == "."
        || pkg_name == ".."
        || pkg_name.contains(['/', '\\', ':', '\0'])
        || pkg_name.chars().any(char::is_control)
    {
        return Err(format!(
            "invalid package name '{pkg_name}' for dependency cache directory"
        ));
    }
    Ok(())
}

fn normalize_git_cache_url(url: &str) -> String {
    sanitize_git_url(url).replace('\\', "/")
}

fn git_origin_url(checkout_dir: &Path) -> Option<String> {
    let out = git_command()
        .arg("-C")
        .arg(checkout_dir)
        .args(["remote", "get-url", "origin"])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|url| !url.is_empty())
}

fn short_rev_segment(rev: &str) -> &str {
    rev.get(..12).unwrap_or(rev)
}

fn repository_path(workspace_root: &Path, pkg_name: &str) -> PathBuf {
    workspace_root
        .join(".avocet")
        .join("deps")
        .join("repositories")
        .join(pkg_name)
}

/// Creates a Git process with user/system config injection and external credential helpers
/// disabled. SSH still uses OpenSSH's normal host-key verification and agent channel; HTTPS keeps
/// Git's certificate validation enabled.
fn git_command() -> Command {
    let mut command = Command::new("git");
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if name.starts_with("GIT_")
            || cfg!(windows) && name.to_ascii_uppercase().starts_with("GIT_")
        {
            command.env_remove(key);
        }
    }
    command.env_remove("SSH_ASKPASS");
    let null_device = if cfg!(windows) { "NUL" } else { "/dev/null" };
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null_device)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c",
            "credential.helper=",
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.https.allow=always",
            "-c",
            "protocol.ssh.allow=always",
            "-c",
            "protocol.file.allow=always",
        ]);
    command
        .arg("-c")
        .arg(format!("core.hooksPath={null_device}"));
    command
}

fn snapshot_path(workspace_root: &Path, pkg_name: &str, rev: &str) -> PathBuf {
    workspace_root
        .join(".avocet")
        .join("deps")
        .join("snapshots")
        .join(pkg_name)
        .join(short_rev_segment(rev))
}

fn validate_git_source(url: &str) -> Result<(), String> {
    if Path::new(url).is_dir() {
        return Ok(());
    }
    if url.contains(['?', '#']) || url.chars().any(char::is_control) {
        return Err(
            "Git source URL may not contain a query, fragment, or control character".into(),
        );
    }
    if let Some(rest) = url.strip_prefix("https://") {
        let authority = rest.split('/').next().unwrap_or_default();
        if authority.is_empty() || authority.contains('@') {
            return Err("HTTPS Git source must have a host and no embedded credentials".into());
        }
        return Ok(());
    }
    if let Some(rest) = url.strip_prefix("ssh://") {
        let authority = rest.split('/').next().unwrap_or_default();
        let (user, host) = authority
            .rsplit_once('@')
            .map_or((None, authority), |(user, host)| (Some(user), host));
        if host.is_empty() || user.is_some_and(|name| name.contains(':')) {
            return Err("SSH Git source must have a host and may not embed a password".into());
        }
        return Ok(());
    }
    if let Some((user, rest)) = url.split_once('@')
        && !user.is_empty()
        && !user.contains(['/', ':'])
        && let Some((host, path)) = rest.split_once(':')
        && !host.is_empty()
        && !path.is_empty()
        && !host.contains('/')
    {
        return Ok(());
    }
    Err("Git source must use HTTPS, SSH, or an existing local repository path".into())
}

/// Removes SSH usernames from URLs before storing, hashing, or displaying a source identity.
fn sanitize_git_url(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("ssh://") {
        if let Some((_, host_path)) = rest.split_once('@') {
            return format!("ssh://{host_path}");
        }
        return url.replace('\\', "/");
    }
    if let Some((_, host_path)) = url.split_once('@')
        && !host_path.contains("//")
        && host_path.contains(':')
    {
        return host_path.replace('\\', "/");
    }
    url.replace('\\', "/")
}

/// Materializes a source snapshot from Git object bytes, without exposing a mutable checkout or
/// invoking checkout filters. Symlinks and submodules are rejected by the package security policy.
fn materialize_git_snapshot(
    repository: &Path,
    commit: &str,
    destination: &Path,
) -> Result<(), String> {
    let tree = git_command()
        .arg("-C")
        .arg(repository)
        .args(["ls-tree", "-rz", "--full-tree", commit])
        .output()
        .map_err(|e| format!("failed to inspect Git source tree: {e}"))?;
    if !tree.status.success() {
        return Err("failed to inspect Git source tree".into());
    }
    fs::create_dir_all(destination)
        .map_err(|e| format!("failed to create snapshot staging directory: {e}"))?;
    for record in tree.stdout.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let Some(tab) = record.iter().position(|b| *b == b'\t') else {
            return Err("malformed git ls-tree record".into());
        };
        let header =
            std::str::from_utf8(&record[..tab]).map_err(|_| "invalid Git tree metadata")?;
        let mut fields = header.split(' ');
        let mode = fields.next().unwrap_or("");
        let kind = fields.next().unwrap_or("");
        let oid = fields.next().unwrap_or("");
        if kind == "commit" {
            return Err("Git submodules are not supported".into());
        }
        if mode == "120000" {
            return Err("Git source symlinks are not supported".into());
        }
        if !matches!(mode, "100644" | "100755") || kind != "blob" {
            return Err("unsupported Git source file type".into());
        }
        let rel = std::str::from_utf8(&record[tab + 1..])
            .map_err(|_| "non-UTF-8 Git paths are not supported")?;
        let rel_path = validate_git_source_relative_path(rel)?;
        let object = git_command()
            .arg("-C")
            .arg(repository)
            .args(["cat-file", "blob", oid])
            .output()
            .map_err(|e| format!("failed to read Git blob: {e}"))?;
        if !object.status.success() {
            return Err("failed to read Git blob".into());
        }
        if object
            .stdout
            .starts_with(b"version https://git-lfs.github.com/spec/v1\n")
        {
            return Err("Git LFS sources are not supported".into());
        }
        let file = destination.join(rel_path);
        let parent = file.parent().expect("Git file path has parent");
        fs::create_dir_all(parent).map_err(|e| format!("failed to create snapshot path: {e}"))?;
        fs::write(&file, object.stdout)
            .map_err(|e| format!("failed to write snapshot file '{}': {e}", file.display()))?;
        #[cfg(unix)]
        if mode == "100755" {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o555))
                .map_err(|e| format!("failed to preserve executable mode: {e}"))?;
        }
    }
    Ok(())
}

fn validate_git_source_relative_path(rel: &str) -> Result<&Path, String> {
    let path = Path::new(rel);
    if rel.starts_with('/')
        || rel.contains('\0')
        || rel.as_bytes().get(1) == Some(&b':') && rel.as_bytes()[0].is_ascii_alphabetic()
        || cfg!(windows) && rel.contains(':')
        || rel.contains('\\')
        || rel.split('/').any(|part| part == "..")
    {
        return Err("Git source path escapes package root".into());
    }
    Ok(path)
}

fn make_snapshot_read_only(root: &Path) -> Result<(), String> {
    for entry in fs::read_dir(root).map_err(|e| format!("failed to inspect snapshot: {e}"))? {
        let entry = entry.map_err(|e| format!("failed to inspect snapshot entry: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            make_snapshot_read_only(&path)?;
        }
        let mut permissions = fs::metadata(&path)
            .map_err(|e| format!("failed to inspect '{}': {e}", path.display()))?
            .permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions)
            .map_err(|e| format!("failed to protect snapshot '{}': {e}", path.display()))?;
    }
    let mut permissions = fs::metadata(root)
        .map_err(|e| format!("failed to inspect snapshot: {e}"))?
        .permissions();
    permissions.set_readonly(true);
    fs::set_permissions(root, permissions)
        .map_err(|e| format!("failed to protect snapshot: {e}"))?;
    Ok(())
}

/// Fetches every ref of a local repository into a new repository at `checkout_dir`. Git reads the
/// source, because another Git process may add and remove files there at any time.
fn fetch_local_git_repo(
    local_repo: &Path,
    checkout_dir: &Path,
    dep_name: &str,
    reference: Option<&str>,
) -> Result<(), String> {
    // The remote HEAD, kept outside the names that the source's own refs use.
    const SOURCE_HEAD: &str = "refs/avocet/HEAD";

    if !local_repo.join(".git").is_dir() && !local_repo.join("HEAD").is_file() {
        return Err(format!(
            "local git dependency '{dep_name}' at '{}' is not a git repository",
            local_repo.display()
        ));
    }
    let run = |command: &mut Command, step: &str| {
        let out = command.output().map_err(|e| {
            format!("failed to invoke `git {step}` for local git dependency '{dep_name}': {e}")
        })?;
        if !out.status.success() {
            return Err(format!(
                "`git {step}` failed for local git dependency '{dep_name}' at '{}'; the repository must be readable, have a commit, and belong to the current user (Git diagnostics omitted to protect credentials)",
                local_repo.display()
            ));
        }
        Ok(())
    };
    let fetch = |refspecs: &[&str]| {
        run(
            git_command()
                .arg("-C")
                .arg(checkout_dir)
                // Background maintenance would still use the cache when it is next replaced.
                .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
                .args(["fetch", "--quiet", "--update-head-ok", "--update-shallow"])
                .arg("--no-recurse-submodules")
                .arg(local_repo)
                .args(refspecs),
            "fetch",
        )
    };

    run(
        git_command()
            .args(["init", "--quiet", "--template="])
            .arg(checkout_dir),
        "init",
    )?;
    fetch(&["+refs/*:refs/*", &format!("+HEAD:{SOURCE_HEAD}")])?;
    // A locked commit may no longer belong to any ref, for example after a forced branch update.
    if let Some(reference) = reference
        && !git_has_commit(checkout_dir, reference)
        && let Some(commit) = git_commit_id(local_repo, reference)
    {
        fetch(&[&commit])?;
    }
    run(
        git_command().arg("-C").arg(checkout_dir).args([
            "checkout",
            "--force",
            "--quiet",
            "--detach",
            SOURCE_HEAD,
        ]),
        "checkout",
    )
}

fn remove_dir_all_force(dir: &Path) {
    clear_readonly_recursive(dir);
    let _ = fs::remove_dir_all(dir);
}

fn clear_readonly_recursive(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            clear_readonly_recursive(&entry.path());
        }
    }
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

/// Hashes canonical Git tree/blob bytes and verifies materialized snapshot files against them.
fn compute_git_tree_checksum(
    repository: &Path,
    snapshot: &Path,
    commit: &str,
    verify_snapshot: bool,
) -> Result<String, String> {
    let tree = git_command()
        .arg("-C")
        .arg(repository)
        .args(["ls-tree", "-rz", "--full-tree", commit])
        .output()
        .map_err(|e| format!("failed to inspect Git source tree: {e}"))?;
    if !tree.status.success() {
        return Err(
            "failed to inspect Git source tree (Git diagnostics omitted to protect credentials)"
                .into(),
        );
    }
    let mut hasher = Sha256::new();
    hasher.update(b"AVOCET-GIT-SOURCE\0v2\0");
    let mut entries: Vec<(Vec<u8>, Vec<u8>, Vec<u8>)> = Vec::new();
    let mut expected_paths = BTreeSet::new();
    for record in tree.stdout.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let Some(tab) = record.iter().position(|b| *b == b'\t') else {
            return Err("malformed git ls-tree record".into());
        };
        let header =
            std::str::from_utf8(&record[..tab]).map_err(|_| "invalid Git tree metadata")?;
        let mut fields = header.split(' ');
        let mode = fields.next().unwrap_or("").as_bytes().to_vec();
        let kind = fields.next().unwrap_or("").as_bytes().to_vec();
        let oid = fields.next().unwrap_or("").as_bytes().to_vec();
        if kind == b"commit" {
            return Err("Git submodules are not supported".into());
        }
        if mode == b"120000" {
            return Err("Git source symlinks are not supported".into());
        }
        entries.push((record[tab + 1..].to_vec(), mode, oid));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (path, mode, oid) in entries {
        let object = git_command()
            .arg("-C")
            .arg(repository)
            .args(["cat-file", "blob"])
            .arg(String::from_utf8_lossy(&oid).as_ref())
            .output()
            .map_err(|e| format!("failed to read Git blob: {e}"))?;
        if !object.status.success() {
            return Err("failed to read Git blob".into());
        }
        if object
            .stdout
            .starts_with(b"version https://git-lfs.github.com/spec/v1\n")
        {
            return Err("Git LFS sources are not supported".into());
        }
        hash_source_entry(
            &mut hasher,
            &path,
            if mode == b"100755" { 1 } else { 0 },
            &object.stdout,
        );
        let rel =
            std::str::from_utf8(&path).map_err(|_| "non-UTF-8 Git paths are not supported")?;
        if rel.contains('\\') {
            return Err("Git source path uses a platform-ambiguous separator".into());
        }
        let rel_path = validate_git_source_relative_path(rel)?;
        if verify_snapshot {
            let materialized = snapshot.join(rel_path);
            expected_paths.insert(rel.to_string());
            let actual = fs::read(&materialized).map_err(|e| {
                format!(
                    "failed to verify immutable source snapshot '{}': {e}",
                    materialized.display()
                )
            })?;
            if actual != object.stdout {
                return Err(format!(
                    "SOURCE_INTEGRITY: snapshot file '{}' differs from locked Git blob",
                    materialized.display()
                ));
            }
        }
    }
    if verify_snapshot {
        let mut actual_paths = BTreeSet::new();
        collect_snapshot_paths(snapshot, snapshot, &mut actual_paths)?;
        if actual_paths != expected_paths {
            return Err(
                "SOURCE_INTEGRITY: immutable snapshot file set differs from Git tree".into(),
            );
        }
    }
    Ok(format!("sha256:{}", hasher.finalize_hex()))
}

fn collect_snapshot_paths(
    root: &Path,
    dir: &Path,
    paths: &mut BTreeSet<String>,
) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("failed to inspect source snapshot: {e}"))? {
        let entry = entry.map_err(|e| format!("failed to inspect source snapshot entry: {e}"))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|e| format!("failed to inspect source snapshot entry: {e}"))?;
        if kind.is_symlink() {
            return Err("SOURCE_INTEGRITY: immutable snapshot contains a symlink".into());
        }
        if kind.is_dir() {
            collect_snapshot_paths(root, &path, paths)?;
        } else if kind.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|_| "snapshot path escaped its root")?
                .to_str()
                .ok_or("non-UTF-8 snapshot paths are not supported")?
                .replace('\\', "/");
            paths.insert(rel);
        } else {
            return Err(
                "SOURCE_INTEGRITY: immutable snapshot contains an unsupported file type".into(),
            );
        }
    }
    Ok(())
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

/// Joins multi-line `[...]` and `{...}` TOML values into single logical lines.
fn logical_toml_lines(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut acc = String::new();
    let mut bracket_depth: i32 = 0;
    let mut brace_depth: i32 = 0;

    for raw in input.lines() {
        let cleaned = strip_toml_comment(raw).trim();
        if cleaned.is_empty() && bracket_depth == 0 && brace_depth == 0 {
            continue;
        }
        if !acc.is_empty() {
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
            out.push(std::mem::take(&mut acc));
        }
    }

    if !acc.is_empty() {
        out.push(acc);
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

fn parse_dep_value(raw: &str) -> Result<DependencySpec, String> {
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
        apply_dep_field(&mut spec, k, v)?;
    }
    Ok(spec)
}

fn apply_dep_field(spec: &mut DependencySpec, key: &str, val_raw: &str) -> Result<(), String> {
    let val = parse_toml_string(val_raw)?;
    match key {
        "version" => spec.version = Some(val),
        "path" => spec.path = Some(val),
        "git" => spec.git = Some(val),
        "branch" => spec.branch = Some(val),
        "tag" => spec.tag = Some(val),
        "rev" => spec.rev = Some(val),
        other => return Err(format!("unknown dependency key '{other}'")),
    }
    Ok(())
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

    fn git_fixture(repo: &Path) {
        fs::create_dir_all(repo).unwrap();
        let output = git_command()
            .args(["init", "--quiet", "--initial-branch=main"])
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(output.status.success(), "git init: {output:?}");
        for (key, value) in [("user.email", "ci@avocet.dev"), ("user.name", "Avocet CI")] {
            let output = git_command()
                .args(["-C"])
                .arg(repo)
                .args(["config", key, value])
                .output()
                .unwrap();
            assert!(output.status.success(), "git config: {output:?}");
        }
    }

    fn git_fixture_run(repo: &Path, args: &[&str]) -> String {
        let output = git_command()
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn legacy_git_workspace(
        root: &Path,
        reference_kind: &str,
        locked_rev: Option<&str>,
    ) -> (PathBuf, String) {
        let repo = root.join("repo");
        let app = root.join("app");
        git_fixture(&repo);
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(
            repo.join(MANIFEST_FILE),
            "[package]\nname = \"legacy_dep\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n",
        )
        .unwrap();
        fs::write(
            repo.join("src/lib.avo"),
            "pub fn value() -> i64 { return 7 }\n",
        )
        .unwrap();
        git_fixture_run(&repo, &["add", "."]);
        git_fixture_run(&repo, &["commit", "--quiet", "-m", "initial"]);
        let current_rev = git_fixture_run(&repo, &["rev-parse", "HEAD"]);
        if reference_kind != "branch" {
            git_fixture_run(&repo, &["tag", "v1"]);
        }

        fs::create_dir_all(app.join("src")).unwrap();
        let git_url = repo.to_string_lossy().replace('\\', "/");
        let reference = match reference_kind {
            "tag" => "tag = \"v1\"",
            "rev" => "rev = \"v1\"",
            _ => "branch = \"main\"",
        };
        fs::write(
            app.join(MANIFEST_FILE),
            format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\nlegacy_dep = {{ git = \"{git_url}\", {reference} }}\n"
            ),
        )
        .unwrap();
        fs::write(app.join("src/main.avo"), "fn main() {}\n").unwrap();
        let stable_url = sanitize_git_url(&git_url);
        let source_ref = if reference_kind == "branch" {
            "#main"
        } else {
            "#v1"
        };
        let revision_field = locked_rev
            .map(|rev| format!("rev = \"{rev}\"\n"))
            .unwrap_or_default();
        fs::write(
            app.join(LOCKFILE_NAME),
            format!(
                "lockfile_version = 1\n\n[[package]]\nname = \"legacy_dep\"\nversion = \"0.1.0\"\nsource = \"git:{stable_url}{source_ref}\"\n{revision_field}checksum = \"sha256:legacy\"\ndependencies = []\n"
            ),
        )
        .unwrap();
        (app.join(MANIFEST_FILE), current_rev)
    }

    #[test]
    fn lock_v1_recovers_exact_git_sha_and_migrates_without_update() {
        for (case, reference_kind) in [("branch", "branch"), ("tag", "tag"), ("rev", "rev")] {
            let root = std::env::temp_dir().join(format!(
                "avocet_lock_v1_recovered_{case}_{}_{}",
                std::process::id(),
                ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            let (manifest, original_rev) = legacy_git_workspace(&root, reference_kind, None);
            let repo = root.join("repo");
            let git_url = repo.to_string_lossy().replace('\\', "/");
            let stable_url = sanitize_git_url(&git_url);
            let source_ref = if reference_kind == "branch" {
                "#main"
            } else {
                "#v1"
            };
            fs::write(
                manifest.parent().unwrap().join(LOCKFILE_NAME),
                format!(
                    "lockfile_version = 1\n\n[[package]]\nname = \"legacy_dep\"\nversion = \"0.1.0\"\nsource = \"git:{stable_url}{source_ref}\"\nrev = \"{original_rev}\"\nchecksum = \"sha256:legacy\"\ndependencies = []\n"
                ),
            )
            .unwrap();

            let resolved = resolve_workspace(&manifest).unwrap();
            let dependency = resolved.package_by_name("legacy_dep").unwrap();
            assert!(
                matches!(&dependency.source, PackageSource::Git { rev, .. } if rev == &original_rev)
            );
            let migrated = Lockfile::parse(
                &fs::read_to_string(manifest.parent().unwrap().join(LOCKFILE_NAME)).unwrap(),
            )
            .unwrap();
            assert_eq!(migrated.lockfile_version, LOCKFILE_VERSION);
            assert_eq!(
                migrated
                    .packages
                    .iter()
                    .find(|pkg| pkg.name == "legacy_dep")
                    .and_then(|pkg| pkg.rev.as_deref()),
                Some(original_rev.as_str())
            );
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    fn lock_v1_unavailable_sha_has_distinct_mutable_and_fixed_recovery_guidance() {
        let missing_rev = "f".repeat(40);
        for (case, reference_kind, locked_rev, expected_marker, expected_recovery) in [
            (
                "mutable",
                "branch",
                Some(missing_rev.as_str()),
                missing_rev.as_str(),
                "avocet pkg update legacy_dep",
            ),
            (
                "fixed-tag",
                "tag",
                Some(missing_rev.as_str()),
                missing_rev.as_str(),
                "explicitly change the tag in Avocet.toml",
            ),
            (
                "fixed-rev",
                "rev",
                Some(missing_rev.as_str()),
                missing_rev.as_str(),
                "explicitly change the rev in Avocet.toml",
            ),
            (
                "missing-rev",
                "branch",
                None,
                "<missing from lock v1>",
                "avocet pkg update legacy_dep",
            ),
        ] {
            let root = std::env::temp_dir().join(format!(
                "avocet_lock_v1_{case}_{}_{}",
                std::process::id(),
                ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            let (manifest, current_rev) = legacy_git_workspace(&root, reference_kind, locked_rev);
            let lock_path = manifest.parent().unwrap().join(LOCKFILE_NAME);
            let lock_before = fs::read(&lock_path).unwrap();
            let error = resolve_workspace(&manifest).unwrap_err();
            assert!(error.contains("LOCK_V1_RECOVERY_REQUIRED"), "{error}");
            assert!(error.contains(expected_marker), "{error}");
            assert!(error.contains(expected_recovery), "{error}");
            assert!(
                !error.contains(&current_rev),
                "must not select current SHA: {error}"
            );
            assert_eq!(fs::read(&lock_path).unwrap(), lock_before);
            let _ = fs::remove_dir_all(root);
        }
    }

    #[test]
    fn lock_v1_mutable_missing_sha_is_recovered_only_by_explicit_update() {
        let root = std::env::temp_dir().join(format!(
            "avocet_lock_v1_update_{}_{}",
            std::process::id(),
            ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let (manifest, current_rev) = legacy_git_workspace(&root, "branch", None);
        let error = resolve_workspace(&manifest).unwrap_err();
        assert!(error.contains("LOCK_V1_RECOVERY_REQUIRED"), "{error}");

        let (resolved, changes) =
            update_dependencies(&manifest, &["legacy_dep".to_owned()], false).unwrap();
        assert!(changes.iter().any(|change| change.name == "legacy_dep"));
        assert!(matches!(
            &resolved.package_by_name("legacy_dep").unwrap().source,
            PackageSource::Git { rev, .. } if rev == &current_rev
        ));
        let migrated = Lockfile::parse(
            &fs::read_to_string(manifest.parent().unwrap().join(LOCKFILE_NAME)).unwrap(),
        )
        .unwrap();
        assert_eq!(migrated.lockfile_version, LOCKFILE_VERSION);
        assert_eq!(
            migrated
                .packages
                .iter()
                .find(|pkg| pkg.name == "legacy_dep")
                .and_then(|pkg| pkg.rev.as_deref()),
            Some(current_rev.as_str())
        );
        let _ = fs::remove_dir_all(root);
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
    fn git_config_environment_child() {
        if std::env::var_os("AVOCET_TEST_GIT_CONFIG_ENV").is_none() {
            return;
        }
        let output = git_command()
            .args(["config", "--get", "alias.codex-injected"])
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "Git config environment was inherited"
        );
    }

    #[cfg(unix)]
    #[test]
    fn git_stderr_redaction_child() {
        let Ok(root) = std::env::var("AVOCET_TEST_GIT_REDACTION_ROOT") else {
            return;
        };
        let error = checkout_git_dependency(
            Path::new(&root),
            "fixture",
            "https://example.test/repository.git",
            &DependencySpec::default(),
            false,
            false,
        )
        .unwrap_err();
        assert!(
            !error.contains("super-secret-token"),
            "Git stderr leaked: {error}"
        );
        assert!(error.contains("omitted to protect credentials"));
    }

    #[test]
    fn git_command_ignores_system_global_and_environment_config() {
        let root = std::env::temp_dir().join(format!("avocet_git_env_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let global = root.join("global.conf");
        let system = root.join("system.conf");
        fs::write(&global, b"[alias]\n\tcodex-injected = status\n").unwrap();
        fs::write(&system, b"[alias]\n\tcodex-injected = status\n").unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::git_config_environment_child",
                "--nocapture",
            ])
            .env("AVOCET_TEST_GIT_CONFIG_ENV", "1")
            .env("GIT_CONFIG_GLOBAL", &global)
            .env("GIT_CONFIG_SYSTEM", &system)
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "alias.codex-injected")
            .env("GIT_CONFIG_VALUE_0", "status")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        #[cfg(windows)]
        {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::git_config_environment_child",
                    "--nocapture",
                ])
                .env("AVOCET_TEST_GIT_CONFIG_ENV", "1")
                .env("Git_Config_Count", "1")
                .env("Git_Config_Key_0", "alias.codex-injected")
                .env("Git_Config_Value_0", "status")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "mixed-case Git environment was inherited");
        }
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn git_stderr_is_not_forwarded_to_diagnostics() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!("avocet_git_redact_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let fake_git = root.join("git");
        fs::write(
            &fake_git,
            "#!/bin/sh\necho 'fatal: https://super-secret-token@example.test' >&2\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(&fake_git, fs::Permissions::from_mode(0o755)).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::git_stderr_redaction_child",
                "--nocapture",
            ])
            .env("AVOCET_TEST_GIT_REDACTION_ROOT", &root)
            .env("PATH", &root)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let _ = fs::remove_dir_all(root);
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
    fn git_transport_validation_rejects_helpers_and_embedded_https_credentials() {
        assert!(validate_git_source("ext::sh -c echo unsafe").is_err());
        assert!(validate_git_source("file:///tmp/repo.git").is_err());
        assert!(validate_git_source("http://example.test/repo.git").is_err());
        assert!(validate_git_source("https://token@example.test/repo.git").is_err());
        assert!(validate_git_source("https://example.test/repo.git").is_ok());
        assert!(validate_git_source("ssh://git@example.test/repo.git").is_ok());
        assert_eq!(
            sanitize_git_url("ssh://git@example.test/repo.git"),
            "ssh://example.test/repo.git"
        );
        assert_eq!(
            sanitize_git_url("git@example.test:group/repo.git"),
            "example.test:group/repo.git"
        );
    }

    #[test]
    fn git_source_paths_reject_root_escape_forms() {
        for path in [
            "../outside.avo",
            "src/../../outside.avo",
            "/outside.avo",
            "\\outside.avo",
            "C:/outside.avo",
            "C:\\outside.avo",
            "C:outside.avo",
            "\\\\server\\share\\file.avo",
            "\\\\?\\C:\\outside.avo",
            "\\\\.\\C:\\outside.avo",
            "src/\0file.avo",
            "src\\..\\outside.avo",
        ] {
            let error = validate_git_source_relative_path(path).unwrap_err();
            assert!(error.contains("escapes package root"), "{path}: {error}");
        }
        assert_eq!(
            validate_git_source_relative_path("src/nested/lib.avo").unwrap(),
            Path::new("src/nested/lib.avo")
        );
        assert!(validate_git_source_relative_path("src/main.avo").is_ok());
        assert!(validate_git_source_relative_path("lib/numeric/math.avo").is_ok());
        #[cfg(windows)]
        for path in ["src/file:stream", "src/file::$DATA", "src/C:escape"] {
            assert!(validate_git_source_relative_path(path).is_err(), "{path}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn git_tree_alternate_data_stream_is_rejected_before_materialization_or_verification() {
        use std::process::Stdio;

        let root = std::env::temp_dir().join(format!("avocet_git_ads_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        git_fixture(&repo);
        fs::write(repo.join("blob"), b"stream content").unwrap();
        let blob = git_fixture_run(&repo, &["hash-object", "-w", "blob"]);
        let tree = |input: String| {
            let mut child = git_command()
                .arg("-C")
                .arg(&repo)
                .arg("mktree")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success(), "git mktree: {output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        let child_tree = tree(format!("100644 blob {blob}\tfile:stream\n"));
        let root_tree = tree(format!("040000 tree {child_tree}\tsrc\n"));
        let commit = git_fixture_run(&repo, &["commit-tree", &root_tree, "-m", "ADS fixture"]);
        let snapshot = root.join("snapshot");
        let error = materialize_git_snapshot(&repo, &commit, &snapshot).unwrap_err();
        assert!(error.contains("escapes package root"), "{error}");
        assert!(!snapshot.join("src/file").exists());
        let error = compute_git_tree_checksum(&repo, &snapshot, &commit, false).unwrap_err();
        assert!(error.contains("escapes package root"), "{error}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn git_materialization_rejects_lfs_and_submodule_objects() {
        let root =
            std::env::temp_dir().join(format!("avocet_git_unsupported_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let lfs_repo = root.join("lfs");
        git_fixture(&lfs_repo);
        fs::create_dir_all(lfs_repo.join("src")).unwrap();
        fs::write(
            lfs_repo.join("src/payload.bin"),
            b"version https://git-lfs.github.com/spec/v1\noid sha256:abcd\nsize 1\n",
        )
        .unwrap();
        git_fixture_run(&lfs_repo, &["add", "."]);
        git_fixture_run(&lfs_repo, &["commit", "--quiet", "-m", "LFS pointer"]);
        let lfs_rev = git_fixture_run(&lfs_repo, &["rev-parse", "HEAD"]);
        let lfs_error =
            materialize_git_snapshot(&lfs_repo, &lfs_rev, &root.join("lfs-stage")).unwrap_err();
        assert!(lfs_error.contains("Git LFS"));

        let parent_repo = root.join("parent");
        let nested_repo = root.join("nested");
        git_fixture(&nested_repo);
        fs::write(nested_repo.join("file"), b"nested\n").unwrap();
        git_fixture_run(&nested_repo, &["add", "."]);
        git_fixture_run(&nested_repo, &["commit", "--quiet", "-m", "nested"]);
        let nested_rev = git_fixture_run(&nested_repo, &["rev-parse", "HEAD"]);
        git_fixture(&parent_repo);
        git_fixture_run(
            &parent_repo,
            &["fetch", nested_repo.to_str().unwrap(), &nested_rev],
        );
        let cacheinfo = format!("160000,{nested_rev},nested-module");
        git_fixture_run(
            &parent_repo,
            &["update-index", "--add", "--cacheinfo", &cacheinfo],
        );
        git_fixture_run(&parent_repo, &["commit", "--quiet", "-m", "submodule"]);
        let parent_rev = git_fixture_run(&parent_repo, &["rev-parse", "HEAD"]);
        let submodule_error =
            materialize_git_snapshot(&parent_repo, &parent_rev, &root.join("parent-stage"))
                .unwrap_err();
        assert!(submodule_error.contains("submodules"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn git_materialization_rejects_symlinks() {
        let root = std::env::temp_dir().join(format!("avocet_git_symlink_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        git_fixture(&root);
        fs::write(root.join("target"), b"target").unwrap();
        let oid = git_fixture_run(&root, &["hash-object", "-w", "target"]);
        let entry = format!("120000,{oid},link");
        git_fixture_run(&root, &["update-index", "--add", "--cacheinfo", &entry]);
        git_fixture_run(&root, &["commit", "--quiet", "-m", "symlink"]);
        let rev = git_fixture_run(&root, &["rev-parse", "HEAD"]);
        let error = materialize_git_snapshot(&root, &rev, &root.join("stage")).unwrap_err();
        assert!(error.contains("symlinks"));
        let _ = fs::remove_dir_all(root);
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
        assert!(
            error.contains("failed to activate recovery journal"),
            "{error}"
        );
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
                    rev: None,
                    checksum: "sha256:abcd".to_string(),
                    declaration_fingerprint: "sha256:1111".to_string(),
                    dependencies: vec!["math".to_string()],
                },
                LockedPackage {
                    name: "math".to_string(),
                    version: "0.1.0".to_string(),
                    source: "git:https://example.com/math.git#v1.0".to_string(),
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

    /// Each kind of reference selects its commit, including a locked commit that no ref reaches.
    #[test]
    fn local_git_dependency_resolves_every_reference_through_git() {
        let root = std::env::temp_dir().join(format!("avocet_pkg_local_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        let workspace = root.join("workspace");
        fs::create_dir_all(&workspace).unwrap();
        git_fixture(&repo);
        let commit = |message: &str| {
            fs::write(repo.join("file.txt"), message).unwrap();
            git_fixture_run(&repo, &["add", "."]);
            git_fixture_run(&repo, &["commit", "--quiet", "-m", message]);
            git_fixture_run(&repo, &["rev-parse", "HEAD"])
        };
        let first = commit("first");
        git_fixture_run(&repo, &["tag", "v1"]);
        let side = commit("side");
        git_fixture_run(&repo, &["branch", "side"]);
        let unreachable = commit("unreachable");
        git_fixture_run(&repo, &["reset", "--quiet", "--hard", "v1"]);
        let head = commit("head");
        // Another Git process may remove such a file at any time, so it must not be copied.
        fs::write(repo.join(".git/objects/maintenance.lock"), "").unwrap();

        let url = repo.to_string_lossy().replace('\\', "/");
        let checkout = |branch: Option<&str>, tag: Option<&str>, rev: Option<&str>| {
            let spec = DependencySpec {
                git: Some(url.clone()),
                branch: branch.map(ToOwned::to_owned),
                tag: tag.map(ToOwned::to_owned),
                rev: rev.map(ToOwned::to_owned),
                ..Default::default()
            };
            checkout_git_dependency(&workspace, "dep", &url, &spec, false, true).map(|r| r.1)
        };
        assert_eq!(checkout(None, None, None).unwrap(), head);
        assert_eq!(checkout(Some("main"), None, None).unwrap(), head);
        assert_eq!(checkout(Some("side"), None, None).unwrap(), side);
        assert_eq!(checkout(None, Some("v1"), None).unwrap(), first);
        assert_eq!(checkout(None, None, Some(&side[..12])).unwrap(), side);
        for rev in [&unreachable[..], &unreachable[..12]] {
            assert_eq!(checkout(None, None, Some(rev)).unwrap(), unreachable);
        }
        assert!(checkout(None, None, Some(&"f".repeat(40))).is_err());
        // A branch follows the source, and a cached commit does not need the source's objects.
        git_fixture_run(&repo, &["branch", "--force", "side", "main"]);
        assert_eq!(checkout(Some("side"), None, None).unwrap(), head);
        fs::rename(repo.join(".git/objects"), root.join("objects")).unwrap();
        assert_eq!(checkout(None, None, Some(&first)).unwrap(), first);
        assert!(checkout(Some("main"), None, None).is_err());
        assert!(
            !workspace
                .join(".avocet/deps/repositories/dep/.git/objects/maintenance.lock")
                .exists()
        );
        let _ = fs::remove_dir_all(root);
    }

    /// A remote Git dependency is fetched only when its reference is missing from the checkout.
    #[test]
    fn remote_git_dependency_fetches_only_missing_references() {
        let root = std::env::temp_dir().join(format!("avocet_pkg_fetch_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        let workspace = root.join("workspace");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&workspace).unwrap();
        let git = |args: &[&str]| {
            let out = git_command()
                .arg("-C")
                .arg(&repo)
                .args(["-c", "user.name=Avocet", "-c", "user.email=ci@avocet.dev"])
                .args(args)
                .output()
                .expect("invoke git");
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let commit = |message: &str| {
            fs::write(repo.join("file.txt"), message).unwrap();
            git(&["add", "."]);
            git(&["commit", "--quiet", "-m", message]);
            git(&["rev-parse", "HEAD"])
        };
        git(&["init", "--quiet"]);
        let first = commit("first");
        git(&["tag", "v1"]);
        // A `file://` URL is not a directory path, so it takes the remote clone/fetch path.
        let url = format!("file://{}", repo.to_string_lossy().replace('\\', "/"));
        let spec = |tag: Option<&str>| DependencySpec {
            git: Some(url.clone()),
            tag: tag.map(ToOwned::to_owned),
            ..Default::default()
        };
        let checkout = |tag| {
            checkout_git_dependency(&workspace, "dep", &url, &spec(tag), false, true)
                .unwrap()
                .1
        };

        assert_eq!(checkout(Some("v1")), first);
        // A tag made after the clone is missing from the checkout, so it is fetched.
        let second = commit("second");
        git(&["tag", "v2"]);
        assert_eq!(checkout(Some("v2")), second);
        // Present references and dependencies without one do not fetch: the checkout's
        // remote-tracking refs keep the old commit.
        commit("third");
        assert_eq!(checkout(Some("v1")), first);
        assert_eq!(checkout(None), first);
        let dep = workspace.join(".avocet/deps/repositories/dep");
        assert!(dep.join(".git").exists(), "expected repository at {dep:?}");
        assert!(
            workspace
                .join(".avocet/deps/snapshots/dep")
                .join(&first[..12])
                .is_dir()
        );
        assert!(
            workspace
                .join(".avocet/deps/snapshots/dep")
                .join(&second[..12])
                .is_dir()
        );
        let tracked = git_command()
            .arg("-C")
            .arg(&dep)
            .args(["for-each-ref", "--format=%(objectname)", "refs/remotes"])
            .output()
            .unwrap();
        let tracked = String::from_utf8_lossy(&tracked.stdout);
        assert!(
            tracked.lines().any(|rev| rev == second) && tracked.lines().all(|rev| rev == second),
            "{tracked}"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn repository_and_snapshot_paths_use_package_name_and_short_commit_sha() {
        let root = PathBuf::from("/workspace");
        let rev = "275727ce091ffc4fb6e852bd9b4d37051b8011a7";
        assert_eq!(
            repository_path(&root, "terminal"),
            root.join(".avocet/deps/repositories/terminal")
        );
        assert_eq!(
            snapshot_path(&root, "terminal", rev),
            root.join(".avocet/deps/snapshots/terminal/275727ce091f")
        );
        assert!(validate_cache_package_name("terminal").is_ok());
        assert!(validate_cache_package_name("../escape").is_err());
        assert!(validate_cache_package_name("a/b").is_err());
    }

    fn init_git_dep_fixture(repo: &Path, name: &str, body: &str) -> String {
        git_fixture(repo);
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(
            repo.join(MANIFEST_FILE),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n"),
        )
        .unwrap();
        fs::write(repo.join("src/lib.avo"), body).unwrap();
        git_fixture_run(repo, &["add", "."]);
        git_fixture_run(repo, &["commit", "--quiet", "-m", "initial"]);
        git_fixture_run(repo, &["rev-parse", "HEAD"])
    }

    #[test]
    fn offline_git_lock_checksum_preserves_lock_without_marking_checksum_verified() {
        let root = std::env::temp_dir().join(format!(
            "avocet_offline_checksum_carry_{}_{}",
            std::process::id(),
            ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        remove_dir_all_force(&root);
        let repo = root.join("repo");
        let app = root.join("app");
        let rev = init_git_dep_fixture(&repo, "dep", "pub fn value() -> i64 { return 1 }\n");
        let git_url = repo.to_string_lossy().replace('\\', "/");

        fs::create_dir_all(app.join("src")).unwrap();
        let manifest = app.join(MANIFEST_FILE);
        fs::write(
            &manifest,
            format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\ndep = {{ git = \"{git_url}\", branch = \"main\" }}\n"
            ),
        )
        .unwrap();
        fs::write(
            app.join("src/main.avo"),
            "use dep\nfn main() { println(dep.value()) }\n",
        )
        .unwrap();

        let online = resolve_workspace(&manifest).unwrap();
        let online_dep = online.package_by_name("dep").unwrap();
        assert!(is_valid_sha256_digest(&online_dep.checksum));
        assert!(online_dep.locked_checksum.is_none());
        let expected_checksum = online_dep.checksum.clone();
        let lock_path = app.join(LOCKFILE_NAME);
        let lock_bytes = fs::read(&lock_path).unwrap();

        for (locked, offline) in [(true, true), (false, true)] {
            let resolved = resolve_workspace_with_policy(&manifest, locked, offline).unwrap();
            let dep = resolved.package_by_name("dep").unwrap();
            assert!(
                dep.checksum.is_empty(),
                "carried-over checksum must not be exposed as a verified content checksum"
            );
            assert_eq!(
                dep.locked_checksum.as_deref(),
                Some(expected_checksum.as_str())
            );
            assert!(matches!(&dep.source, PackageSource::Git { rev: got, .. } if got == &rev));
            let lock = resolved.to_lockfile();
            let locked_dep = lock.packages.iter().find(|p| p.name == "dep").unwrap();
            assert_eq!(locked_dep.checksum, expected_checksum);
            assert_eq!(fs::read(&lock_path).unwrap(), lock_bytes);
        }

        // Editor offline resolution stays unchanged and does not carry over checksums.
        let editor = resolve_workspace_offline(&manifest).unwrap();
        let editor_dep = editor.package_by_name("dep").unwrap();
        assert!(editor_dep.checksum.is_empty());
        assert!(editor_dep.locked_checksum.is_none());
        assert_eq!(fs::read(&lock_path).unwrap(), lock_bytes);

        remove_dir_all_force(&root);
    }

    #[test]
    fn offline_git_lock_checksum_rejects_empty_and_mismatched_entries_without_writing() {
        let root = std::env::temp_dir().join(format!(
            "avocet_offline_checksum_reject_{}_{}",
            std::process::id(),
            ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        remove_dir_all_force(&root);
        let repo = root.join("repo");
        let app = root.join("app");
        let rev = init_git_dep_fixture(&repo, "dep", "pub fn value() -> i64 { return 1 }\n");
        let git_url = repo.to_string_lossy().replace('\\', "/");

        fs::create_dir_all(app.join("src")).unwrap();
        let manifest = app.join(MANIFEST_FILE);
        let base_manifest = format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\ndep = {{ git = \"{git_url}\", branch = \"main\" }}\n"
        );
        fs::write(&manifest, &base_manifest).unwrap();
        fs::write(
            app.join("src/main.avo"),
            "use dep\nfn main() { println(dep.value()) }\n",
        )
        .unwrap();

        let online = resolve_workspace(&manifest).unwrap();
        let expected_checksum = online.package_by_name("dep").unwrap().checksum.clone();
        let lock_path = app.join(LOCKFILE_NAME);
        let good_lock_bytes = fs::read(&lock_path).unwrap();

        // 1. Existing lockfile with empty or malformed Git checksum fails offline/frozen and
        // never writes a blank checksum; online resolution recovers it while preserving SHA.
        for bad_checksum in ["", "sha256:not-valid"] {
            let mut damaged =
                Lockfile::parse(std::str::from_utf8(&good_lock_bytes).unwrap()).unwrap();
            damaged
                .packages
                .iter_mut()
                .find(|p| p.name == "dep")
                .unwrap()
                .checksum = bad_checksum.to_owned();
            let damaged_bytes = damaged.to_toml_string().into_bytes();
            fs::write(&lock_path, &damaged_bytes).unwrap();

            for (locked, offline) in [(false, true), (true, true), (true, false)] {
                let err = resolve_workspace_with_policy(&manifest, locked, offline).unwrap_err();
                assert!(
                    err.contains("LOCK_OUT_OF_DATE"),
                    "bad='{bad_checksum}' locked={locked} offline={offline}: {err}"
                );
                assert_eq!(fs::read(&lock_path).unwrap(), damaged_bytes);
            }

            let recovered = resolve_workspace(&manifest).unwrap();
            let recovered_dep = recovered.package_by_name("dep").unwrap();
            assert_eq!(recovered_dep.checksum, expected_checksum);
            assert!(
                matches!(&recovered_dep.source, PackageSource::Git { rev: got, .. } if got == &rev)
            );
            assert_eq!(fs::read(&lock_path).unwrap(), good_lock_bytes);
        }

        // 2. Changing the Git source in Avocet.toml: --frozen fails with LOCK_OUT_OF_DATE,
        // --offline fails with SOURCE_UNAVAILABLE, and neither writes Avocet.lock.
        let changed_source = base_manifest.replace("branch = \"main\"", "branch = \"other\"");
        fs::write(&manifest, &changed_source).unwrap();
        let frozen_err = resolve_workspace_with_policy(&manifest, true, true).unwrap_err();
        assert!(frozen_err.contains("LOCK_OUT_OF_DATE"), "{frozen_err}");
        assert_eq!(fs::read(&lock_path).unwrap(), good_lock_bytes);
        let offline_err = resolve_workspace_with_policy(&manifest, false, true).unwrap_err();
        assert!(offline_err.contains("SOURCE_UNAVAILABLE"), "{offline_err}");
        assert_eq!(fs::read(&lock_path).unwrap(), good_lock_bytes);

        // 3. Changing the root package version: --frozen fails with LOCK_OUT_OF_DATE without
        // writing; --offline updates app's entry while keeping dep's carried-over checksum.
        let bumped_manifest = base_manifest.replace("version = \"0.1.0\"", "version = \"0.2.0\"");
        fs::write(&manifest, &bumped_manifest).unwrap();
        let frozen_bump = resolve_workspace_with_policy(&manifest, true, true).unwrap_err();
        assert!(frozen_bump.contains("LOCK_OUT_OF_DATE"), "{frozen_bump}");
        assert_eq!(fs::read(&lock_path).unwrap(), good_lock_bytes);

        let offline_bump = resolve_workspace_with_policy(&manifest, false, true).unwrap();
        assert!(
            offline_bump
                .package_by_name("dep")
                .unwrap()
                .checksum
                .is_empty()
        );
        let bumped_lock = Lockfile::parse(&fs::read_to_string(&lock_path).unwrap()).unwrap();
        assert_eq!(
            bumped_lock
                .packages
                .iter()
                .find(|p| p.name == "app")
                .unwrap()
                .version,
            "0.2.0"
        );
        assert_eq!(
            bumped_lock
                .packages
                .iter()
                .find(|p| p.name == "dep")
                .unwrap()
                .checksum,
            expected_checksum
        );

        // Restore manifest and lockfile for remaining checks.
        fs::write(&manifest, &base_manifest).unwrap();
        fs::write(&lock_path, &good_lock_bytes).unwrap();

        // 4. Editing the snapshot's Avocet.toml changes dep's declaration_fingerprint, so the
        // checksum is not carried over and both --offline and --frozen fail with LOCK_OUT_OF_DATE.
        let snap = snapshot_path(&app, "dep", &rev);
        clear_readonly_recursive(&snap);
        let snap_manifest = snap.join(MANIFEST_FILE);
        let original_snap_manifest = fs::read(&snap_manifest).unwrap();
        fs::write(
            &snap_manifest,
            "[package]\nname = \"dep\"\nversion = \"0.9.0\"\nentry = \"src/lib.avo\"\n",
        )
        .unwrap();
        for locked in [false, true] {
            let err = resolve_workspace_with_policy(&manifest, locked, true).unwrap_err();
            assert!(err.contains("LOCK_OUT_OF_DATE"), "locked={locked}: {err}");
            assert_eq!(fs::read(&lock_path).unwrap(), good_lock_bytes);
        }
        fs::write(&snap_manifest, &original_snap_manifest).unwrap();

        // 5. Missing Avocet.lock fails --frozen with LOCK_OUT_OF_DATE and does not create one.
        fs::remove_file(&lock_path).unwrap();
        let missing_err = resolve_workspace_with_policy(&manifest, true, true).unwrap_err();
        assert!(missing_err.contains("LOCK_OUT_OF_DATE"), "{missing_err}");
        assert!(!lock_path.exists());

        remove_dir_all_force(&root);
    }

    #[test]
    fn offline_git_lock_checksum_workspace_and_lock_v1_migration() {
        // Part A: Multi-package workspace with a shared Git dependency.
        let ws_root = std::env::temp_dir().join(format!(
            "avocet_offline_checksum_ws_{}_{}",
            std::process::id(),
            ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        remove_dir_all_force(&ws_root);
        let repo = ws_root.join("repo");
        let ws = ws_root.join("ws");
        let _rev = init_git_dep_fixture(&repo, "dep", "pub fn value() -> i64 { return 7 }\n");
        let git_url = repo.to_string_lossy().replace('\\', "/");

        fs::create_dir_all(ws.join("packages/lib/src")).unwrap();
        fs::create_dir_all(ws.join("packages/app/src")).unwrap();
        let root_manifest = ws.join(MANIFEST_FILE);
        fs::write(
            &root_manifest,
            "[workspace]\nmembers = [\"packages/lib\", \"packages/app\"]\ndefault-member = \"packages/app\"\n",
        )
        .unwrap();
        fs::write(
            ws.join("packages/lib/Avocet.toml"),
            format!(
                "[package]\nname = \"lib\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n\n[dependencies]\ndep = {{ git = \"{git_url}\", branch = \"main\" }}\n"
            ),
        )
        .unwrap();
        fs::write(
            ws.join("packages/lib/src/lib.avo"),
            "use dep\npub fn doubled() -> i64 { return dep.value() * 2 }\n",
        )
        .unwrap();
        let app_manifest = ws.join("packages/app/Avocet.toml");
        fs::write(
            &app_manifest,
            format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\nlib = {{ path = \"../lib\" }}\ndep = {{ git = \"{git_url}\", branch = \"main\" }}\n"
            ),
        )
        .unwrap();
        fs::write(
            ws.join("packages/app/src/main.avo"),
            "use lib\nuse dep\nfn main() { println(lib.doubled() + dep.value()) }\n",
        )
        .unwrap();

        let online = resolve_workspace(&root_manifest).unwrap();
        let expected_checksum = online.package_by_name("dep").unwrap().checksum.clone();
        assert!(is_valid_sha256_digest(&expected_checksum));
        let ws_lock = ws.join(LOCKFILE_NAME);
        let ws_lock_bytes = fs::read(&ws_lock).unwrap();

        for (locked, offline) in [(true, false), (true, true), (false, true)] {
            let resolved = resolve_workspace_with_policy(&root_manifest, locked, offline).unwrap();
            let dep = resolved.package_by_name("dep").unwrap();
            if offline {
                assert!(dep.checksum.is_empty());
                assert_eq!(
                    dep.locked_checksum.as_deref(),
                    Some(expected_checksum.as_str())
                );
            } else {
                assert_eq!(dep.checksum, expected_checksum);
            }
            assert_eq!(fs::read(&ws_lock).unwrap(), ws_lock_bytes);
        }

        // Changing a member manifest rejects --frozen without modifying workspace Avocet.lock.
        let original_app_manifest = fs::read_to_string(&app_manifest).unwrap();
        fs::write(
            &app_manifest,
            original_app_manifest.replace("version = \"0.1.0\"", "version = \"0.2.0\""),
        )
        .unwrap();
        let ws_frozen_err = resolve_workspace_with_policy(&root_manifest, true, true).unwrap_err();
        assert!(
            ws_frozen_err.contains("LOCK_OUT_OF_DATE"),
            "{ws_frozen_err}"
        );
        assert_eq!(fs::read(&ws_lock).unwrap(), ws_lock_bytes);
        remove_dir_all_force(&ws_root);

        // Part B: Lock v1 must not silently carry over a v1 checksum offline; after online
        // migration to v2, offline and frozen succeed and keep the v2 lockfile byte-identical.
        let v1_root = std::env::temp_dir().join(format!(
            "avocet_offline_checksum_v1_{}_{}",
            std::process::id(),
            ATOMIC_FILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        remove_dir_all_force(&v1_root);
        fs::create_dir_all(&v1_root).unwrap();
        let (v1_manifest, original_rev) = legacy_git_workspace(&v1_root, "branch", None);
        let v1_repo = v1_root.join("repo");
        let v1_url = sanitize_git_url(&v1_repo.to_string_lossy().replace('\\', "/"));
        let v1_lock_path = v1_manifest.parent().unwrap().join(LOCKFILE_NAME);
        let v1_lock_text = format!(
            "lockfile_version = 1\n\n[[package]]\nname = \"legacy_dep\"\nversion = \"0.1.0\"\nsource = \"git:{v1_url}#main\"\nrev = \"{original_rev}\"\nchecksum = \"sha256:legacy\"\ndependencies = []\n"
        );
        fs::write(&v1_lock_path, &v1_lock_text).unwrap();
        let v1_lock_bytes = fs::read(&v1_lock_path).unwrap();

        for locked in [false, true] {
            let err = resolve_workspace_with_policy(&v1_manifest, locked, true).unwrap_err();
            assert!(
                err.contains("LOCK_OUT_OF_DATE"),
                "v1 locked={locked}: {err}"
            );
            assert_eq!(fs::read(&v1_lock_path).unwrap(), v1_lock_bytes);
        }

        let migrated = resolve_workspace(&v1_manifest).unwrap();
        let migrated_dep = migrated.package_by_name("legacy_dep").unwrap();
        assert!(is_valid_sha256_digest(&migrated_dep.checksum));
        assert!(
            matches!(&migrated_dep.source, PackageSource::Git { rev: got, .. } if got == &original_rev)
        );
        let v2_lock_bytes = fs::read(&v1_lock_path).unwrap();
        let parsed_v2 = Lockfile::parse(std::str::from_utf8(&v2_lock_bytes).unwrap()).unwrap();
        assert_eq!(parsed_v2.lockfile_version, LOCKFILE_VERSION);

        for (locked, offline) in [(true, true), (false, true), (true, false)] {
            resolve_workspace_with_policy(&v1_manifest, locked, offline).unwrap();
            assert_eq!(fs::read(&v1_lock_path).unwrap(), v2_lock_bytes);
        }

        remove_dir_all_force(&v1_root);
    }
}
