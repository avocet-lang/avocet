mod docgen;
mod native_build;
mod profile;
mod siblings;
mod test_isolation;
mod workspace_modules;

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicU64, Ordering};

use avocet_codegen_cranelift::{BuildArtifactKind, BuildOptions};
use avocet_diag::{AiJsonReport, ReportStatus, SourceFile};
use avocet_pkg as pkg;
use clap::{Parser, Subcommand, ValueEnum};

static RUN_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Parser, Debug)]
#[command(
    name = "avocet",
    version,
    about = "Avocet (.avo) compiler and AI-Native toolchain"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
    /// Fail if dependency resolution would change Avocet.lock.
    #[arg(long, global = true)]
    locked: bool,
    /// Do not access the network while resolving dependencies.
    #[arg(long, global = true)]
    offline: bool,
    /// Equivalent to `--locked --offline`.
    #[arg(long, global = true)]
    frozen: bool,
    /// C include directory for `use c "header.h"` (repeatable; also `AVOCET_C_INCLUDE_PATH`).
    #[arg(short = 'I', long = "include-dir", global = true, value_name = "DIR")]
    include_dirs: Vec<PathBuf>,
    /// Native library to link for `use c` imports, replacing the header-derived defaults
    /// (`sqlite3.h` → `sqlite3`); repeatable.
    #[arg(short = 'l', long = "link", global = true, value_name = "LIB")]
    link: Vec<String>,
    /// Native library search directory for `use c` imports (repeatable).
    #[arg(short = 'L', long = "lib-dir", global = true, value_name = "DIR")]
    lib_dirs: Vec<PathBuf>,
}

/// RFC-0004 C FFI settings shared by `check` / `test` / `build` / `run` (Week 42).
#[derive(Debug, Default)]
struct FfiCliConfig {
    include_dirs: Vec<PathBuf>,
    link: avocet_codegen_cranelift::FfiLinkOptions,
}

static FFI_CONFIG: std::sync::OnceLock<FfiCliConfig> = std::sync::OnceLock::new();
static PACKAGE_RESOLUTION_MODE: std::sync::OnceLock<(bool, bool)> = std::sync::OnceLock::new();

fn package_resolution_mode() -> (bool, bool) {
    PACKAGE_RESOLUTION_MODE.get().copied().unwrap_or_default()
}

fn resolve_workspace_cli(manifest: &Path) -> Result<pkg::ResolvedWorkspace, String> {
    let (locked, offline) = package_resolution_mode();
    let workspace = pkg::resolve_workspace_with_policy(manifest, locked, offline)?;
    print_package_warnings(&workspace);
    Ok(workspace)
}

fn print_package_warnings(workspace: &pkg::ResolvedWorkspace) {
    for warning in &workspace.warnings {
        eprintln!("warning: {warning}");
    }
}

/// One line of `pkg update` output, such as `Updated terminal v0.1.3 -> v0.1.4`.
fn describe_package_update(change: &pkg::PackageUpdate, dry_run: bool) -> String {
    let name = &change.name;
    let label = |done: &'static str, planned: &'static str| if dry_run { planned } else { done };
    // A path package has neither a tag nor a commit.
    let release = |tag: &Option<String>, rev: &Option<String>| -> Option<String> {
        tag.clone()
            .or_else(|| rev.as_deref().map(|rev| short_rev(rev).to_owned()))
    };
    let old = release(&change.old_tag, &change.old_rev);
    let new = release(&change.new_tag, &change.new_rev);
    match (old, new) {
        (Some(old), Some(new)) if old == new => {
            format!("{} {name} {new}", label("Updated", "Would update"))
        }
        (Some(old), Some(new)) => {
            format!("{} {name} {old} -> {new}", label("Updated", "Would update"))
        }
        (None, Some(new)) => format!("{} {name} {new}", label("Added", "Would add")),
        (Some(old), None) => format!("{} {name} {old}", label("Removed", "Would remove")),
        (None, None) => format!("{} {name}", label("Updated", "Would update")),
    }
}

fn short_rev(rev: &str) -> &str {
    &rev[..rev.len().min(12)]
}

fn ffi_config() -> &'static FfiCliConfig {
    FFI_CONFIG.get_or_init(FfiCliConfig::default)
}

/// The `[native]` settings of the workspace being compiled (Week 90, NAT-2): set by
/// `compile_workspace_to_mir`, empty for a single file.
static NATIVE_PLAN: std::sync::Mutex<Option<pkg::NativePlan>> = std::sync::Mutex::new(None);

/// Keeps other processes from replacing the libraries of `NATIVE_PLAN` that were built from C
/// sources. A test run holds it to its end, `build` and `run` until they have copied them.
static NATIVE_LOCK: std::sync::Mutex<Option<pkg::FileLock>> = std::sync::Mutex::new(None);

/// What a command does with `[[native.build]]` items (RFC-0029).
enum NativeBuilds {
    /// Checks the declarations and runs no compiler: `check` and `build --emit-obj`.
    CheckOnly,
    /// Builds the libraries, or reuses them.
    Build { release: bool },
    /// The command has already done one of the above.
    Done(pkg::NativePlan),
}

/// The native settings of `workspace` for the target of this command, with the libraries of its
/// `[[native.build]]` items when `builds` asks for them. WASM has no native settings.
fn resolve_native_plan(
    workspace: &pkg::ResolvedWorkspace,
    builds: NativeBuilds,
) -> Result<pkg::NativePlan, String> {
    let target = BUILD_TARGET.get().map(String::as_str);
    if is_wasm_target(target) {
        return Ok(pkg::NativePlan::default());
    }
    if let NativeBuilds::Done(plan) = builds {
        return Ok(plan);
    }
    let cross = parse_native_target_triple(target)?;
    let os = cross
        .as_deref()
        .map_or_else(pkg::TargetOs::host, pkg::TargetOs::from_triple);
    let mut plan = workspace.native_plan(os)?;
    let units = workspace.native_builds(os)?;
    if let NativeBuilds::Build { release } = builds
        && !units.is_empty()
    {
        native_build::check_target(&units, cross.as_deref())?;
        let notes = if REPORT_ON_STDERR.load(Ordering::Relaxed) {
            native_build::Notes::Quiet
        } else if VERBOSE.load(Ordering::Relaxed) {
            native_build::Notes::Verbose
        } else {
            native_build::Notes::Messages
        };
        let built = profile::stage("native build", || {
            native_build::build_native_libraries(&workspace.root_dir, &units, release, notes)
        })?;
        plan.built = built.libraries;
        if let Ok(mut lock) = NATIVE_LOCK.lock() {
            *lock = built.lock;
        }
    }
    Ok(plan)
}

/// `build --target`, which picks the `[native]` platform table.
static BUILD_TARGET: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// `build`/`run --verbose`: list every function a Release build leaves to Cranelift and print
/// the time of each build stage.
static VERBOSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// `run --error-format ai-json`, whose report is the first line of standard error.
static REPORT_ON_STDERR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// `build --verbose` with human output: the only output that has the `MLIR->LLVM` summary line,
/// and so the only one that needs the MLIR analysis behind it.
static ANALYSIS_SUMMARY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// `build`/`run --allow-cranelift-fallback`: permit a host Release executable build to fall back
/// to Cranelift (partially or wholly) with a warning instead of failing closed (ADR-0026).
static ALLOW_CRANELIFT_FALLBACK: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn native_plan() -> pkg::NativePlan {
    NATIVE_PLAN
        .lock()
        .map(|plan| plan.clone().unwrap_or_default())
        .unwrap_or_default()
}

/// Appends `cli` to `manifest`, dropping manifest entries the command line repeats: the
/// command line's position wins.
fn merge_with_cli<T: Clone + PartialEq>(manifest: Vec<T>, cli: &[T]) -> Vec<T> {
    let mut out: Vec<T> = manifest.into_iter().filter(|m| !cli.contains(m)).collect();
    out.extend(cli.iter().cloned());
    out
}

/// `use c` header search directories: the manifests' `include-dirs`, then `-I`.
fn ffi_include_dirs() -> Vec<PathBuf> {
    let manifest = native_plan()
        .include_dirs
        .into_iter()
        .map(|d| d.value)
        .collect();
    merge_with_cli(manifest, &ffi_config().include_dirs)
}

/// HIR lowering of a program in one file, with the `-I` C include directories applied.
fn lower_hir(source: &SourceFile, program: &avocet_parser::Program) -> avocet_hir::HirResult {
    let mut hir = avocet_hir::lower_and_check_with_c_target(
        source,
        program,
        &ffi_include_dirs(),
        BUILD_TARGET.get().map(String::as_str),
    );
    let entry = avocet_hir::entry_point_diagnostic(source, &hir.program);
    hir.diagnostics.extend(entry);
    hir
}

pub(crate) fn c_target_triple() -> Option<String> {
    BUILD_TARGET.get().cloned()
}

/// The link settings: the manifests' `[native]` tables followed by `-l` and `-L`.
fn ffi_link_options() -> avocet_codegen_cranelift::FfiLinkOptions {
    let cli = &ffi_config().link;
    let plan = native_plan();
    let manifest_libs: Vec<String> = plan.libs.iter().map(|l| l.value.clone()).collect();
    let manifest_dirs = plan.lib_dirs.iter().map(|d| d.value.clone()).collect();
    let libs = cli
        .libs
        .as_ref()
        .map(|cli_libs| merge_with_cli(manifest_libs.clone(), cli_libs));
    avocet_codegen_cranelift::FfiLinkOptions {
        extra_libs: if libs.is_some() {
            Vec::new()
        } else {
            manifest_libs
        },
        libs,
        lib_dirs: merge_with_cli(manifest_dirs, &cli.lib_dirs),
        runtime_dirs: plan.runtime_dirs(),
        runtime_files: plan.runtime_files.iter().map(|f| f.value.clone()).collect(),
        built: plan
            .built
            .iter()
            .map(|lib| avocet_codegen_cranelift::NativeLibraryFiles {
                name: lib.name.clone(),
                link_path: lib.link_path.clone(),
                runtime_path: lib.runtime_path.clone(),
            })
            .collect(),
    }
}

/// Lets a program started by `run` find the workspace's native libraries (NAT-3).
fn add_native_search_path(cmd: &mut Command) {
    let opts = ffi_link_options();
    let mut dirs: Vec<PathBuf> = Vec::new();
    let built = opts
        .built
        .iter()
        .filter_map(|lib| lib.runtime_path.parent());
    let declared = opts.lib_dirs.iter().chain(&opts.runtime_dirs);
    for dir in built.chain(declared.map(PathBuf::as_path)) {
        if !dirs.iter().any(|d| d == dir) {
            dirs.push(dir.to_path_buf());
        }
    }
    if dirs.is_empty() {
        return;
    }
    let var = if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    if let Some(old) = std::env::var_os(var) {
        dirs.extend(std::env::split_paths(&old));
    }
    if let Ok(joined) = std::env::join_paths(dirs) {
        cmd.env(var, joined);
    }
}

/// Copies the `[native] runtime-files` and the libraries built from C sources next to a built
/// executable (NAT-3). The program then uses those copies, so other processes may replace the
/// built libraries.
fn copy_runtime_files(output: &Path) -> Result<(), String> {
    let dir = output.parent().unwrap_or(Path::new("."));
    let plan = native_plan();
    let declared = plan.runtime_files.iter().map(|f| (&f.value, &f.package));
    let built = plan.built.iter().map(|l| (&l.runtime_path, &l.package));
    for (file, package) in declared.chain(built) {
        let Some(name) = file.file_name() else {
            continue;
        };
        let dest = dir.join(name);
        if dest == *file || fs::read(&dest).ok() == fs::read(file).ok() {
            continue;
        }
        // A running program may use the old file, so it is replaced and never written to.
        let temp = dir.join(format!(
            ".{}-{}",
            std::process::id(),
            name.to_string_lossy()
        ));
        let copied = fs::copy(file, &temp).and_then(|_| fs::rename(&temp, &dest));
        copied.map_err(|err| {
            let _ = fs::remove_file(&temp);
            format!(
                "cannot copy runtime file '{}' of package '{package}' to '{}': {err}",
                file.display(),
                dest.display()
            )
        })?;
    }
    if let Ok(mut plan) = NATIVE_PLAN.lock() {
        for lib in plan.iter_mut().flat_map(|plan| &mut plan.built) {
            if let Some(name) = lib.runtime_path.file_name() {
                lib.runtime_path = dir.join(name);
            }
        }
    }
    if let Ok(mut lock) = NATIVE_LOCK.lock() {
        *lock = None;
    }
    Ok(())
}

/// The summary lines naming the libraries built from C sources. A library package prints them
/// because nothing is copied beside its archive.
fn built_library_lines(artifact_kind: BuildArtifactKind) -> Vec<SummaryLine> {
    if artifact_kind != BuildArtifactKind::StaticLibrary {
        return Vec::new();
    }
    let line = |lib: &pkg::BuiltLibrary| {
        let path = lib.runtime_path.display();
        ("native", format!("{} ({}): {path}", lib.name, lib.package))
    };
    native_plan().built.iter().map(line).collect()
}

/// After a failed link or load, names the native libraries and where they came from (NAT-4).
fn native_failure_note() {
    let opts = ffi_link_options();
    let plan = native_plan();
    if plan.libs.is_empty()
        && plan.built.is_empty()
        && opts.libs.is_none()
        && opts.lib_dirs.is_empty()
    {
        return;
    }
    let cli_libs = ffi_config().link.libs.as_deref().unwrap_or_default();
    let mut libs: Vec<String> = plan
        .built
        .iter()
        .map(|l| format!("{} ({}, built from source)", l.name, l.package))
        .collect();
    libs.extend(
        plan.libs
            .iter()
            .filter(|l| !cli_libs.contains(&l.value))
            .map(|l| format!("{} ({})", l.value, l.package)),
    );
    libs.extend(cli_libs.iter().map(|l| format!("{l} (--link)")));
    let dirs: Vec<String> = opts
        .lib_dirs
        .iter()
        .map(|d| d.display().to_string())
        .collect();
    eprintln!(
        "note: native libraries: {}; library directories: {}",
        if libs.is_empty() {
            "(header defaults)".to_string()
        } else {
            libs.join(", ")
        },
        if dirs.is_empty() {
            "(none)".to_string()
        } else {
            dirs.join(", ")
        }
    );
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum ErrorFormat {
    Human,
    #[value(name = "ai-json")]
    AiJson,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum McpTransport {
    Stdio,
    Http,
}

#[derive(Subcommand, Debug)]
enum PkgCommands {
    /// Publish an immutable package version to a local directory registry.
    Publish {
        /// Optional path to `Avocet.toml` (auto-discovered if omitted).
        #[arg(long)]
        manifest_path: Option<PathBuf>,
        /// Local registry directory to receive the package snapshot and index record.
        #[arg(long, value_name = "DIR")]
        registry: PathBuf,
    },
    /// Initialize a new Avocet package (`Avocet.toml` + `src/main.avo` or `src/lib.avo`).
    Init {
        /// Target directory to initialize (defaults to current directory).
        dir: Option<PathBuf>,
        /// Explicit package name (defaults to directory name).
        #[arg(long)]
        name: Option<String>,
        /// Initialize a library package (`src/lib.avo`) instead of a binary (`src/main.avo`).
        #[arg(long)]
        lib: bool,
    },
    /// Add or update a local, Git, or exact-version local-registry dependency.
    Add {
        /// Dependency package name.
        name: String,
        /// Relative or absolute filesystem path to the dependency package.
        #[arg(long)]
        path: Option<String>,
        /// Exact package version (required with `--registry`).
        #[arg(long, requires = "registry")]
        version: Option<String>,
        /// Local directory registry from which to resolve an exact published version.
        #[arg(long, conflicts_with_all = ["path", "git"], requires = "version")]
        registry: Option<PathBuf>,
        /// Git repository URL or local Git path.
        #[arg(long)]
        git: Option<String>,
        /// Release tag of the Git repository, such as `v1.2.0` (default: the highest stable tag).
        #[arg(long, requires = "git")]
        tag: Option<String>,
        /// Removed in 0.1.8. Accepted only to explain the replacement.
        #[arg(long, hide = true)]
        branch: Option<String>,
        /// Removed in 0.1.8. Accepted only to explain the replacement.
        #[arg(long, hide = true)]
        rev: Option<String>,
        /// Optional path to `Avocet.toml` (auto-discovered if omitted).
        #[arg(long)]
        manifest_path: Option<PathBuf>,
    },
    /// Update Git dependencies without a declared tag to their highest stable release.
    Update {
        /// Package names to update (default: all). Naming a package also accepts a tag that was
        /// moved to another commit.
        names: Vec<String>,
        /// Resolve and display changes without replacing `Avocet.lock`.
        #[arg(long)]
        dry_run: bool,
        /// Optional path to `Avocet.toml` (auto-discovered if omitted).
        #[arg(long)]
        manifest_path: Option<PathBuf>,
    },
    /// Remove a direct dependency and refresh `Avocet.lock`.
    Remove {
        /// Dependency package name.
        name: String,
        /// Optional path to `Avocet.toml` (auto-discovered if omitted).
        #[arg(long)]
        manifest_path: Option<PathBuf>,
    },
    /// Resolve all local/Git dependencies and generate or verify deterministic `Avocet.lock`.
    Lock {
        /// Optional path to `Avocet.toml` (auto-discovered if omitted).
        #[arg(long)]
        manifest_path: Option<PathBuf>,
        /// Verify that existing `Avocet.lock` is up to date without rewriting it.
        #[arg(long)]
        check: bool,
        /// Verify the files of cached Git snapshots against `Avocet.lock` (never accesses network).
        #[arg(long, requires = "check")]
        verify_sources: bool,
    },
    /// Display the resolved dependency tree for the current package or workspace.
    Tree {
        /// Optional path to `Avocet.toml` (auto-discovered if omitted).
        #[arg(long)]
        manifest_path: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Print the bundled compact language specification.
    Spec,
    /// Manage Avocet packages, `Avocet.toml` manifests, and `Avocet.lock` lockfiles.
    Pkg {
        #[command(subcommand)]
        command: PkgCommands,
    },
    /// Generate static HTML API pages and an `llms.txt` index.
    Doc {
        /// Path to a `.avo` file, package directory, or `Avocet.toml`.
        file: Option<PathBuf>,
        /// Explicit path to `Avocet.toml`.
        #[arg(long)]
        manifest_path: Option<PathBuf>,
        /// Documentation output directory.
        #[arg(short, long, default_value = "target/doc")]
        output: PathBuf,
        /// Generate documentation for the built-in standard library.
        #[arg(long, conflicts_with_all = ["file", "manifest_path"])]
        stdlib: bool,
    },
    /// Lex, parse, type-check (HIR), and verify MVS safety (MIR) for a `.avo` file or workspace.
    Check {
        /// Path to a `.avo` file, project directory, or `Avocet.toml` (defaults to current workspace).
        file: Option<PathBuf>,
        /// Explicit path to `Avocet.toml`.
        #[arg(long)]
        manifest_path: Option<PathBuf>,
        /// Target triple to check against (default: host native; supports `x86_64-*`, `aarch64-*`, `riscv64-*`, `wasm32-wasip2`).
        #[arg(long)]
        target: Option<String>,
        /// Diagnostic output format.
        #[arg(long, value_enum, default_value_t = ErrorFormat::Human)]
        error_format: ErrorFormat,
        /// Dump the lowered CFG MIR graph after successful verification.
        #[arg(long)]
        dump_mir: bool,
    },
    /// Compile via Cranelift JIT and execute inline `test` blocks for a `.avo` file or workspace.
    Test {
        /// Path to a `.avo` file, project directory, or `Avocet.toml` (defaults to current workspace).
        file: Option<PathBuf>,
        /// Explicit path to `Avocet.toml`.
        #[arg(long)]
        manifest_path: Option<PathBuf>,
        /// Run tests only for a specific workspace package.
        #[arg(short, long)]
        package: Option<String>,
        /// Optional substring filter for test names.
        #[arg(long)]
        filter: Option<String>,
        /// Diagnostic output format.
        #[arg(long, value_enum, default_value_t = ErrorFormat::Human)]
        error_format: ErrorFormat,
    },
    /// Compile a `.avo` program or multi-package workspace into a standalone native binary
    /// Debug uses Cranelift AOT. Release uses LLVM -O3 for supported host programs.
    Build {
        /// Path to a `.avo` entry file, project directory, or `Avocet.toml` (defaults to current workspace).
        file: Option<PathBuf>,
        /// Explicit path to `Avocet.toml`.
        #[arg(long)]
        manifest_path: Option<PathBuf>,
        /// Entry package to build in a multi-package workspace.
        #[arg(short, long)]
        package: Option<String>,
        /// Output binary (or object) path.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Build target triple (default: host native; supports `x86_64-*`, `aarch64-*`, `riscv64-*`, `wasm32-wasip2`).
        #[arg(long)]
        target: Option<String>,
        /// Build with LLVM -O3 (fails closed unless `--allow-cranelift-fallback` is set).
        #[arg(long)]
        release: bool,
        /// Permit `--release` to fall back to Cranelift (partially or wholly) with a warning
        /// when LLVM is unavailable or a function cannot lower to LLVM.
        #[arg(long)]
        allow_cranelift_fallback: bool,
        /// Emit only the relocatable native `.o`/`.obj` object file without linking.
        #[arg(long)]
        emit_obj: bool,
        /// Embed device kernels and the HAL manifest in the native output.
        #[arg(long)]
        fat: bool,
        /// Embed GPU kernels and report dispatch failures instead of falling back to the CPU.
        #[arg(long)]
        strict_gpu: bool,
        /// Save the native LLVM IR of the functions LLVM compiles, or analysis IR when the whole
        /// native build uses Cranelift.
        #[arg(long)]
        emit_llvm_ir: Option<PathBuf>,
        /// Optional path to emit WASI Component Model `.wit` interface definitions.
        #[arg(long)]
        emit_wit: Option<PathBuf>,
        /// Diagnostic output format.
        #[arg(long, value_enum, default_value_t = ErrorFormat::Human)]
        error_format: ErrorFormat,
        /// List every function a Release build leaves to Cranelift, with its reason, and print
        /// the MLIR analysis counts and the time of each build stage.
        #[arg(long)]
        verbose: bool,
    },
    /// Build a standalone native binary (single `.avo` or workspace) and execute it immediately.
    Run {
        /// Path to a `.avo` entry file, project directory, or `Avocet.toml` (defaults to current workspace).
        file: Option<PathBuf>,
        /// Explicit path to `Avocet.toml`.
        #[arg(long)]
        manifest_path: Option<PathBuf>,
        /// Entry package to run in a multi-package workspace.
        #[arg(short, long)]
        package: Option<String>,
        /// Build and run using the LLVM -O3 Release pipeline (fails closed unless `--allow-cranelift-fallback` is set).
        #[arg(long)]
        release: bool,
        /// Permit `--release` to fall back to Cranelift (partially or wholly) with a warning
        /// when LLVM is unavailable or a function cannot lower to LLVM.
        #[arg(long)]
        allow_cranelift_fallback: bool,
        /// Embed device kernels and try GPU dispatch.
        #[arg(long)]
        fat: bool,
        /// Embed GPU kernels and report dispatch failures instead of falling back to the CPU.
        #[arg(long)]
        strict_gpu: bool,
        /// Diagnostic output format.
        #[arg(long, value_enum, default_value_t = ErrorFormat::Human)]
        error_format: ErrorFormat,
        /// List every function a Release build leaves to Cranelift, with its reason, and print
        /// the time of each build stage.
        #[arg(long)]
        verbose: bool,
        /// Arguments forwarded to the compiled binary after `--`.
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Format Avocet (`.avo`) source files into canonical style, preserving documentation comments.
    Fmt {
        /// Paths to `.avo` files or directories to format.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Check whether files are already canonically formatted without modifying them.
        #[arg(long)]
        check: bool,
        /// Print formatted source to stdout instead of writing files in-place.
        #[arg(long)]
        stdout: bool,
        /// Diagnostic output format on syntax errors.
        #[arg(long, value_enum, default_value_t = ErrorFormat::Human)]
        error_format: ErrorFormat,
    },
    /// Start the built-in Model Context Protocol (MCP) server for AI coding agents.
    Mcp {
        /// Transport layer (`stdio` for local IDE/CLI agents, `http` for remote Streamable HTTP).
        #[arg(long, value_enum, default_value_t = McpTransport::Stdio)]
        transport: McpTransport,
        /// Bind address when `--transport http` is selected (default: `127.0.0.1:8765`).
        #[arg(long, default_value = "127.0.0.1:8765")]
        bind: String,
        /// Optional workspace directory to pre-index `.avo` files on startup.
        #[arg(long)]
        workspace: Option<PathBuf>,
    },
    /// Start the built-in Language Server Protocol (LSP 3.17) server over stdio for IDEs.
    Lsp {
        /// Optional workspace directory to pre-index `.avo` files on startup.
        #[arg(long)]
        workspace: Option<PathBuf>,
    },
    /// Lower an Avocet (`.avo`) source file into the `avocet` MLIR dialect textual IR
    /// (requires building `avocet-cli` with `--features mlir`).
    EmitMlir {
        /// Path to the `.avo` source file.
        file: PathBuf,
        /// Optional output `.mlir` file path (prints to stdout when omitted).
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Emit RFC-0003 pretty custom assembly syntax instead of generic `mlir-opt` syntax.
        #[arg(long)]
        pretty: bool,
        /// Run `avocet.assume` bounds-check elimination and lower to `scf` + `memref` + `arith`.
        #[arg(long)]
        lower_scf: bool,
        /// Lower `std.par.*` data-parallel ops into fused target-independent `linalg.generic` IR.
        #[arg(long)]
        lower_linalg: bool,
        /// Run full `linalg` -> One-Shot Bufferization -> `affine` -> `vector` SIMD lowering
        /// targeting an ISA (`avx512`, `avx2`, `neon`, `rvv`, or `host`).
        #[arg(long, value_name = "TARGET")]
        simd: Option<String>,
        /// Run single-threaded non-atomic RC lowering for WebAssembly (`wasm32-wasip2`).
        #[arg(long)]
        wasm: bool,
        /// Target architecture triple for cross-target MLIR/LLVM IR emission
        /// (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin`,
        /// `riscv64-unknown-linux-gnu`, `wasm32-wasip2`).
        #[arg(long)]
        target: Option<String>,
        /// Emit the auto-generated WASI 0.2 Component Model WIT specification instead of MLIR.
        #[arg(long)]
        emit_wit: bool,
        /// Lower all the way to MLIR `llvm` dialect with MVS `noalias` attributes.
        #[arg(long)]
        emit_llvm_dialect: bool,
        /// Lower all the way to textual LLVM IR (`.ll`) with MVS `noalias` and `@llvm.assume`.
        #[arg(long)]
        emit_llvm: bool,
        /// Outline `std.par` kernels into a `gpu.module` (E5010-checked) and print host + device MLIR.
        #[arg(long)]
        gpu: bool,
        /// Write NVIDIA PTX for the outlined GPU kernels (implies `--gpu`).
        #[arg(long, value_name = "PATH")]
        emit_ptx: Option<PathBuf>,
        /// Write the NVVM LLVM IR (`nvptx64-nvidia-cuda`) of the outlined kernels (implies `--gpu`).
        #[arg(long, value_name = "PATH")]
        emit_nvvm: Option<PathBuf>,
        /// Write SPIR-V (Vulkan / WebGPU) binaries, one per kernel; with several kernels each is
        /// written to `<stem>.<kernel>.spv` (implies `--gpu`).
        #[arg(long, value_name = "PATH")]
        emit_spirv: Option<PathBuf>,
        /// Write Metal Shading Language source for the outlined kernels (implies `--gpu`).
        #[arg(long, value_name = "PATH")]
        emit_msl: Option<PathBuf>,
        /// Also verify emitted MLIR using external `mlir-opt --allow-unregistered-dialect` if installed.
        #[arg(long)]
        verify: bool,
        /// Diagnostic output format on compiler errors.
        #[arg(long, value_enum, default_value_t = ErrorFormat::Human)]
        error_format: ErrorFormat,
    },
}

pub(crate) fn main() -> ExitCode {
    avocet_diag::stack::with_compiler_stack(run_command)
}

fn run_command() -> ExitCode {
    let cli = Cli::parse();
    let locked = cli.locked || cli.frozen;
    let offline = cli.offline || cli.frozen;
    let _ = PACKAGE_RESOLUTION_MODE.set((locked, offline));
    if (locked || offline)
        && matches!(
            &cli.command,
            Commands::Pkg {
                command: PkgCommands::Add { .. }
                    | PkgCommands::Remove { .. }
                    | PkgCommands::Update { .. }
                    | PkgCommands::Init { .. }
                    | PkgCommands::Publish { .. }
            }
        )
    {
        eprintln!(
            "error: --locked/--offline/--frozen do not apply to this package-management command"
        );
        return ExitCode::from(2);
    }
    if (locked || offline)
        && matches!(
            &cli.command,
            Commands::Fmt { .. }
                | Commands::Spec
                | Commands::EmitMlir { .. }
                | Commands::Mcp { .. }
                | Commands::Lsp { .. }
        )
    {
        eprintln!("error: --locked/--offline/--frozen apply only to package resolution commands");
        return ExitCode::from(2);
    }
    let _ = FFI_CONFIG.set(FfiCliConfig {
        include_dirs: cli.include_dirs.clone(),
        link: avocet_codegen_cranelift::FfiLinkOptions {
            libs: (!cli.link.is_empty()).then(|| cli.link.clone()),
            lib_dirs: cli.lib_dirs.clone(),
            ..Default::default()
        },
    });
    if let Commands::Build {
        target: Some(target),
        ..
    }
    | Commands::Check {
        target: Some(target),
        ..
    } = &cli.command
    {
        let _ = BUILD_TARGET.set(target.clone());
    }

    if let Commands::Build { verbose: true, .. } | Commands::Run { verbose: true, .. } =
        &cli.command
    {
        VERBOSE.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if let Commands::Run {
        error_format: ErrorFormat::AiJson,
        ..
    } = &cli.command
    {
        REPORT_ON_STDERR.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if let Commands::Build {
        verbose: true,
        error_format: ErrorFormat::Human,
        ..
    } = &cli.command
    {
        ANALYSIS_SUMMARY.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if let Commands::Build {
        allow_cranelift_fallback: true,
        ..
    }
    | Commands::Run {
        allow_cranelift_fallback: true,
        ..
    } = &cli.command
    {
        ALLOW_CRANELIFT_FALLBACK.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    match cli.command {
        Commands::Spec => {
            use std::io::Write;
            match io::stdout()
                .lock()
                .write_all(avocet_mcp::COMPACT_SPEC.as_bytes())
            {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) if err.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("error writing the specification: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        Commands::Pkg { command } => run_pkg(command),
        Commands::Doc {
            file,
            manifest_path,
            output,
            stdlib,
        } => run_doc(file.as_deref(), manifest_path.as_deref(), &output, stdlib),
        Commands::Check {
            file,
            manifest_path,
            target,
            error_format,
            dump_mir,
        } => run_check_dispatch(
            file.as_deref(),
            manifest_path.as_deref(),
            target.as_deref(),
            error_format,
            dump_mir,
        ),
        Commands::Test {
            file,
            manifest_path,
            package,
            filter,
            error_format,
        } => run_test_dispatch(
            file.as_deref(),
            manifest_path.as_deref(),
            package.as_deref(),
            filter.as_deref(),
            error_format,
        ),
        Commands::Build {
            file,
            manifest_path,
            package,
            output,
            target,
            release,
            allow_cranelift_fallback: _,
            emit_obj,
            fat,
            strict_gpu,
            emit_llvm_ir,
            emit_wit,
            error_format,
            verbose: _,
        } => run_build_dispatch(
            file.as_deref(),
            manifest_path.as_deref(),
            package.as_deref(),
            output.as_deref(),
            target.as_deref(),
            release,
            emit_obj,
            GpuBuild { fat, strict_gpu },
            emit_llvm_ir.as_deref(),
            emit_wit.as_deref(),
            error_format,
        ),
        Commands::Run {
            file,
            manifest_path,
            package,
            release,
            allow_cranelift_fallback: _,
            fat,
            strict_gpu,
            error_format,
            verbose: _,
            args,
        } => run_aot_dispatch(
            file.as_deref(),
            manifest_path.as_deref(),
            package.as_deref(),
            release,
            GpuBuild { fat, strict_gpu },
            error_format,
            &args,
        ),
        Commands::Fmt {
            paths,
            check,
            stdout,
            error_format,
        } => run_fmt(&paths, check, stdout, error_format),
        Commands::Mcp {
            transport,
            bind,
            workspace,
        } => run_mcp(transport, &bind, workspace.as_deref()),
        Commands::Lsp { workspace } => run_lsp(workspace.as_deref()),
        Commands::EmitMlir {
            file,
            output,
            pretty,
            lower_scf,
            lower_linalg,
            simd,
            wasm,
            target,
            emit_wit,
            emit_llvm_dialect,
            emit_llvm,
            gpu,
            emit_ptx,
            emit_nvvm,
            emit_spirv,
            emit_msl,
            verify,
            error_format,
        } => run_emit_mlir(
            &file,
            output.as_deref(),
            pretty,
            lower_scf,
            lower_linalg,
            simd.as_deref(),
            wasm,
            target.as_deref(),
            emit_wit,
            emit_llvm_dialect,
            emit_llvm,
            &GpuEmitOptions {
                gpu,
                ptx: emit_ptx,
                nvvm: emit_nvvm,
                spirv: emit_spirv,
                msl: emit_msl,
            },
            verify,
            error_format,
        ),
    }
}

fn run_pkg(command: PkgCommands) -> ExitCode {
    match command {
        PkgCommands::Publish {
            manifest_path,
            registry,
        } => {
            let start = manifest_path.unwrap_or_else(|| PathBuf::from("."));
            match discover_cli_manifest(&start)
                .and_then(|manifest| pkg::publish_local_package(&manifest, &registry))
            {
                Ok((name, version, checksum)) => {
                    println!(
                        "Published {name} {version} ({checksum}) to {}",
                        registry.display()
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::from(2)
                }
            }
        }
        PkgCommands::Init { dir, name, lib } => {
            let target_dir = dir.unwrap_or_else(|| PathBuf::from("."));
            match pkg::init_package(&target_dir, name.as_deref(), lib) {
                Ok(manifest_path) => {
                    println!(
                        "Initialized Avocet {} package at {}",
                        if lib { "library" } else { "binary" },
                        manifest_path.display()
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::from(2)
                }
            }
        }
        PkgCommands::Add {
            name,
            path,
            version,
            registry,
            git,
            branch,
            tag,
            rev,
            manifest_path,
        } => {
            for (key, value) in [("branch", &branch), ("rev", &rev)] {
                if value.is_some() {
                    eprintln!("error: {}", pkg::unsupported_git_ref(&name, key));
                    return ExitCode::from(2);
                }
            }
            let start = manifest_path.unwrap_or_else(|| PathBuf::from("."));
            let manifest = match discover_cli_manifest(&start) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
            };
            let resolved_path = match registry {
                Some(registry) => match version.as_deref() {
                    Some(version) => {
                        match pkg::resolve_local_registry_package(&registry, &name, version) {
                            Ok(path) => Some(path.to_string_lossy().into_owned()),
                            Err(err) => {
                                eprintln!("error: {err}");
                                return ExitCode::from(2);
                            }
                        }
                    }
                    None => {
                        eprintln!("error: `--registry` requires `--version <VERSION>`");
                        return ExitCode::from(2);
                    }
                },
                None => path,
            };
            let spec = pkg::DependencySpec {
                version,
                path: resolved_path,
                git,
                tag,
            };
            match pkg::add_dependency(&manifest, &name, spec) {
                Ok(resolved) => {
                    print_package_warnings(&resolved);
                    println!(
                        "Added dependency '{name}' to {} (locked {} package(s))",
                        manifest.display(),
                        resolved.packages.len()
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::from(2)
                }
            }
        }
        PkgCommands::Update {
            names,
            dry_run,
            manifest_path,
        } => {
            let start = manifest_path.unwrap_or_else(|| PathBuf::from("."));
            let manifest = match discover_cli_manifest(&start) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
            };
            match pkg::update_dependencies(&manifest, &names, dry_run) {
                Ok((resolved, changes)) => {
                    print_package_warnings(&resolved);
                    for change in &changes {
                        println!("{}", describe_package_update(change, dry_run));
                    }
                    if changes.is_empty() {
                        println!("No package sources changed");
                    }
                    if dry_run {
                        println!("Dry run: {} is unchanged", pkg::LOCKFILE_NAME);
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::from(2)
                }
            }
        }
        PkgCommands::Remove {
            name,
            manifest_path,
        } => {
            let start = manifest_path.unwrap_or_else(|| PathBuf::from("."));
            let manifest = match discover_cli_manifest(&start) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
            };
            match pkg::remove_dependency(&manifest, &name) {
                Ok(resolved) => {
                    print_package_warnings(&resolved);
                    println!(
                        "Removed dependency '{name}' from {} (locked {} package(s))",
                        manifest.display(),
                        resolved.packages.len()
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::from(2)
                }
            }
        }
        PkgCommands::Lock {
            manifest_path,
            check,
            verify_sources,
        } => {
            let start = manifest_path.unwrap_or_else(|| PathBuf::from("."));
            let manifest = match discover_cli_manifest(&start) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
            };
            let resolved = match if check {
                if verify_sources {
                    pkg::resolve_workspace_verify_sources(&manifest)
                } else {
                    pkg::resolve_workspace_lock_check(&manifest)
                }
            } else {
                resolve_workspace_cli(&manifest)
            } {
                Ok(r) => r,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
            };
            let expected_lock = resolved.to_lockfile();
            let lock_path = resolved.root_dir.join(pkg::LOCKFILE_NAME);
            if check {
                match fs::read_to_string(&lock_path) {
                    Ok(existing) => match pkg::Lockfile::parse(&existing) {
                        Ok(parsed) => {
                            let mut comparable = expected_lock.clone();
                            if !verify_sources {
                                for actual in &mut comparable.packages {
                                    if let Some(locked) =
                                        parsed.packages.iter().find(|p| p.name == actual.name)
                                    {
                                        actual.checksum = locked.checksum.clone();
                                    }
                                }
                            }
                            if parsed == comparable && (verify_sources || !existing.is_empty()) {
                                println!(
                                    "Lockfile {} is up to date ({} package(s))",
                                    lock_path.display(),
                                    resolved.packages.len()
                                );
                                ExitCode::SUCCESS
                            } else {
                                eprintln!(
                                    "error: `{}` is out of date; run `avocet pkg lock` to update",
                                    lock_path.display()
                                );
                                ExitCode::from(1)
                            }
                        }
                        Err(err) => {
                            eprintln!(
                                "error: `{}` is malformed ({err}); run `avocet pkg lock` to regenerate",
                                lock_path.display()
                            );
                            ExitCode::from(1)
                        }
                    },
                    Err(err) => {
                        eprintln!("error: failed to read `{}`: {err}", lock_path.display());
                        ExitCode::from(1)
                    }
                }
            } else {
                println!(
                    "Locked {} package(s) -> {}",
                    resolved.packages.len(),
                    lock_path.display()
                );
                ExitCode::SUCCESS
            }
        }
        PkgCommands::Tree { manifest_path } => {
            let start = manifest_path.unwrap_or_else(|| PathBuf::from("."));
            let manifest = match discover_cli_manifest(&start) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
            };
            match resolve_workspace_cli(&manifest) {
                Ok(resolved) => {
                    print!("{}", resolved.format_tree());
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::from(2)
                }
            }
        }
    }
}

fn run_doc(
    file: Option<&Path>,
    manifest_path: Option<&Path>,
    output: &Path,
    stdlib: bool,
) -> ExitCode {
    let mut indexes = Vec::new();
    let mut diagnostics = Vec::new();
    let mut document_source = |source: &SourceFile| {
        let parsed = avocet_parser::parse(source);
        if !parsed.has_errors() {
            let hir = lower_hir(source, &parsed.program);
            diagnostics.extend(hir.diagnostics);
            let module_name = avocet_hir::module_name_from_path(source.name());
            indexes.push(docgen::index_module(
                &module_name,
                source,
                &parsed.program,
                &hir.program,
            ));
        }
        diagnostics.extend(parsed.diagnostics);
    };
    // `docgen::generate` adds the standard library from its declarations.
    if !stdlib {
        let target = match resolve_target_input(file, manifest_path) {
            Ok(target) => target,
            Err(code) => return code,
        };
        match target {
            TargetInput::SingleFile(path) => match load_source(&path) {
                Ok(source) => document_source(&source),
                Err(code) => return code,
            },
            TargetInput::Workspace(input) => {
                let workspace = match input {
                    WorkspaceInput::Manifest(manifest_path) => {
                        match resolve_workspace_cli(&manifest_path) {
                            Ok(workspace) => workspace,
                            Err(error) => {
                                eprintln!("error: {error}");
                                return ExitCode::from(2);
                            }
                        }
                    }
                    WorkspaceInput::Resolved(workspace)
                    | WorkspaceInput::Siblings(_, workspace) => *workspace,
                };
                let modules = match workspace_modules::load(&workspace) {
                    Ok(modules) => modules,
                    Err(code) => return code,
                };
                let mut exports = std::collections::HashMap::new();
                for module in modules {
                    if !has_errors(&module.diagnostics) {
                        let hir = module.lower(&mut exports);
                        diagnostics.extend(hir.diagnostics);
                        indexes.push(docgen::index_module(
                            &module.module.name,
                            &module.source,
                            &module.program,
                            &hir.program,
                        ));
                    }
                    diagnostics.extend(module.diagnostics);
                }
            }
        }
    }

    if has_errors(&diagnostics) {
        return emit_report(
            &AiJsonReport::from_diagnostics(diagnostics),
            ErrorFormat::Human,
        );
    }
    match docgen::generate(&indexes, output, stdlib) {
        Ok(symbols) => {
            println!(
                "Generated API docs for {symbols} public symbol(s) in {}",
                output.display()
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}

fn collect_avo_sources(root: &Path, output: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_avo_sources(&path, output)?;
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("avo") {
            output.push(path);
        }
    }
    output.sort();
    Ok(())
}

enum TargetInput {
    SingleFile(PathBuf),
    Workspace(WorkspaceInput),
}

/// A program of several modules: a package workspace, or a single file with the sibling
/// modules its `use` declarations name (see `siblings`).
enum WorkspaceInput {
    Manifest(PathBuf),
    Resolved(Box<pkg::ResolvedWorkspace>),
    Siblings(PathBuf, Box<pkg::ResolvedWorkspace>),
}

impl WorkspaceInput {
    /// The file a single-file build started from.
    fn single_file(&self) -> Option<&Path> {
        match self {
            WorkspaceInput::Manifest(_) | WorkspaceInput::Resolved(_) => None,
            WorkspaceInput::Siblings(entry, _) => Some(entry),
        }
    }
}

/// Finds the manifest for a path the user passed. A missing path is an error here:
/// `pkg::discover_manifest` would search its parents and pick an unrelated package.
/// (The language servers rely on that search for files that are not saved yet.)
fn discover_cli_manifest(path: &Path) -> Result<PathBuf, String> {
    if !path.exists() {
        return Err(format!("path '{}' does not exist", path.display()));
    }
    pkg::discover_manifest(path)
}

fn resolve_target_input(
    file: Option<&Path>,
    manifest_path: Option<&Path>,
) -> Result<TargetInput, ExitCode> {
    if let Some(mp) = manifest_path {
        return match discover_cli_manifest(mp) {
            Ok(m) => Ok(TargetInput::Workspace(WorkspaceInput::Manifest(m))),
            Err(err) => {
                eprintln!("error: {err}");
                Err(ExitCode::from(2))
            }
        };
    }

    if let Some(path) = file {
        if path.extension().and_then(|s| s.to_str()) == Some("avo") {
            return match siblings::sibling_workspace(path) {
                Ok(Some(workspace)) => Ok(TargetInput::Workspace(WorkspaceInput::Siblings(
                    path.to_path_buf(),
                    Box::new(workspace),
                ))),
                Ok(None) => Ok(TargetInput::SingleFile(path.to_path_buf())),
                Err(err) => {
                    eprintln!("error: {err}");
                    Err(ExitCode::from(2))
                }
            };
        }
        return match discover_cli_manifest(path) {
            Ok(m) => Ok(TargetInput::Workspace(WorkspaceInput::Manifest(m))),
            Err(err) => {
                eprintln!("error: {err}");
                Err(ExitCode::from(2))
            }
        };
    }

    match pkg::discover_manifest(Path::new(".")) {
        Ok(m) => Ok(TargetInput::Workspace(WorkspaceInput::Manifest(m))),
        Err(err) => {
            eprintln!("error: {err} (or pass a `.avo` file path)");
            Err(ExitCode::from(2))
        }
    }
}

struct CompiledModule {
    pkg: pkg::ResolvedPackage,
    module: pkg::ResolvedModule,
    source: SourceFile,
    mir: avocet_mir::MirProgram,
}

struct CompiledWorkspace {
    workspace: pkg::ResolvedWorkspace,
    modules: Vec<CompiledModule>,
    /// Warnings of the frontend and MIR. The compile step does not print them: each command
    /// reports them once, in its own output.
    diagnostics: Vec<avocet_diag::Diagnostic>,
    /// The Python stubs the frontend searched for, sorted (inputs of the build cache).
    py_stubs: Vec<avocet_ffi::PyStubSearch>,
    /// Tests that did not compile, failed alone (`avocet test` only, see `test_isolation`).
    isolated: Option<test_isolation::Isolated>,
}

/// A body of another module in a linked WASM program, for diagnostics at its own source.
struct LinkedBody<'a> {
    /// Its name in the linked program.
    name: String,
    /// Its name in `module`.
    original: String,
    module: &'a CompiledModule,
}

impl CompiledWorkspace {
    #[cfg(feature = "mlir")]
    fn programs(&self) -> Vec<(&str, &avocet_mir::MirProgram)> {
        self.modules
            .iter()
            .map(|m| (m.module.name.as_str(), &m.mir))
            .collect()
    }

    #[cfg(feature = "mlir")]
    fn linked_bodies(
        &self,
        linked: &avocet_codegen_mlir::wasm_link::WasmLinked,
    ) -> Vec<LinkedBody<'_>> {
        linked
            .imported
            .iter()
            .map(|f| LinkedBody {
                name: f.name.clone(),
                original: f.original.clone(),
                module: &self.modules[f.module],
            })
            .collect()
    }

    /// The native check: the bodies the host cannot compile and the native exports a Release
    /// build reuses to select its LLVM functions.
    fn native_selection(&self) -> avocet_codegen_cranelift::NativeSelection {
        let modules: Vec<_> = self
            .modules
            .iter()
            .map(|module| (module.module.name.as_str(), &module.source, &module.mir))
            .collect();
        profile::stage("native check", || {
            avocet_codegen_cranelift::native_codegen_selection(&modules)
        })
    }
}

/// The tests `avocet test` runs: those of `package`, or of the workspace members.
#[derive(Clone, Copy)]
struct TestSelection<'a> {
    package: Option<&'a str>,
    filter: Option<&'a str>,
}

impl TestSelection<'_> {
    fn runs(&self, pkg: &pkg::ResolvedPackage) -> bool {
        match self.package {
            Some(p) => pkg.name == p,
            None => pkg.is_workspace_member,
        }
    }
}

/// Why a workspace did not compile.
enum CompileFailure {
    /// Diagnostics with at least one error, which the command reports.
    Diagnostics(Vec<avocet_diag::Diagnostic>),
    /// A failure already printed to stderr (manifest, dependencies, generic depth).
    Exit(ExitCode),
}

impl From<ExitCode> for CompileFailure {
    fn from(code: ExitCode) -> Self {
        Self::Exit(code)
    }
}

impl CompileFailure {
    /// Reports the failure in `error_format` and returns the command's exit code.
    fn report(self, error_format: ErrorFormat) -> ExitCode {
        match self {
            Self::Diagnostics(diagnostics) => {
                emit_report(&AiJsonReport::from_diagnostics(diagnostics), error_format)
            }
            Self::Exit(code) => code,
        }
    }
}

/// Prints a `build`'s warnings before its result line. AI-JSON carries them in the report that
/// [`report_built`] prints when the build ends.
fn print_build_warnings(diagnostics: &[avocet_diag::Diagnostic], error_format: ErrorFormat) {
    if !diagnostics.is_empty() && matches!(error_format, ErrorFormat::Human) {
        println!(
            "{}",
            AiJsonReport::from_diagnostics(diagnostics.to_vec()).format_human()
        );
    }
}

/// The AI-JSON result of a successful `build`: a report with `status: ok` that carries the
/// build's warnings, then the `--verbose` stage times on standard error. Human output prints
/// its own result lines instead.
fn report_built(diagnostics: Vec<avocet_diag::Diagnostic>, error_format: ErrorFormat) {
    if matches!(error_format, ErrorFormat::AiJson) {
        let _ = emit_report(&AiJsonReport::from_diagnostics(diagnostics), error_format);
        print_profile();
    }
}

/// Reports a `run`'s compiler warnings before the program starts. Standard output belongs to
/// the program, so they go to standard error: in human form when there are any, and in AI-JSON
/// always as one report on a single line, written before the program can write anything.
fn report_run_warnings(
    diagnostics: Vec<avocet_diag::Diagnostic>,
    error_format: ErrorFormat,
) -> Result<(), ExitCode> {
    let report = AiJsonReport::from_diagnostics(diagnostics);
    match error_format {
        ErrorFormat::Human => {
            if !report.diagnostics.is_empty() {
                eprintln!("{}", report.format_human());
            }
        }
        ErrorFormat::AiJson => match serde_json::to_string(&report) {
            Ok(json) => eprintln!("{json}"),
            Err(err) => {
                eprintln!("error: failed to serialize AI-JSON report: {err}");
                return Err(ExitCode::from(2));
            }
        },
    }
    Ok(())
}

/// Reports diagnostics that stop a command: the warnings found before the failing stage
/// together with that stage's errors, as `check` reports them.
fn report_failure(
    mut warnings: Vec<avocet_diag::Diagnostic>,
    errors: Vec<avocet_diag::Diagnostic>,
    error_format: ErrorFormat,
) -> ExitCode {
    warnings.extend(errors);
    emit_report(&AiJsonReport::from_diagnostics(warnings), error_format)
}

/// Compiles a workspace to MIR. Diagnostics are returned, never printed: errors in the
/// failure, warnings in [`CompiledWorkspace::diagnostics`].
fn compile_workspace_to_mir(
    input: &WorkspaceInput,
    tests: Option<TestSelection<'_>>,
    builds: NativeBuilds,
    wasm: bool,
) -> Result<CompiledWorkspace, CompileFailure> {
    profile::stage("frontend", || {
        compile_workspace_to_mir_stages(input, tests, builds, wasm)
    })
}

fn compile_workspace_to_mir_stages(
    input: &WorkspaceInput,
    tests: Option<TestSelection<'_>>,
    builds: NativeBuilds,
    wasm: bool,
) -> Result<CompiledWorkspace, CompileFailure> {
    let workspace = profile::stage("resolve packages", || match input {
        WorkspaceInput::Manifest(manifest_path) => {
            let workspace = match resolve_workspace_cli(manifest_path) {
                Ok(w) => w,
                Err(err) => {
                    eprintln!("error: {err}");
                    return Err(ExitCode::from(2));
                }
            };
            Ok(workspace)
        }
        WorkspaceInput::Resolved(workspace) | WorkspaceInput::Siblings(_, workspace) => {
            Ok((**workspace).clone())
        }
    })?;

    // NAT-1..2: the `[native]` settings of the target platform.
    let plan = match resolve_native_plan(&workspace, builds) {
        Ok(plan) => plan,
        Err(err) => {
            eprintln!("error: {err}");
            return Err(CompileFailure::Exit(ExitCode::from(2)));
        }
    };
    let replaces_header_libs = plan.replaces_header_libs.clone();
    let built: Vec<(String, String)> = plan
        .built
        .iter()
        .map(|lib| (lib.package.clone(), lib.name.clone()))
        .collect();
    if let Ok(mut slot) = NATIVE_PLAN.lock() {
        *slot = Some(plan);
    }

    let mut inputs = profile::stage("load and parse", || workspace_modules::load(&workspace))?;
    let mut diagnostics: Vec<_> = inputs
        .iter_mut()
        .flat_map(|input| std::mem::take(&mut input.diagnostics))
        .collect();
    if !diagnostics.is_empty() {
        return Err(CompileFailure::Diagnostics(diagnostics));
    }

    let mut exports = std::collections::HashMap::<String, avocet_hir::ModuleExport>::new();
    let mut hirs = Vec::with_capacity(inputs.len());
    let mut py_stubs = Vec::new();
    profile::stage("HIR", || {
        for input in &inputs {
            let hir = input.lower(&mut exports);
            diagnostics.extend(hir.diagnostics);
            py_stubs.extend(hir.py_stubs);
            hirs.push(hir.program);
        }
    });
    py_stubs.sort();
    py_stubs.dedup();

    // RFC-0026 stage 2: compile only the embedded `std.*` modules whose Avocet-body functions
    // this program actually calls (plus their transitive `std.*` body dependencies), prepended
    // in dependency-first order so every backend links them like ordinary library modules.
    let (std_pkgs, std_hirs, std_meta) =
        load_used_std_body_modules(&hirs, &mut exports, &mut diagnostics);
    let mut all_inputs = Vec::with_capacity(std_pkgs.len() + inputs.len());
    for (pkg, (module, source, program)) in std_pkgs.iter().zip(std_meta) {
        all_inputs.push(workspace_modules::WorkspaceModule {
            package: pkg,
            module,
            source,
            program,
            imports: Vec::new(),
            diagnostics: Vec::new(),
        });
    }
    all_inputs.extend(inputs);
    let inputs = all_inputs;
    if !std_hirs.is_empty() {
        let mut all_hirs = std_hirs;
        all_hirs.extend(hirs);
        hirs = all_hirs;
    }
    let hir_diagnostics = diagnostics;

    let (mir_diagnostics, mut mir_programs) =
        lower_workspace_rounds(&inputs, &hirs, &exports, wasm)?;
    let mut diagnostics = hir_diagnostics;
    diagnostics.extend(mir_diagnostics);

    // `avocet test`: errors inside test blocks fail those tests alone.
    let mut isolated = None;
    if let Some(selection) = tests
        && has_errors(&diagnostics)
    {
        let mut candidates: Vec<test_isolation::TestModule<'_>> = inputs
            .iter()
            .zip(hirs.iter_mut())
            .filter(|(input, _)| selection.runs(input.package))
            .map(|(input, hir)| test_isolation::TestModule {
                source: &input.source,
                tests: &mut hir.tests,
                prefix: format!("{}::", input.module.name),
            })
            .collect();
        isolated = test_isolation::isolate_failing_tests(
            &mut diagnostics,
            &mut candidates,
            selection.filter,
        );
        if isolated.is_some() {
            let (again, programs) = lower_workspace_rounds(&inputs, &hirs, &exports, wasm)?;
            diagnostics.extend(again.into_iter().filter(is_error));
            mir_programs = programs;
        }
    }

    // Warnings do not stop the workspace build or test run; the command reports them.
    if has_errors(&diagnostics) {
        return Err(CompileFailure::Diagnostics(diagnostics));
    }

    let modules: Vec<_> = inputs
        .iter()
        .zip(&mir_programs)
        .map(|(input, program)| (input.module.name.as_str(), program))
        .collect();
    if let Err(error) = avocet_mir::call_site::verify_project(&modules) {
        eprintln!("internal compiler error: {error}");
        return Err(CompileFailure::Exit(ExitCode::from(2)));
    }

    // A package's `[native] libs` replace the libraries its `use c` headers imply, and a library
    // it builds from C sources is linked by path instead of by the name its header implies.
    for (input, mir) in inputs.iter().zip(mir_programs.iter_mut()) {
        let package = &input.package.name;
        let replaced = replaces_header_libs.contains(package);
        for import in &mut mir.imports {
            if let Some(foreign) = &mut import.foreign
                && let Some(link) = &foreign.link
                && (replaced || built.iter().any(|(p, name)| p == package && name == link))
            {
                foreign.link = None;
            }
        }
    }

    let modules = inputs
        .into_iter()
        .zip(mir_programs)
        .map(|(input, mir)| CompiledModule {
            pkg: input.package.clone(),
            module: input.module,
            source: input.source,
            mir,
        })
        .collect();

    Ok(CompiledWorkspace {
        workspace,
        modules,
        diagnostics,
        py_stubs,
        isolated,
    })
}

/// Lowers every embedded `std.*` module whose Avocet-body functions are called by `user_hirs`
/// (directly or transitively), returning them in dependency-first order.
#[allow(clippy::type_complexity)]
fn load_used_std_body_modules(
    user_hirs: &[avocet_hir::HirProgram],
    exports: &mut std::collections::HashMap<String, avocet_hir::ModuleExport>,
    diagnostics: &mut Vec<avocet_diag::Diagnostic>,
) -> (
    Vec<pkg::ResolvedPackage>,
    Vec<avocet_hir::HirProgram>,
    Vec<(pkg::ResolvedModule, SourceFile, avocet_parser::Program)>,
) {
    let refs: Vec<&avocet_hir::HirProgram> = user_hirs.iter().collect();
    let roots = avocet_hir::stdlib::used_std_body_modules_in_hir(&refs);
    if roots.is_empty() {
        return (Vec::new(), Vec::new(), Vec::new());
    }
    let catalog = avocet_hir::stdlib::catalog();
    let mut visited = std::collections::HashSet::new();
    let mut ordered_names = Vec::new();
    let mut lowered_map = std::collections::HashMap::new();

    fn visit_std(
        name: &str,
        catalog: &'static avocet_hir::stdlib::Catalog,
        visited: &mut std::collections::HashSet<String>,
        ordered_names: &mut Vec<String>,
        lowered_map: &mut std::collections::HashMap<String, avocet_hir::HirProgram>,
        exports: &mut std::collections::HashMap<String, avocet_hir::ModuleExport>,
        diagnostics: &mut Vec<avocet_diag::Diagnostic>,
    ) {
        if !visited.insert(name.to_string()) {
            return;
        }
        let Some(std_mod) = catalog.module(name) else {
            return;
        };
        let hir = avocet_hir::lower_std_module(name, &std_mod.source, &std_mod.program, None);
        diagnostics.extend(hir.diagnostics);
        let deps = avocet_hir::stdlib::used_std_body_modules_in_hir(&[&hir.program]);
        for dep in deps {
            if dep != name {
                visit_std(
                    &dep,
                    catalog,
                    visited,
                    ordered_names,
                    lowered_map,
                    exports,
                    diagnostics,
                );
            }
        }
        exports.insert(
            name.to_string(),
            avocet_hir::ModuleExport::from_hir(name, &hir.program),
        );
        lowered_map.insert(name.to_string(), hir.program);
        ordered_names.push(name.to_string());
    }

    for root in roots {
        visit_std(
            &root,
            catalog,
            &mut visited,
            &mut ordered_names,
            &mut lowered_map,
            exports,
            diagnostics,
        );
    }

    let mut pkgs = Vec::with_capacity(ordered_names.len());
    let mut hirs = Vec::with_capacity(ordered_names.len());
    let mut meta = Vec::with_capacity(ordered_names.len());
    for name in ordered_names {
        let Some(std_mod) = catalog.module(&name) else {
            continue;
        };
        let Some(hir) = lowered_map.remove(&name) else {
            continue;
        };
        let path = PathBuf::from(std_mod.source.name());
        pkgs.push(pkg::ResolvedPackage {
            name: name.clone(),
            module_name: name.clone(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            entry_file: path.clone(),
            manifest_path: PathBuf::new(),
            exports: Vec::new(),
            has_main_entry: false,
            source: pkg::PackageSource::Path(std_mod.source.name().to_string()),
            checksum: String::new(),
            declaration_fingerprint: String::new(),
            dependencies: Vec::new(),
            is_workspace_member: false,
            native: Default::default(),
        });
        meta.push((
            pkg::ResolvedModule {
                package: name.clone(),
                name,
                path,
            },
            std_mod.source.clone(),
            std_mod.program.clone(),
        ));
        hirs.push(hir);
    }
    (pkgs, hirs, meta)
}

/// Lowers every module of a workspace to MIR, with the instances of its generic functions that
/// the other modules use. Returns the diagnostics and the programs.
fn lower_workspace_rounds(
    inputs: &[workspace_modules::WorkspaceModule<'_>],
    hirs: &[avocet_hir::HirProgram],
    exports: &std::collections::HashMap<String, avocet_hir::ModuleExport>,
    wasm: bool,
) -> Result<(Vec<avocet_diag::Diagnostic>, Vec<avocet_mir::MirProgram>), ExitCode> {
    // A module that calls another module's generic function requests a concrete instance of it,
    // which the defining module (lowered earlier) exports. Lower again until no module requests
    // an instance it was not lowered with.
    use avocet_mir::MAX_GENERIC_ROUNDS;
    let mut instances: Vec<avocet_mir::GenericInstance> = Vec::new();
    let mut lowered: Vec<Option<LoweredModule>> = inputs.iter().map(|_| None).collect();
    let mut round = 0;
    loop {
        round += 1;
        let (diagnostics, requests) = profile::stage("MIR", || {
            lower_workspace_mir(inputs, hirs, exports, &instances, &mut lowered, wasm)
        });
        let fresh: Vec<_> = requests
            .into_iter()
            .filter(|r| !instances.contains(r))
            .collect();
        if fresh.is_empty() {
            let mut programs: Vec<_> = lowered
                .into_iter()
                .map(|module| module.expect("every module lowered").program)
                .collect();
            for (index, program) in programs.iter_mut().enumerate() {
                avocet_mir::call_site::assign_module_number(program, index + 1);
            }
            return Ok((diagnostics, programs));
        }
        if round == MAX_GENERIC_ROUNDS {
            eprintln!(
                "error: generic functions instantiate each other across modules more than {MAX_GENERIC_ROUNDS} levels deep; last request: {}.{}",
                fresh[0].module, fresh[0].template
            );
            return Err(ExitCode::from(2));
        }
        for r in fresh {
            if !instances.contains(&r) {
                instances.push(r);
            }
        }
    }
}

/// Lowers every module of a workspace to MIR in dependency order, exporting the requested
/// generic `instances` from their defining modules. Returns the diagnostics, the programs and
/// the instances the modules' calls need.
/// A module's MIR from a generic round, with the inputs it was lowered from: its own generic
/// instances and the parameter modes it looked up, by the names its MIR calls.
struct LoweredModule {
    instances: Vec<avocet_mir::GenericInstance>,
    called_modes: Vec<(String, Option<Vec<avocet_mir::ParamOwnership>>)>,
    exported_kernels: avocet_mir::ImportedKernelFns,
    diagnostics: Vec<avocet_diag::Diagnostic>,
    requests: Vec<avocet_mir::GenericInstance>,
    program: avocet_mir::MirProgram,
}

/// The names a module's MIR calls, with their entries in `imported_modes`. Ownership inference
/// (Perceus, FBIP) reads `imported_modes` only by callee name.
fn called_modes(
    program: &avocet_mir::MirProgram,
    imported_modes: &avocet_mir::ImportedModes,
) -> Vec<(String, Option<Vec<avocet_mir::ParamOwnership>>)> {
    let callees: std::collections::BTreeSet<&str> = program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|imp| imp.methods.iter()))
        .map(|f| &f.cfg)
        .chain(program.tests.iter().map(|t| &t.cfg))
        .flat_map(|cfg| cfg.blocks.iter().flat_map(|bb| bb.insts.iter()))
        .filter_map(|inst| match inst {
            avocet_mir::MirInst::Assign {
                rvalue: avocet_mir::MirRvalue::Call { callee, .. },
                ..
            }
            | avocet_mir::MirInst::Eval {
                rvalue: avocet_mir::MirRvalue::Call { callee, .. },
                ..
            } => Some(callee.as_str()),
            _ => None,
        })
        .collect();
    callees
        .into_iter()
        .flat_map(|name| {
            let marker = format!("{}{name}", avocet_mir::call_site::IMPORT_PREFIX);
            [
                (name.to_string(), imported_modes.get(name).cloned()),
                (marker.clone(), imported_modes.get(&marker).cloned()),
            ]
        })
        .collect()
}

/// Lowers every module to MIR for one generic round into `lowered`, and returns the
/// diagnostics and the generic instances the modules request. Generic rounds add instances,
/// and with them public functions whose modes every later module imports; a module keeps its
/// last MIR when its own instances and the modes of the names it calls are unchanged, with
/// only its `owned_imports` (the owned entries of all imported modes) brought up to date.
fn lower_workspace_mir(
    inputs: &[workspace_modules::WorkspaceModule<'_>],
    hirs: &[avocet_hir::HirProgram],
    exports: &std::collections::HashMap<String, avocet_hir::ModuleExport>,
    instances: &[avocet_mir::GenericInstance],
    lowered: &mut [Option<LoweredModule>],
    wasm: bool,
) -> (
    Vec<avocet_diag::Diagnostic>,
    Vec<avocet_mir::GenericInstance>,
) {
    let mut diagnostics = Vec::new();
    let mut requests = Vec::new();
    let mut imported_modes = avocet_mir::ImportedModes::new();
    let mut imported_kernels = avocet_mir::ImportedKernelFns::new();
    for ((input, hir), slot) in inputs.iter().zip(hirs).zip(lowered.iter_mut()) {
        let src = &input.source;
        let module_name = &input.module.name;
        let own: Vec<_> = instances
            .iter()
            .filter(|i| i.module == *module_name)
            .cloned()
            .collect();
        let current = slot.as_ref().is_some_and(|last| {
            last.instances == own
                && last
                    .called_modes
                    .iter()
                    .all(|(name, modes)| imported_modes.get(name) == modes.as_ref())
        });
        if current {
            let module = slot.as_mut().expect("checked above");
            module.program.owned_imports = imported_modes
                .iter()
                .filter(|(_, modes)| modes.contains(&avocet_mir::ParamOwnership::Owned))
                .map(|(name, _)| name.clone())
                .collect();
        } else {
            let generics = avocet_mir::CrossModuleGenerics::new(module_name, exports, own.clone());
            let (mir_res, needed) = avocet_mir::lower_module_with_generics_and_kernels_for_target(
                src,
                hir,
                &imported_modes,
                &generics,
                &imported_kernels,
                wasm,
            );
            let exported_kernels =
                avocet_mir::export_kernel_fns(module_name, &mir_res.program, &imported_kernels);
            *slot = Some(LoweredModule {
                instances: own,
                called_modes: called_modes(&mir_res.program, &imported_modes),
                exported_kernels,
                diagnostics: mir_res.diagnostics,
                requests: needed,
                program: mir_res.program,
            });
        }
        let module = slot.as_ref().expect("lowered above");
        imported_kernels.extend(
            module
                .exported_kernels
                .iter()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        requests.extend(module.requests.iter().cloned());
        imported_modes.extend(avocet_mir::export_param_modes(module_name, &module.program));
        diagnostics.extend(module.diagnostics.iter().cloned());
    }
    (diagnostics, requests)
}

fn run_check_dispatch(
    file: Option<&Path>,
    manifest_path: Option<&Path>,
    target: Option<&str>,
    error_format: ErrorFormat,
    dump_mir: bool,
) -> ExitCode {
    let wasm = is_wasm_target(target);
    if !wasm && let Err(err) = parse_native_target_triple(target) {
        eprintln!("error: {err}");
        return ExitCode::from(2);
    }
    match resolve_target_input(file, manifest_path) {
        Ok(TargetInput::SingleFile(p)) => run_check(&p, wasm, error_format, dump_mir),
        Ok(TargetInput::Workspace(mp)) => {
            let compiled = match compile_workspace_to_mir(&mp, None, NativeBuilds::CheckOnly, wasm)
            {
                Ok(c) => c,
                Err(failure) => return failure.report(error_format),
            };
            let mut diagnostics = compiled.diagnostics.clone();
            if wasm {
                // Build emits the selected entry module's interface only. Other workspace
                // modules still receive target checks, but do not contribute WIT exports.
                let entry = compiled
                    .workspace
                    .select_entry_package(None)
                    .ok()
                    .map(|p| p.module_name.as_str());
                #[cfg(feature = "mlir")]
                let programs = compiled.programs();
                let module_sources: HashMap<&str, &SourceFile> = compiled
                    .modules
                    .iter()
                    .map(|m| (m.module.name.as_str(), &m.source))
                    .collect();
                #[cfg(feature = "mlir")]
                let mut entry_linked: Option<(
                    usize,
                    avocet_codegen_mlir::wasm_link::WasmLinked,
                )> = None;
                #[cfg(feature = "mlir")]
                if let Some((entry_idx, m)) = compiled
                    .modules
                    .iter()
                    .enumerate()
                    .find(|(_, m)| Some(m.module.name.as_str()) == entry)
                {
                    match avocet_codegen_mlir::wasm_link::link_wasm_modules(entry_idx, &programs) {
                        Ok(linked) => {
                            let wit_diags = wit_interface_diagnostics(
                                &m.source,
                                &module_sources,
                                &linked.program,
                            );
                            if !wit_diags.is_empty() {
                                diagnostics.extend(wit_diags);
                                return emit_report(
                                    &AiJsonReport::from_diagnostics(diagnostics),
                                    error_format,
                                );
                            }
                            entry_linked = Some((entry_idx, linked));
                        }
                        Err(err) => {
                            diagnostics.extend(wasm_lowering_diagnostics(
                                &err,
                                &m.source,
                                &m.mir,
                                &[],
                            ));
                            return emit_report(
                                &AiJsonReport::from_diagnostics(diagnostics),
                                error_format,
                            );
                        }
                    }
                }
                for (idx, m) in compiled.modules.iter().enumerate() {
                    if !m.pkg.is_workspace_member {
                        continue;
                    }
                    let export_interface = entry.is_none() || Some(m.module.name.as_str()) == entry;
                    #[cfg(feature = "mlir")]
                    let owned_linked;
                    #[cfg(feature = "mlir")]
                    let linked = match &entry_linked {
                        Some((entry_idx, linked)) if *entry_idx == idx => linked,
                        _ => {
                            owned_linked = match avocet_codegen_mlir::wasm_link::link_wasm_modules(
                                idx, &programs,
                            ) {
                                Ok(linked) => linked,
                                Err(err) => {
                                    diagnostics.extend(wasm_lowering_diagnostics(
                                        &err,
                                        &m.source,
                                        &m.mir,
                                        &[],
                                    ));
                                    continue;
                                }
                            };
                            &owned_linked
                        }
                    };
                    #[cfg(feature = "mlir")]
                    let (mir, imported) = (&linked.program, compiled.linked_bodies(linked));
                    #[cfg(not(feature = "mlir"))]
                    let (mir, imported) = {
                        let _ = idx;
                        (&m.mir, Vec::new())
                    };
                    match wasm_check_diagnostics(
                        &m.source,
                        &module_sources,
                        mir,
                        &imported,
                        &m.module.name,
                        export_interface,
                    ) {
                        // A body that several modules call is reported once.
                        Ok(target_diags) => {
                            for diagnostic in target_diags {
                                if !diagnostics.contains(&diagnostic) {
                                    diagnostics.push(diagnostic);
                                }
                            }
                        }
                        Err(code) => return code,
                    }
                }
            } else {
                let native_diagnostics = compiled.native_selection().diagnostics;
                diagnostics.extend(native_diagnostics);
            }
            if dump_mir && diagnostics.is_empty() {
                for m in &compiled.modules {
                    println!("=== module {} ===\n{}", m.module.name, m.mir.dump_cfg());
                }
                return ExitCode::SUCCESS;
            }
            let report = AiJsonReport::from_diagnostics(diagnostics);
            emit_report(&report, error_format)
        }
        Err(code) => code,
    }
}

fn run_test_dispatch(
    file: Option<&Path>,
    manifest_path: Option<&Path>,
    package: Option<&str>,
    filter: Option<&str>,
    error_format: ErrorFormat,
) -> ExitCode {
    match resolve_target_input(file, manifest_path) {
        Ok(TargetInput::SingleFile(p)) => run_test(&p, filter, error_format),
        Ok(TargetInput::Workspace(mp)) => {
            let selection = TestSelection { package, filter };
            let native = NativeBuilds::Build { release: false };
            let mut compiled = match compile_workspace_to_mir(&mp, Some(selection), native, false) {
                Ok(c) => c,
                Err(failure) => return failure.report(error_format),
            };
            if let Some(pkg_name) = package
                && !compiled.modules.iter().any(|m| m.pkg.name == pkg_name)
            {
                eprintln!(
                    "error: package '{pkg_name}' not found in workspace '{}'",
                    compiled.workspace.manifest_path.display()
                );
                return ExitCode::from(2);
            }
            // By default, run tests from workspace members (not external transitive deps),
            // or only the explicitly requested `--package`.
            for m in &mut compiled.modules {
                let run_this = match package {
                    Some(p) => m.pkg.name == p,
                    None => m.pkg.is_workspace_member,
                };
                if !run_this {
                    m.mir.tests.clear();
                }
            }
            let jit_inputs: Vec<(String, &SourceFile, &avocet_mir::MirProgram)> = compiled
                .modules
                .iter()
                .map(|m| (m.module.name.clone(), &m.source, &m.mir))
                .collect();
            let isolated = compiled.isolated.take();
            match avocet_codegen_cranelift::run_project_tests_with_ffi_and_stdout(
                &jit_inputs,
                filter,
                &ffi_link_options(),
                matches!(error_format, ErrorFormat::Human),
            ) {
                Ok(mut test_report) => {
                    let mut diagnostics = std::mem::take(&mut compiled.diagnostics);
                    if let Some(isolated) = isolated {
                        test_report.outcomes.extend(isolated.outcomes);
                        diagnostics.extend(isolated.extra);
                    }
                    report_tests(&test_report, diagnostics, error_format)
                }
                Err(err) => {
                    eprintln!("error: Cranelift JIT failed: {err}");
                    native_failure_note();
                    ExitCode::from(2)
                }
            }
        }
        Err(code) => code,
    }
}

/// Prints a test run with `diagnostics` (warnings, or errors of tests that did not compile)
/// and returns the exit status: failure when a test failed.
fn report_tests(
    test_report: &avocet_codegen_cranelift::TestRunReport,
    diagnostics: Vec<avocet_diag::Diagnostic>,
    error_format: ErrorFormat,
) -> ExitCode {
    match error_format {
        ErrorFormat::AiJson => {
            let mut all = diagnostics;
            all.extend(test_report.to_ai_json_report().diagnostics);
            emit_report(&AiJsonReport::from_diagnostics(all), error_format)
        }
        ErrorFormat::Human => {
            if !diagnostics.is_empty() {
                println!(
                    "{}",
                    AiJsonReport::from_diagnostics(diagnostics).format_human()
                );
            }
            println!("{}", test_report.format_human());
            if test_report.all_passed() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
    }
}

fn default_workspace_output(
    root_dir: &Path,
    pkg_name: &str,
    release: bool,
    artifact_kind: BuildArtifactKind,
    target: Option<&str>,
) -> PathBuf {
    let profile = if release { "release" } else { "debug" };
    let is_windows = target.map_or(cfg!(windows), |triple| triple.contains("windows"));
    let filename = match artifact_kind {
        BuildArtifactKind::ObjectFile => {
            let ext = if is_windows { ".obj" } else { ".o" };
            format!("{pkg_name}{ext}")
        }
        BuildArtifactKind::StaticLibrary => {
            if is_windows {
                format!("{pkg_name}.lib")
            } else {
                format!("lib{pkg_name}.a")
            }
        }
        BuildArtifactKind::Executable => {
            let ext = if is_windows { ".exe" } else { "" };
            format!("{pkg_name}{ext}")
        }
    };
    root_dir.join("target").join(profile).join(filename)
}

struct BuildCache {
    /// The `[native]` settings, set as the build's native plan when the cache is reused.
    plan: pkg::NativePlan,
    output: PathBuf,
    fingerprint: String,
    artifact_kind: BuildArtifactKind,
    runtime: Option<avocet_codegen_cranelift::RuntimeInfo>,
}

#[allow(clippy::too_many_arguments)]
fn workspace_build_cache(
    workspace: &pkg::ResolvedWorkspace,
    plan: &pkg::NativePlan,
    package: Option<&str>,
    output: Option<&Path>,
    target: Option<&str>,
    release: bool,
    emit_obj: bool,
    is_manifest_workspace: bool,
    gpu: GpuBuild,
) -> Option<BuildCache> {
    let mut c_dirs = Vec::new();
    for package in &workspace.packages {
        c_dirs.extend(package_c_import_dirs(package)?);
    }
    let entry = workspace.select_entry_package(package).ok()?;
    let artifact_kind = if emit_obj {
        BuildArtifactKind::ObjectFile
    } else if is_manifest_workspace && !entry.has_main_entry {
        BuildArtifactKind::StaticLibrary
    } else {
        BuildArtifactKind::Executable
    };
    let output = output.map(Path::to_path_buf).unwrap_or_else(|| {
        default_workspace_output(
            &workspace.root_dir,
            &entry.name,
            release,
            artifact_kind,
            target,
        )
    });
    let mut inputs = workspace
        .packages
        .iter()
        .map(|resolved| {
            let checksum = package_content_checksum(resolved)?;
            Some(format!("{}:{}:{checksum}", resolved.name, resolved.version))
        })
        .collect::<Option<Vec<_>>>()?;
    inputs.extend(native_build_inputs(plan, &c_dirs));
    let host_target = parse_native_target_triple(target).is_ok_and(|triple| triple.is_none());
    let runtime = if artifact_kind == BuildArtifactKind::Executable && host_target {
        let runtime = avocet_codegen_cranelift::host_runtime_info(release).ok()?;
        stamp_file(&runtime.path, &mut inputs);
        inputs.push(format!("runtime={}", runtime.description()));
        Some(runtime)
    } else {
        None
    };
    // The stored warnings name source files by absolute path, and checksums do not cover
    // where a package lives: a moved or copied workspace is a miss.
    inputs.push(format!("root={}", workspace.root_dir.display()));
    let fingerprint = build_cache_fingerprint(
        &inputs,
        &entry.name,
        &output,
        target,
        release,
        artifact_kind,
        gpu,
    )?;
    Some(BuildCache {
        plan: plan.clone(),
        output,
        fingerprint,
        artifact_kind,
        runtime,
    })
}

impl BuildCache {
    /// The warnings of the build that wrote the output, when it was built from the same inputs
    /// and has not changed since; `None` otherwise.
    fn current_diagnostics(&self) -> Option<Vec<avocet_diag::Diagnostic>> {
        build_cache_hit(&self.output, &self.fingerprint)
    }

    /// Prepares to use the cached output and sets the native plan used by `run` and runtime-file
    /// copying. Resolution already synchronized the lock under the workspace transaction lock.
    fn reuse(&self) -> Result<(), ExitCode> {
        if let Some(runtime) = &self.runtime {
            profile::note(format!("runtime: {}", runtime.description()));
        }
        if let Ok(mut slot) = NATIVE_PLAN.lock() {
            *slot = Some(self.plan.clone());
        }
        Ok(())
    }
}

/// The verified checksum of a package's contents. Offline resolution does not hash path packages,
/// so theirs is computed here. `None` when a file cannot be read, which turns the build cache off.
fn package_content_checksum(package: &pkg::ResolvedPackage) -> Option<String> {
    if !package.checksum.is_empty() {
        return Some(package.checksum.clone());
    }
    pkg::compute_package_checksum(package.manifest_path.parent()?).ok()
}

/// The directories of a package's sources that import C headers (`use c`). `None` when a
/// source cannot be read, which turns the build cache off.
fn package_c_import_dirs(package: &pkg::ResolvedPackage) -> Option<Vec<PathBuf>> {
    let root = package.manifest_path.parent()?;
    let mut files = Vec::new();
    collect_avo_sources(root, &mut files).ok()?;
    let mut dirs: Vec<PathBuf> = Vec::new();
    for path in files {
        let source = SourceFile::new("", fs::read_to_string(&path).ok()?);
        if avocet_parser::foreign_imports(&source).contains(&avocet_parser::ForeignLang::C)
            && let Some(dir) = path.parent()
            && !dirs.iter().any(|d| d == dir)
        {
            dirs.push(dir.to_path_buf());
        }
    }
    Some(dirs)
}

/// What a workspace build reads besides the packages' manifests and `.avo` files (their
/// checksums): the `[native]` settings with the keys of the libraries built from C sources, the
/// C FFI options, the environment variables that
/// choose tools and search paths, and the size and modification time of every file a `use c`
/// header or the linker can find. Headers are searched recursively under the directories of
/// the sources that import them, the include directories and `AVOCET_C_INCLUDE_PATH`;
/// libraries directly in the library directories.
fn native_build_inputs(plan: &pkg::NativePlan, c_dirs: &[PathBuf]) -> Vec<String> {
    let config = ffi_config();
    let mut inputs = vec![format!("{plan:?}"), format!("{config:?}")];
    for var in [
        "AVOCET_AR",
        "AVOCET_CC",
        "AVOCET_LINKER",
        "AVOCET_LLVM_CLANG",
        "AVOCET_RT_DIR",
        "AVOCET_C_INCLUDE_PATH",
        "AVOCET_WASM_HEAP_STATS",
    ] {
        inputs.push(format!("{var}={:?}", std::env::var_os(var)));
    }
    let env_dirs: Vec<PathBuf> = std::env::var_os("AVOCET_C_INCLUDE_PATH")
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default();
    let header_dirs = plan
        .include_dirs
        .iter()
        .map(|d| &d.value)
        .chain(&config.include_dirs)
        .chain(&env_dirs)
        .chain(c_dirs);
    for dir in header_dirs {
        stamp_dir(dir, true, &mut inputs);
    }
    for dir in plan
        .lib_dirs
        .iter()
        .map(|d| &d.value)
        .chain(&config.link.lib_dirs)
    {
        stamp_dir(dir, false, &mut inputs);
    }
    for file in &plan.runtime_files {
        stamp_file(&file.value, &mut inputs);
    }
    inputs
}

fn stamp_dir(dir: &Path, recursive: bool, inputs: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        inputs.push(format!("{} missing", dir.display()));
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            let artifact = path
                .file_name()
                .is_some_and(|name| name == "target" || name == ".git" || name == ".avocet");
            if recursive && !artifact {
                stamp_dir(&path, true, inputs);
            }
        } else {
            stamp_file(&path, inputs);
        }
    }
}

fn stamp_file(path: &Path, inputs: &mut Vec<String>) {
    match fs::metadata(path) {
        Ok(meta) => inputs.push(format!(
            "{} {} {:?}",
            path.display(),
            meta.len(),
            meta.modified().ok()
        )),
        Err(_) => inputs.push(format!("{} missing", path.display())),
    }
}

fn build_cache_fingerprint(
    inputs: &[String],
    package: &str,
    output: &Path,
    target: Option<&str>,
    release: bool,
    artifact_kind: BuildArtifactKind,
    gpu: GpuBuild,
) -> Option<String> {
    use std::hash::{Hash, Hasher};
    let executable = std::env::current_exe().ok()?;
    let metadata = fs::metadata(executable).ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    "avocet-cli-build-cache-v12-stdlib-bodies".hash(&mut hasher);
    avocet_hir::stdlib::catalog()
        .fingerprint()
        .hash(&mut hasher);
    inputs.hash(&mut hasher);
    package.hash(&mut hasher);
    output.hash(&mut hasher);
    target.hash(&mut hasher);
    release.hash(&mut hasher);
    ALLOW_CRANELIFT_FALLBACK
        .load(Ordering::Relaxed)
        .hash(&mut hasher);
    std::env::var("AVOCET_TEST_CRANELIFT_FNS")
        .ok()
        .hash(&mut hasher);
    artifact_kind.hash(&mut hasher);
    gpu.fat.hash(&mut hasher);
    gpu.strict_gpu.hash(&mut hasher);
    metadata.len().hash(&mut hasher);
    metadata.modified().ok()?.hash(&mut hasher);
    Some(format!("{:016x}", hasher.finish()))
}

fn cache_marker(output: &Path) -> PathBuf {
    let mut path = output.as_os_str().to_os_string();
    path.push(".avocet-cache");
    PathBuf::from(path)
}

fn output_fingerprint(path: &Path) -> Option<String> {
    use std::hash::Hasher;
    let bytes = fs::read(path).ok()?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    hasher.write(&bytes);
    Some(format!("{:016x}", hasher.finish()))
}

/// The version of the `.avocet-cache` marker. A marker of another version, or one that does
/// not parse, is a miss that the next build overwrites (DESIGN-TOOL-005).
const BUILD_CACHE_FORMAT: u64 = 5;

/// The warnings stored with `output` when its marker names `fingerprint`, Python stubs that a
/// search still finds unchanged, and the output's current contents; `None` on any mismatch.
fn build_cache_hit(output: &Path, fingerprint: &str) -> Option<Vec<avocet_diag::Diagnostic>> {
    if !output.is_file() {
        return None;
    }
    let content = fs::read_to_string(cache_marker(output)).ok()?;
    let marker: serde_json::Value = serde_json::from_str(&content).ok()?;
    if marker["format"].as_u64() != Some(BUILD_CACHE_FORMAT)
        || marker["fingerprint"].as_str() != Some(fingerprint)
        || marker["output"].as_str() != output_fingerprint(output).as_deref()
    {
        return None;
    }
    let py_stubs: Vec<avocet_ffi::PyStubSearch> =
        serde_json::from_value(marker["py_stubs"].clone()).ok()?;
    if !py_stubs.iter().all(avocet_ffi::PyStubSearch::is_current) {
        return None;
    }
    serde_json::from_value(marker["diagnostics"].clone()).ok()
}

/// Records that `output` was built from the inputs behind `fingerprint` and `py_stubs` with
/// `diagnostics` (warnings only: a build with errors writes no output). A stub path that JSON
/// cannot hold leaves the output without a marker, so the next build is a miss.
fn write_build_cache(
    output: &Path,
    fingerprint: &str,
    py_stubs: &[avocet_ffi::PyStubSearch],
    diagnostics: &[avocet_diag::Diagnostic],
) {
    let Ok(py_stubs) = serde_json::to_value(py_stubs) else {
        return;
    };
    let Some(binary_fingerprint) = output_fingerprint(output) else {
        return;
    };
    let marker = serde_json::json!({
        "format": BUILD_CACHE_FORMAT,
        "fingerprint": fingerprint,
        "output": binary_fingerprint,
        "py_stubs": py_stubs,
        "diagnostics": diagnostics,
    });
    let _ = fs::write(cache_marker(output), format!("{marker}\n"));
}

#[allow(clippy::too_many_arguments)]
fn run_build_dispatch(
    file: Option<&Path>,
    manifest_path: Option<&Path>,
    package: Option<&str>,
    output: Option<&Path>,
    target: Option<&str>,
    release: bool,
    emit_obj: bool,
    gpu: GpuBuild,
    emit_llvm_ir: Option<&Path>,
    emit_wit: Option<&Path>,
    error_format: ErrorFormat,
) -> ExitCode {
    if gpu.enabled() && is_wasm_target(target) {
        eprintln!("error: GPU fat builds require a native target");
        return ExitCode::from(2);
    }
    match resolve_target_input(file, manifest_path) {
        Ok(TargetInput::SingleFile(p)) => {
            if is_wasm_target(target) {
                return run_wasm_build(&p, output, emit_llvm_ir, emit_wit, error_format);
            }
            let cross_triple = match parse_native_target_triple(target) {
                Ok(t) => t,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
            };
            let opts = BuildOptions {
                release,
                output_path: output
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| default_build_output(&p, emit_obj)),
                artifact_kind: if emit_obj {
                    BuildArtifactKind::ObjectFile
                } else {
                    BuildArtifactKind::Executable
                },
                target_triple: cross_triple,
                ffi: ffi_link_options(),
                native_exports: None,
                object_cache: None,
            };
            run_build(&p, &opts, release, gpu, emit_llvm_ir, error_format)
        }
        Ok(TargetInput::Workspace(mp)) => {
            let workspace = match &mp {
                WorkspaceInput::Manifest(manifest_path) => {
                    match resolve_workspace_cli(manifest_path) {
                        Ok(workspace) => workspace,
                        Err(error) => {
                            eprintln!("error: {error}");
                            return ExitCode::from(2);
                        }
                    }
                }
                WorkspaceInput::Resolved(workspace) | WorkspaceInput::Siblings(_, workspace) => {
                    (**workspace).clone()
                }
            };
            let is_manifest_workspace = mp.single_file().is_none();
            let builds = if emit_obj {
                NativeBuilds::CheckOnly
            } else {
                NativeBuilds::Build { release }
            };
            let plan = match resolve_native_plan(&workspace, builds) {
                Ok(plan) => plan,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
            };
            let cache = if !is_wasm_target(target) && emit_llvm_ir.is_none() {
                profile::stage("build cache", || {
                    workspace_build_cache(
                        &workspace,
                        &plan,
                        package,
                        output,
                        target,
                        release,
                        emit_obj,
                        is_manifest_workspace,
                        gpu,
                    )
                    .map(|cache| (cache.current_diagnostics(), cache))
                })
            } else {
                None
            };
            if let Some((Some(diagnostics), cached)) = cache {
                // The cached build's warnings, as that build reported them.
                if let Err(code) = cached.reuse() {
                    return code;
                }
                if cached.artifact_kind == BuildArtifactKind::Executable
                    && let Err(err) = copy_runtime_files(&cached.output)
                {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
                match error_format {
                    ErrorFormat::Human => {
                        print_build_warnings(&diagnostics, error_format);
                        println!(
                            "Reused cached [{}] build {}",
                            if release { "release" } else { "debug" },
                            cached.output.display()
                        );
                        print_summary_lines(&built_library_lines(cached.artifact_kind));
                        print_profile();
                    }
                    ErrorFormat::AiJson => report_built(diagnostics, error_format),
                }
                return ExitCode::SUCCESS;
            }
            let cache = cache.map(|(_, cache)| cache);
            let compiled = match compile_workspace_to_mir(
                &WorkspaceInput::Resolved(Box::new(workspace)),
                None,
                NativeBuilds::Done(plan),
                is_wasm_target(target),
            ) {
                Ok(c) => c,
                Err(failure) => return failure.report(error_format),
            };
            let mut warnings = compiled.diagnostics.clone();
            let entry_pkg = match compiled.workspace.select_entry_package(package) {
                Ok(p) => p,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
            };
            let entry_mod = compiled
                .modules
                .iter()
                .find(|m| m.module.name == entry_pkg.module_name)
                .expect("entry package present");
            if is_wasm_target(target) {
                let out_path = output.map(Path::to_path_buf).unwrap_or_else(|| {
                    compiled
                        .workspace
                        .root_dir
                        .join("target")
                        .join("wasm32-wasip2")
                        .join(format!("{}.wasm", entry_pkg.name))
                });
                #[cfg(feature = "mlir")]
                let linked = {
                    let entry_idx = compiled
                        .modules
                        .iter()
                        .position(|m| std::ptr::eq(m, entry_mod))
                        .expect("entry module present");
                    match avocet_codegen_mlir::wasm_link::link_wasm_modules(
                        entry_idx,
                        &compiled.programs(),
                    ) {
                        Ok(linked) => linked,
                        Err(err) => {
                            eprintln!("error: WebAssembly (wasm32-wasip2) linking failed: {err}");
                            return ExitCode::from(2);
                        }
                    }
                };
                #[cfg(feature = "mlir")]
                let (mir, imported) = (&linked.program, compiled.linked_bodies(&linked));
                #[cfg(not(feature = "mlir"))]
                let (mir, imported) = (&entry_mod.mir, Vec::new());
                #[cfg(feature = "mlir")]
                {
                    let module_sources: HashMap<&str, &SourceFile> = compiled
                        .modules
                        .iter()
                        .map(|m| (m.module.name.as_str(), &m.source))
                        .collect();
                    let diagnostics =
                        wit_interface_diagnostics(&entry_mod.source, &module_sources, mir);
                    if !diagnostics.is_empty() {
                        return report_failure(warnings, diagnostics, error_format);
                    }
                }
                let target_diagnostics =
                    linked_target_diagnostics(&entry_mod.source, mir, &imported);
                if !target_diagnostics.is_empty() {
                    return report_failure(warnings, target_diagnostics, error_format);
                }
                print_build_warnings(&warnings, error_format);
                return emit_wasm_artifacts(
                    &entry_mod.module.path,
                    mir,
                    &imported,
                    &out_path,
                    emit_llvm_ir,
                    emit_wit,
                    warnings,
                    error_format,
                );
            }
            let entry_has_main = entry_mod.mir.functions.iter().any(|f| f.sig.name == "main");
            let artifact_kind = if emit_obj {
                BuildArtifactKind::ObjectFile
            } else if is_manifest_workspace && !entry_has_main {
                BuildArtifactKind::StaticLibrary
            } else {
                BuildArtifactKind::Executable
            };
            let output_path =
                output
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| match mp.single_file() {
                        Some(entry) => default_build_output(entry, emit_obj),
                        None => default_workspace_output(
                            &compiled.workspace.root_dir,
                            &entry_pkg.name,
                            release,
                            artifact_kind,
                            target,
                        ),
                    });

            let project_mirs: Vec<(String, &avocet_mir::MirProgram)> = compiled
                .modules
                .iter()
                .map(|m| (m.module.name.clone(), &m.mir))
                .collect();
            let cross_triple = match parse_native_target_triple(target) {
                Ok(t) => t,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
            };
            // An explicit native target skips the native check; its Cranelift objects then
            // find their exports themselves, and LLVM is not used.
            let mut exports = None;
            if cross_triple.is_none() {
                let selection = compiled.native_selection();
                if has_errors(&selection.diagnostics) {
                    return report_failure(warnings, selection.diagnostics, error_format);
                }
                warnings.extend(selection.diagnostics);
                exports = Some(selection.exports);
            }
            print_build_warnings(&warnings, error_format);
            let native_exports: std::collections::HashSet<String> =
                exports.iter().flat_map(|e| e.keys().cloned()).collect();
            let opts = BuildOptions {
                release,
                output_path,
                artifact_kind,
                target_triple: cross_triple,
                ffi: ffi_link_options(),
                native_exports: exports,
                object_cache: Some(cranelift_cache_dir(&compiled.workspace.root_dir, release)),
            };
            let build = profile::stage("codegen", || {
                build_project_with_profile(
                    (&entry_mod.module.path, &entry_mod.mir),
                    WorkspaceModules {
                        modules: &project_mirs,
                        entry: &entry_pkg.module_name,
                        native_exports: &native_exports,
                        llvm_cache: Some(&llvm_cache_dir(&compiled.workspace.root_dir)),
                    },
                    &opts,
                    release,
                    gpu,
                    emit_llvm_ir,
                )
            });
            match build {
                Ok((report, mut backend)) => {
                    backend.extend(built_library_lines(artifact_kind));
                    if artifact_kind == BuildArtifactKind::Executable
                        && let Err(err) = profile::stage("copy runtime files", || {
                            copy_runtime_files(&report.output_path)
                        })
                    {
                        eprintln!("error: {err}");
                        return ExitCode::from(2);
                    }
                    if let Some(cached) = &cache
                        && cached.artifact_kind == artifact_kind
                        && cached.output == report.output_path
                    {
                        profile::stage("write build cache", || {
                            write_build_cache(
                                &report.output_path,
                                &cached.fingerprint,
                                &compiled.py_stubs,
                                &warnings,
                            )
                        });
                    }
                    match error_format {
                        ErrorFormat::AiJson => report_built(warnings, error_format),
                        ErrorFormat::Human => {
                            let profile = if release { "release" } else { "debug" };
                            print_built(
                                profile,
                                &report,
                                artifact_kind,
                                Some(compiled.workspace.packages.len()),
                                &backend,
                            );
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("error: workspace AOT build failed: {err}");
                    if artifact_kind == BuildArtifactKind::Executable
                        && !err.contains("no 'fn main()'")
                    {
                        native_failure_note();
                    }
                    ExitCode::from(2)
                }
            }
        }
        Err(code) => code,
    }
}

fn run_aot_dispatch(
    file: Option<&Path>,
    manifest_path: Option<&Path>,
    package: Option<&str>,
    release: bool,
    gpu: GpuBuild,
    error_format: ErrorFormat,
    args: &[String],
) -> ExitCode {
    match resolve_target_input(file, manifest_path) {
        Ok(TargetInput::SingleFile(p)) => run_aot(&p, release, gpu, error_format, args),
        Ok(TargetInput::Workspace(mp)) => {
            // `run` builds where `build` does and shares its cache.
            let workspace = match &mp {
                WorkspaceInput::Manifest(manifest_path) => {
                    match resolve_workspace_cli(manifest_path) {
                        Ok(workspace) => workspace,
                        Err(error) => {
                            eprintln!("error: {error}");
                            return ExitCode::from(2);
                        }
                    }
                }
                WorkspaceInput::Resolved(workspace) | WorkspaceInput::Siblings(_, workspace) => {
                    (**workspace).clone()
                }
            };
            let is_manifest_workspace = mp.single_file().is_none();
            let selected_entry = match workspace.select_entry_package(package) {
                Ok(p) => p,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
            };
            if is_manifest_workspace && !selected_entry.has_main_entry {
                eprintln!(
                    "error: cannot run library package '{}': no 'fn main()' entry point found (use `avocet build` to build the library)",
                    selected_entry.name
                );
                return ExitCode::from(2);
            }
            let plan = match resolve_native_plan(&workspace, NativeBuilds::Build { release }) {
                Ok(plan) => plan,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
            };
            let cache = profile::stage("build cache", || {
                workspace_build_cache(
                    &workspace,
                    &plan,
                    package,
                    None,
                    None,
                    release,
                    false,
                    is_manifest_workspace,
                    gpu,
                )
                .map(|cache| (cache.current_diagnostics(), cache))
            });
            if let Some((Some(diagnostics), cached)) = cache {
                if let Err(code) = cached.reuse() {
                    return code;
                }
                if let Err(err) = copy_runtime_files(&cached.output) {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
                if let Err(code) = report_run_warnings(diagnostics, error_format) {
                    return code;
                }
                return run_exit_code(execute_built(&cached.output, args, true));
            }
            let cache = cache.map(|(_, cache)| cache);
            let compiled = match compile_workspace_to_mir(
                &WorkspaceInput::Resolved(Box::new(workspace)),
                None,
                NativeBuilds::Done(plan),
                false,
            ) {
                Ok(c) => c,
                Err(failure) => return failure.report(error_format),
            };
            let mut warnings = compiled.diagnostics.clone();
            let selection = compiled.native_selection();
            if has_errors(&selection.diagnostics) {
                return report_failure(warnings, selection.diagnostics, error_format);
            }
            warnings.extend(selection.diagnostics);
            let native_exports = selection.exports.keys().cloned().collect();
            let entry_pkg = match compiled.workspace.select_entry_package(package) {
                Ok(p) => p,
                Err(err) => {
                    eprintln!("error: {err}");
                    return ExitCode::from(2);
                }
            };
            let entry_mod = compiled
                .modules
                .iter()
                .find(|m| m.module.name == entry_pkg.module_name)
                .expect("entry package present");
            if is_manifest_workspace
                && !entry_mod.mir.functions.iter().any(|f| f.sig.name == "main")
            {
                eprintln!(
                    "error: cannot run library package '{}': no 'fn main()' entry point found (use `avocet build` to build the library)",
                    entry_pkg.name
                );
                return ExitCode::from(2);
            }
            let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            // With a cache, the program is linked next to the cached output and renamed over
            // it, so a program another `run` is executing is never written to.
            let tmp_exe = match &cache {
                Some(cached) => {
                    let name = cached
                        .output
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy();
                    cached.output.with_file_name(format!(".{pid}-{seq}-{name}"))
                }
                None => {
                    let ext = if cfg!(windows) { ".exe" } else { "" };
                    std::env::temp_dir().join(format!("avocet_ws_run_{pid}_{seq}{ext}"))
                }
            };
            let project_mirs: Vec<(String, &avocet_mir::MirProgram)> = compiled
                .modules
                .iter()
                .map(|m| (m.module.name.clone(), &m.mir))
                .collect();
            let opts = BuildOptions {
                release,
                output_path: tmp_exe.clone(),
                artifact_kind: BuildArtifactKind::Executable,
                target_triple: None,
                ffi: ffi_link_options(),
                native_exports: Some(selection.exports),
                object_cache: Some(cranelift_cache_dir(&compiled.workspace.root_dir, release)),
            };
            if let Err(err) = profile::stage("codegen", || {
                build_project_with_profile(
                    (&entry_mod.module.path, &entry_mod.mir),
                    WorkspaceModules {
                        modules: &project_mirs,
                        entry: &entry_pkg.module_name,
                        native_exports: &native_exports,
                        llvm_cache: Some(&llvm_cache_dir(&compiled.workspace.root_dir)),
                    },
                    &opts,
                    release,
                    gpu,
                    None,
                )
            }) {
                let _ = fs::remove_file(&tmp_exe);
                eprintln!("error: workspace AOT build failed: {err}");
                if !err.contains("no 'fn main()'") {
                    native_failure_note();
                }
                return ExitCode::from(2);
            }

            // Without a cache, or when the output cannot be replaced (a running program on
            // Windows), the program runs from its temporary path and is removed afterwards.
            let installed = cache
                .as_ref()
                .filter(|cached| fs::rename(&tmp_exe, &cached.output).is_ok());
            let status = match installed {
                Some(cached) => {
                    // Like `build`, so the program also starts without `run`.
                    if let Err(err) =
                        profile::stage("copy runtime files", || copy_runtime_files(&cached.output))
                    {
                        eprintln!("error: {err}");
                        return ExitCode::from(2);
                    }
                    profile::stage("write build cache", || {
                        write_build_cache(
                            &cached.output,
                            &cached.fingerprint,
                            &compiled.py_stubs,
                            &warnings,
                        )
                    });
                    if let Err(code) = report_run_warnings(warnings, error_format) {
                        return code;
                    }
                    execute_built(&cached.output, args, true)
                }
                None => {
                    // Next to the output of an earlier build, the program would load the
                    // libraries of that build.
                    if cache.is_some()
                        && let Err(err) = copy_runtime_files(&tmp_exe)
                    {
                        let _ = fs::remove_file(&tmp_exe);
                        eprintln!("error: {err}");
                        return ExitCode::from(2);
                    }
                    if let Err(code) = report_run_warnings(warnings, error_format) {
                        let _ = fs::remove_file(&tmp_exe);
                        return code;
                    }
                    execute_built(&tmp_exe, args, false)
                }
            };
            run_exit_code(status)
        }
        Err(code) => code,
    }
}

/// Describes a Windows NTSTATUS abnormal exit code (`0xC0000000..=0xCFFFFFFF`, excluding
/// user-initiated `STATUS_CONTROL_C_EXIT`) so `avocet run` does not silently collapse
/// loader failures or runtime exceptions into exit code 1.
fn windows_ntstatus_diagnostic(code: i32) -> Option<String> {
    let raw = code as u32;
    if !(0xC000_0000..=0xCFFF_FFFF).contains(&raw) || raw == 0xC000_013A {
        return None;
    }
    let detail = match raw {
        0xC000_0135 => {
            "STATUS_DLL_NOT_FOUND: a required DLL or one of its dependencies could not be found"
        }
        0xC000_0138 => "STATUS_ORDINAL_NOT_FOUND: a required DLL export ordinal could not be found",
        0xC000_0139 => {
            "STATUS_ENTRYPOINT_NOT_FOUND: a required procedure entry point could not be found in a DLL"
        }
        0xC000_0142 => "STATUS_DLL_INIT_FAILED: a DLL initialization routine failed",
        0xC000_007B => {
            "STATUS_INVALID_IMAGE_FORMAT: invalid executable or DLL image format (e.g., architecture mismatch)"
        }
        0xC000_0005 => "STATUS_ACCESS_VIOLATION: invalid memory access",
        0xC000_001D => "STATUS_ILLEGAL_INSTRUCTION: illegal CPU instruction",
        0xC000_0094 => "STATUS_INTEGER_DIVIDE_BY_ZERO: integer division by zero",
        0xC000_0095 => "STATUS_INTEGER_OVERFLOW: integer overflow",
        0xC000_00FD => "STATUS_STACK_OVERFLOW: stack overflow",
        0xC000_0374 => "STATUS_HEAP_CORRUPTION: heap corruption detected",
        0xC000_0409 => "STATUS_STACK_BUFFER_OVERRUN: stack buffer overrun / fast-fail exception",
        _ => "Windows NTSTATUS exception",
    };
    Some(format!(
        "program terminated abnormally with Windows NTSTATUS 0x{raw:08X} ({detail})"
    ))
}

fn format_verbose_exit_code(status: &std::process::ExitStatus) -> String {
    match status.code() {
        Some(code) if code < 0 => format!("exit code: {code} (0x{:08X})", code as u32),
        Some(code) => format!("exit code: {code}"),
        None => {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                if let Some(signal) = status.signal() {
                    return format!("exit code: terminated by signal {signal}");
                }
            }
            "exit code: unknown".to_string()
        }
    }
}

/// The exit code of `run`: the program's own, or 2 when it could not be started.
fn run_exit_code(status: io::Result<std::process::ExitStatus>) -> ExitCode {
    match status {
        Ok(st) => {
            if !st.success()
                && cfg!(windows)
                && let Some(code) = st.code()
                && let Some(message) = windows_ntstatus_diagnostic(code)
            {
                eprintln!("error: {message}");
                native_failure_note();
            }
            if VERBOSE.load(Ordering::Relaxed) {
                eprintln!("{}", format_verbose_exit_code(&st));
            }
            if st.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(st.code().unwrap_or(1).clamp(1, 255) as u8)
            }
        }
        Err(err) => {
            eprintln!("error: failed to execute built binary: {err}");
            ExitCode::from(2)
        }
    }
}

fn run_mcp(transport: McpTransport, bind: &str, workspace: Option<&Path>) -> ExitCode {
    avocet_rt::sys::disable_program_stdin();
    let mut server = avocet_mcp::McpServer::new();
    if let Some(ws) = workspace
        && let Err(err) = server.load_workspace_dir(ws)
    {
        eprintln!("error: failed to index workspace '{}': {err}", ws.display());
        return ExitCode::from(2);
    }

    match transport {
        McpTransport::Stdio => {
            let stdin = io::stdin();
            let stdout = io::stdout();
            if let Err(err) = server.serve_stdio(stdin.lock(), stdout.lock()) {
                eprintln!("error: MCP stdio server exited with error: {err}");
                return ExitCode::from(2);
            }
            ExitCode::SUCCESS
        }
        McpTransport::Http => {
            eprintln!("avocet mcp (Streamable HTTP) listening on http://{bind}/mcp");
            if let Err(err) = server.serve_http(bind) {
                eprintln!("error: MCP HTTP server exited with error: {err}");
                return ExitCode::from(2);
            }
            ExitCode::SUCCESS
        }
    }
}

fn run_lsp(workspace: Option<&Path>) -> ExitCode {
    avocet_rt::sys::disable_program_stdin();
    let mut server = avocet_lsp::LspServer::new();
    if let Some(ws) = workspace
        && let Err(err) = server.load_workspace_dir(ws)
    {
        eprintln!("error: failed to index workspace '{}': {err}", ws.display());
        return ExitCode::from(2);
    }
    let stdin = io::stdin();
    let stdout = io::stdout();
    if let Err(err) = server.serve_stdio(stdin.lock(), stdout.lock()) {
        eprintln!("error: LSP stdio server exited with error: {err}");
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}

fn load_source(path: &Path) -> Result<SourceFile, ExitCode> {
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("error: failed to read '{}': {err}", path.display());
            return Err(ExitCode::from(2));
        }
    };
    let display_name = path.to_string_lossy().replace('\\', "/");
    Ok(SourceFile::new(display_name, content))
}

fn emit_report(report: &AiJsonReport, error_format: ErrorFormat) -> ExitCode {
    match error_format {
        ErrorFormat::AiJson => match report.to_json_pretty() {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("error: failed to serialize AI-JSON report: {err}");
                return ExitCode::from(2);
            }
        },
        ErrorFormat::Human => {
            println!("{}", report.format_human());
        }
    }

    if report.status == ReportStatus::Error {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(feature = "mlir")]
/// Locates the source span of a function or method named in a WASM lowering error line
/// (`"... (in 'foo') ..."` or `"foo: ..."`).
fn wasm_error_span(mir: &avocet_mir::MirProgram, line: &str) -> Option<avocet_diag::ByteSpan> {
    if let Some(name) = wasm_error_function(line) {
        if let Some(f) = mir
            .functions
            .iter()
            .find(|f| f.sig.name == name || f.cfg.name == name)
        {
            return Some(f.sig.span);
        }
        for imp in &mir.impls {
            if let Some(m) = imp.methods.iter().find(|m| {
                m.sig.name == name
                    || m.cfg.name == name
                    || format!("{}.{}", imp.target_type, m.sig.name) == name
            }) {
                return Some(m.sig.span);
            }
        }
    }
    None
}

/// The function or method a WASM lowering error line names.
#[cfg(feature = "mlir")]
fn wasm_error_function(line: &str) -> Option<&str> {
    line.split_once("(in '")
        .or_else(|| line.split_once("in '@"))
        .and_then(|(_, rest)| rest.split_once('\''))
        .map(|(name, _)| name)
        .or_else(|| {
            line.split_once(": ")
                .map(|(head, _)| head.trim())
                .filter(|head| !head.contains(' ') || head.starts_with('<'))
        })
}

#[cfg(feature = "mlir")]
fn wit_export_diagnostics(
    source: &SourceFile,
    mir: &avocet_mir::MirProgram,
) -> Vec<avocet_diag::Diagnostic> {
    use avocet_diag::{Diagnostic, Patch, SpanRole};
    avocet_codegen_mlir::wit::wit_export_errors(mir)
        .into_iter()
        .map(|err| {
            let (label, title, hint) = if err.private_field {
                (
                    "exposes a private field to the host",
                    "Mark every field 'pub' or keep the struct out of the WIT interface",
                    "The host can read and set every field of a WIT record. To pass a value that keeps its private fields, convert it to a struct whose fields are all public.",
                )
            } else {
                (
                    "not supported by target 'wasm32-wasip2'",
                    "Use a native target or supported WASM constructs",
                    "This construct is not supported by wasm32-wasip2 yet. Check docs/reference/target-support.md for the supported WASM subset.",
                )
            };
            Diagnostic::builder(
                avocet_diag::ErrorCode::E4017,
                format!(
                    "Target 'wasm32-wasip2' cannot lower this module: {}",
                    err.message
                ),
            )
            .with_span(source.diagnostic_span(
                err.span,
                SpanRole::Primary,
                Some(label.to_string()),
                true,
            ))
            .with_patch(Patch::review_unsupported_operation(title, hint))
            .build()
        })
        .collect()
}

#[cfg(feature = "mlir")]
fn wit_collision_diagnostics(
    source: &SourceFile,
    module_sources: &HashMap<&str, &SourceFile>,
    mir: &avocet_mir::MirProgram,
) -> Vec<avocet_diag::Diagnostic> {
    use avocet_diag::{Diagnostic, Patch, SpanRole};
    fn span(
        source: &SourceFile,
        module_sources: &HashMap<&str, &SourceFile>,
        origin: &avocet_codegen_mlir::wit::WitNameOrigin,
        role: SpanRole,
    ) -> avocet_diag::DiagnosticSpan {
        let label = Some(format!("'{}'", origin.name));
        if let Some(builtin) = origin.builtin {
            let catalog = avocet_hir::stdlib::catalog();
            let ty = catalog.std_type(builtin).expect("a declared type");
            let modules = catalog.modules();
            let module = modules.iter().find(|m| m.name == ty.module);
            let builtin_source = &module.expect("the module of a type").source;
            let name = builtin.rsplit('.').next().expect("a name has a part");
            let declaration = builtin_source.slice(ty.span);
            let keyword = declaration
                .find(&format!("struct {name}"))
                .expect("built-in struct declaration");
            let start = ty.span.start + keyword + "struct ".len();
            return builtin_source.diagnostic_span(
                avocet_diag::ByteSpan::new(start, start + name.len()),
                role,
                label,
                true,
            );
        }
        let target_source = origin
            .module
            .as_deref()
            .and_then(|module| module_sources.get(module).copied())
            .unwrap_or(source);
        target_source.diagnostic_span(origin.span, role, label, true)
    }
    avocet_codegen_mlir::wit::wit_name_collisions(mir)
        .into_iter()
        .map(|c| {
            Diagnostic::builder(
                avocet_diag::ErrorCode::E4027,
                format!(
                    "WIT name '{}' is shared by '{}' and '{}'",
                    c.wit_name, c.first.name, c.second.name
                ),
            )
            .with_span(span(source, module_sources, &c.second, SpanRole::Primary))
            .with_span(span(source, module_sources, &c.first, SpanRole::Conflict))
            .with_patch(Patch::review_unsupported_operation(
                "Rename one declaration",
                "Choose a name that produces a different WIT identifier.",
            ))
            .build()
        })
        .collect()
}

#[cfg(feature = "mlir")]
fn wit_interface_diagnostics(
    source: &SourceFile,
    module_sources: &HashMap<&str, &SourceFile>,
    mir: &avocet_mir::MirProgram,
) -> Vec<avocet_diag::Diagnostic> {
    let export_errors = wit_export_diagnostics(source, mir);
    if !export_errors.is_empty() {
        return export_errors;
    }
    wit_collision_diagnostics(source, module_sources, mir)
}

/// `wasm_target_diagnostics` of a program linked from several modules, each body at its source.
fn linked_target_diagnostics(
    source: &SourceFile,
    mir: &avocet_mir::MirProgram,
    imported: &[LinkedBody<'_>],
) -> Vec<avocet_diag::Diagnostic> {
    let only = |mir: &avocet_mir::MirProgram, keep: &dyn Fn(&str) -> bool| {
        let mut mir = mir.clone();
        mir.functions.retain(|f| keep(&f.cfg.name));
        for imp in &mut mir.impls {
            imp.methods.retain(|m| keep(&m.cfg.name));
        }
        mir
    };
    if imported.is_empty() {
        return avocet_mir::codegen_support::wasm_target_diagnostics(source, mir);
    }
    let own = only(mir, &|name| imported.iter().all(|body| body.name != name));
    let mut diagnostics = avocet_mir::codegen_support::wasm_target_diagnostics(source, &own);
    for bodies in imported.chunk_by(|a, b| std::ptr::eq(a.module, b.module)) {
        let module = bodies[0].module;
        let mut reached = only(&module.mir, &|name| {
            bodies.iter().any(|body| body.original == name)
        });
        reached.tests.clear();
        diagnostics.extend(avocet_mir::codegen_support::wasm_target_diagnostics(
            &module.source,
            &reached,
        ));
    }
    diagnostics
}

/// The `E4017`s of a failed WASM lowering, one for each line of `err`, at the body it names.
#[cfg(feature = "mlir")]
fn wasm_lowering_diagnostics(
    err: &str,
    source: &SourceFile,
    mir: &avocet_mir::MirProgram,
    imported: &[LinkedBody<'_>],
) -> Vec<avocet_diag::Diagnostic> {
    err.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let name = wasm_error_function(line);
            let (source, mir, line) = match imported.iter().find(|f| Some(f.name.as_str()) == name)
            {
                Some(f) => (
                    &f.module.source,
                    &f.module.mir,
                    line.replacen(&f.name, &f.original, 1),
                ),
                None => (source, mir, line.to_string()),
            };
            let shown = match wasm_error_function(&line) {
                Some(name) => {
                    line.replacen(name, &avocet_mir::contracts::source_function(name), 1)
                }
                None => line.clone(),
            };
            avocet_diag::Diagnostic::builder(
                avocet_diag::ErrorCode::E4017,
                format!("Target 'wasm32-wasip2' cannot lower this module: {shown}"),
            )
            .with_span(source.diagnostic_span(
                wasm_error_span(mir, &line).unwrap_or(avocet_diag::ByteSpan::new(0, 0)),
                avocet_diag::SpanRole::Primary,
                Some("not supported by target 'wasm32-wasip2'".to_string()),
                true,
            ))
            .with_patch(avocet_diag::Patch::review_unsupported_operation(
                "Use a native target or supported WASM constructs",
                "This construct is not supported by wasm32-wasip2 yet. Check docs/reference/target-support.md for the supported WASM subset.",
            ))
            .build()
        })
        .collect()
}

#[cfg(feature = "mlir")]
fn wasm_lowering_has_locations(
    err: &str,
    mir: &avocet_mir::MirProgram,
    imported: &[LinkedBody<'_>],
) -> bool {
    err.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .all(|line| {
            if let Some(body) = imported
                .iter()
                .find(|f| Some(f.name.as_str()) == wasm_error_function(line))
            {
                wasm_error_span(
                    &body.module.mir,
                    &line.replacen(&body.name, &body.original, 1),
                )
                .is_some()
            } else {
                wasm_error_span(mir, line).is_some()
            }
        })
        && !err.trim().is_empty()
}

/// Validates a lowered MIR module against the `wasm32-wasip2` target, combining span-level
/// `wasm_target_diagnostics` with the full WASM lowering and WIT check (TOOL-4). `imported` are
/// the bodies of other modules linked into `mir`.
fn wasm_check_diagnostics(
    source: &SourceFile,
    module_sources: &HashMap<&str, &SourceFile>,
    mir: &avocet_mir::MirProgram,
    imported: &[LinkedBody<'_>],
    mod_name: &str,
    export_interface: bool,
) -> Result<Vec<avocet_diag::Diagnostic>, ExitCode> {
    #[cfg(feature = "mlir")]
    {
        let diagnostics = if export_interface {
            wit_interface_diagnostics(source, module_sources, mir)
        } else {
            Vec::new()
        };
        if !diagnostics.is_empty() {
            return Ok(diagnostics);
        }
    }
    let target_diagnostics = linked_target_diagnostics(source, mir, imported);
    if !target_diagnostics.is_empty() {
        return Ok(target_diagnostics);
    }
    #[cfg(feature = "mlir")]
    {
        let opts = avocet_codegen_mlir::MlirLowerOptions {
            module_name: mod_name.to_string(),
            include_tests: false,
        };
        let result = if export_interface {
            avocet_codegen_mlir::check_wasm_component(mir, &opts)
        } else {
            avocet_codegen_mlir::check_wasm_module_without_exports(mir, &opts)
        };
        if let Err(err) = result {
            return Ok(wasm_lowering_diagnostics(&err, source, mir, imported));
        }
        Ok(Vec::new())
    }
    #[cfg(not(feature = "mlir"))]
    {
        let _ = (module_sources, mod_name, export_interface);
        eprintln!(
            "error: WebAssembly target checking requires building `avocet-cli` with `--features mlir`."
        );
        Err(ExitCode::from(2))
    }
}

fn run_check(path: &Path, wasm: bool, error_format: ErrorFormat, dump_mir: bool) -> ExitCode {
    let source = match load_source(path) {
        Ok(s) => s,
        Err(code) => return code,
    };

    let parsed = avocet_parser::parse(&source);
    let mut diagnostics = parsed.diagnostics;
    let mut mir_dump = None;

    if diagnostics.is_empty() {
        let hir = lower_hir(&source, &parsed.program);
        diagnostics.extend(hir.diagnostics);

        let mir = if wasm {
            avocet_mir::lower_and_check_for_wasm(&source, &hir.program)
        } else {
            avocet_mir::lower_and_check_for_codegen(&source, &hir.program)
        };
        diagnostics.extend(mir.diagnostics);
        if !has_errors(&diagnostics) {
            if wasm {
                let mod_name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("avocet_module");
                match wasm_check_diagnostics(
                    &source,
                    &HashMap::new(),
                    &mir.program,
                    &[],
                    mod_name,
                    true,
                ) {
                    Ok(target_diags) => diagnostics.extend(target_diags),
                    Err(code) => return code,
                }
            } else {
                diagnostics.extend(avocet_codegen_cranelift::native_codegen_diagnostics(&[(
                    "",
                    &source,
                    &mir.program,
                )]));
            }
        }
        if dump_mir && diagnostics.is_empty() {
            mir_dump = Some(mir.program.dump_cfg());
        }
    }

    if let Some(dump) = mir_dump {
        println!("{dump}");
        return ExitCode::SUCCESS;
    }

    let report = AiJsonReport::from_diagnostics(diagnostics);
    emit_report(&report, error_format)
}

fn run_test(path: &Path, filter: Option<&str>, error_format: ErrorFormat) -> ExitCode {
    let source = match load_source(path) {
        Ok(s) => s,
        Err(code) => return code,
    };

    let parsed = avocet_parser::parse(&source);
    let mut diagnostics = parsed.diagnostics;

    if !diagnostics.is_empty() {
        return emit_report(&AiJsonReport::from_diagnostics(diagnostics), error_format);
    }

    let mut hir = lower_hir(&source, &parsed.program);
    diagnostics.extend(hir.diagnostics);
    let mir = avocet_mir::lower_and_check_for_codegen(&source, &hir.program);
    diagnostics.extend(mir.diagnostics);
    let mut program = mir.program;

    // An error inside a test block fails that test alone; any other error stops here.
    // Warnings are reported and the tests still run.
    let mut isolated = None;
    if has_errors(&diagnostics) {
        isolated = test_isolation::isolate_failing_tests(
            &mut diagnostics,
            &mut [test_isolation::TestModule {
                source: &source,
                tests: &mut hir.program.tests,
                prefix: String::new(),
            }],
            filter,
        );
        if isolated.is_some() {
            let again = avocet_mir::lower_and_check_for_codegen(&source, &hir.program);
            diagnostics.extend(again.diagnostics.into_iter().filter(is_error));
            program = again.program;
        }
        if has_errors(&diagnostics) {
            return emit_report(&AiJsonReport::from_diagnostics(diagnostics), error_format);
        }
    }

    match avocet_codegen_cranelift::run_tests_with_ffi_and_stdout(
        &source,
        &program,
        filter,
        &ffi_link_options(),
        matches!(error_format, ErrorFormat::Human),
    ) {
        Ok(mut test_report) => {
            if let Some(isolated) = isolated {
                test_report.outcomes.extend(isolated.outcomes);
                diagnostics.extend(isolated.extra);
            }
            report_tests(&test_report, diagnostics, error_format)
        }
        Err(err) => {
            eprintln!("error: Cranelift JIT failed: {err}");
            ExitCode::from(2)
        }
    }
}

fn default_build_output(file: &Path, emit_obj: bool) -> PathBuf {
    let stem = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("avocet_out");
    let ext = if emit_obj {
        if cfg!(windows) { ".obj" } else { ".o" }
    } else if cfg!(windows) {
        ".exe"
    } else {
        ""
    };
    let file_name = format!("{stem}{ext}");
    file.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from(&file_name), |p| p.join(&file_name))
}

/// Compiles a single file to MIR for `build` and `run`, with its warnings. Errors are
/// reported here, together with the warnings, and end the command.
fn compile_to_mir_or_emit(
    path: &Path,
    error_format: ErrorFormat,
    check_host_codegen: bool,
    wasm: bool,
) -> Result<(avocet_mir::MirProgram, Vec<avocet_diag::Diagnostic>), ExitCode> {
    let (source, mir, mut diagnostics) = profile::stage("frontend", || {
        let (source, parsed) = profile::stage("load and parse", || {
            let source = load_source(path)?;
            let parsed = avocet_parser::parse(&source);
            Ok::<_, ExitCode>((source, parsed))
        })?;
        if !parsed.diagnostics.is_empty() {
            return Err(emit_report(
                &AiJsonReport::from_diagnostics(parsed.diagnostics),
                error_format,
            ));
        }
        let hir = profile::stage("HIR", || lower_hir(&source, &parsed.program));
        let mir = profile::stage("MIR", || {
            if wasm {
                avocet_mir::lower_and_check_for_wasm(&source, &hir.program)
            } else {
                avocet_mir::lower_and_check_for_codegen(&source, &hir.program)
            }
        });
        let mut diagnostics = hir.diagnostics;
        diagnostics.extend(mir.diagnostics);
        Ok((source, mir.program, diagnostics))
    })?;
    if check_host_codegen && !has_errors(&diagnostics) {
        diagnostics.extend(profile::stage("native check", || {
            avocet_codegen_cranelift::native_codegen_diagnostics(&[("", &source, &mir)])
        }));
    }
    if has_errors(&diagnostics) {
        return Err(emit_report(
            &AiJsonReport::from_diagnostics(diagnostics),
            error_format,
        ));
    }
    Ok((mir, diagnostics))
}

fn has_errors(diagnostics: &[avocet_diag::Diagnostic]) -> bool {
    diagnostics.iter().any(is_error)
}

fn is_error(diagnostic: &avocet_diag::Diagnostic) -> bool {
    diagnostic.severity == avocet_diag::Severity::Error
}

fn is_wasm_target(target: Option<&str>) -> bool {
    matches!(
        target.map(str::trim),
        Some("wasm32-wasip2" | "wasm32-wasi" | "wasm32-unknown-unknown" | "wasm32" | "wasm")
    )
}

fn default_wasm_output(file: &Path) -> PathBuf {
    let stem = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("avocet_out");
    let file_name = format!("{stem}.wasm");
    file.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from(&file_name), |p| p.join(&file_name))
}

fn run_wasm_build(
    path: &Path,
    output: Option<&Path>,
    emit_llvm_ir: Option<&Path>,
    emit_wit: Option<&Path>,
    error_format: ErrorFormat,
) -> ExitCode {
    let (mir, warnings) = match compile_to_mir_or_emit(path, error_format, false, true) {
        Ok(compiled) => compiled,
        Err(code) => return code,
    };
    // Target diagnostics at source spans, before the emitter runs (FN-4).
    let source = match load_source(path) {
        Ok(source) => source,
        Err(code) => return code,
    };
    #[cfg(feature = "mlir")]
    {
        let diagnostics = wit_interface_diagnostics(&source, &HashMap::new(), &mir);
        if !diagnostics.is_empty() {
            return report_failure(warnings, diagnostics, error_format);
        }
    }
    let target_diagnostics = avocet_mir::codegen_support::wasm_target_diagnostics(&source, &mir);
    if !target_diagnostics.is_empty() {
        return report_failure(warnings, target_diagnostics, error_format);
    }
    print_build_warnings(&warnings, error_format);
    let output_path = output
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_wasm_output(path));
    emit_wasm_artifacts(
        path,
        &mir,
        &[],
        &output_path,
        emit_llvm_ir,
        emit_wit,
        warnings,
        error_format,
    )
}

#[cfg(feature = "mlir")]
#[allow(clippy::too_many_arguments)]
fn emit_wasm_artifacts(
    path: &Path,
    mir: &avocet_mir::MirProgram,
    imported: &[LinkedBody<'_>],
    output_path: &Path,
    emit_llvm_ir: Option<&Path>,
    emit_wit: Option<&Path>,
    warnings: Vec<avocet_diag::Diagnostic>,
    error_format: ErrorFormat,
) -> ExitCode {
    let mod_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("avocet_module")
        .to_string();
    let opts = avocet_codegen_mlir::MlirLowerOptions {
        module_name: mod_name,
        include_tests: false,
    };
    let report = match avocet_codegen_mlir::emit_wasm_component_typed(mir, &opts) {
        Ok(r) => r,
        Err(avocet_codegen_mlir::WasmError::Lowering(err))
            if wasm_lowering_has_locations(&err, mir, imported) =>
        {
            let source = match load_source(path) {
                Ok(source) => source,
                Err(code) => return code,
            };
            let diagnostics = wasm_lowering_diagnostics(&err, &source, mir, imported);
            let warnings = if matches!(error_format, ErrorFormat::Human) {
                Vec::new() // Already printed by the build caller.
            } else {
                warnings
            };
            return report_failure(warnings, diagnostics, error_format);
        }
        Err(err) => {
            eprintln!("error: WebAssembly (wasm32-wasip2) lowering failed: {err}");
            return ExitCode::from(2);
        }
    };

    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = fs::create_dir_all(parent)
    {
        eprintln!(
            "error: failed to create output directory '{}': {err}",
            parent.display()
        );
        return ExitCode::from(2);
    }

    if let Err(err) = fs::write(output_path, &report.binary.core_wasm) {
        eprintln!(
            "error: failed to write WASM binary '{}': {err}",
            output_path.display()
        );
        return ExitCode::from(2);
    }

    let wit_path = emit_wit
        .map(Path::to_path_buf)
        .unwrap_or_else(|| output_path.with_extension("wit"));
    if let Err(err) = fs::write(&wit_path, &report.wit.wit_text) {
        eprintln!(
            "error: failed to write WIT interface '{}': {err}",
            wit_path.display()
        );
        return ExitCode::from(2);
    }

    let stem = output_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("avocet_out");
    let comp_path = output_path.with_file_name(format!("{stem}.component.wasm"));
    if let Err(err) = fs::write(&comp_path, &report.binary.component_wasm) {
        eprintln!(
            "error: failed to write WASM component '{}': {err}",
            comp_path.display()
        );
        return ExitCode::from(2);
    }

    if let Some(ll_path) = emit_llvm_ir
        && let Err(err) = fs::write(ll_path, &report.llvm_ir)
    {
        eprintln!(
            "error: failed to write wasm32-wasip2 LLVM IR '{}': {err}",
            ll_path.display()
        );
        return ExitCode::from(2);
    }

    match error_format {
        ErrorFormat::AiJson => report_built(warnings, error_format),
        ErrorFormat::Human => {
            println!("Built [wasm32-wasip2] {}", output_path.display());
            print_summary_lines(&[
                (
                    "binary",
                    format!(
                        "{} bytes core .wasm, {} bytes component",
                        report.binary.core_wasm.len(),
                        report.binary.component_wasm.len()
                    ),
                ),
                ("wit", wit_path.display().to_string()),
                (
                    "exports",
                    report.binary.exported_functions.len().to_string(),
                ),
                (
                    "reference counts",
                    format!(
                        "nonatomic_rc={}, elided_atomics={}",
                        report.wasm_rc.nonatomic_rc_inc_ops + report.wasm_rc.nonatomic_rc_dec_ops,
                        report.wasm_rc.elided_atomic_promotions
                    ),
                ),
                ("time", format!("{:.2} ms", profile::elapsed_ms())),
            ]);
            print_profile();
        }
    }
    ExitCode::SUCCESS
}

#[cfg(not(feature = "mlir"))]
#[allow(clippy::too_many_arguments)]
fn emit_wasm_artifacts(
    _path: &Path,
    _mir: &avocet_mir::MirProgram,
    _imported: &[LinkedBody<'_>],
    _output_path: &Path,
    _emit_llvm_ir: Option<&Path>,
    _emit_wit: Option<&Path>,
    _warnings: Vec<avocet_diag::Diagnostic>,
    _error_format: ErrorFormat,
) -> ExitCode {
    eprintln!("error: WebAssembly backend requires building `avocet-cli` with `--features mlir`.");
    ExitCode::from(2)
}

fn parse_native_target_triple(target: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = target else {
        return Ok(None);
    };
    let lower = raw.trim().to_ascii_lowercase();
    if matches!(lower.as_str(), "native" | "host" | "auto") {
        return Ok(None);
    }
    let canonical = match lower.as_str() {
        "x86_64-unknown-linux-gnu" | "x86_64-linux-gnu" | "x86_64-linux" | "x86_64" => {
            "x86_64-unknown-linux-gnu"
        }
        "x86_64-pc-windows-msvc" | "x86_64-windows" => "x86_64-pc-windows-msvc",
        "x86_64-apple-darwin" | "x86_64-macos" => "x86_64-apple-darwin",
        "aarch64-unknown-linux-gnu"
        | "aarch64-unknown-linux-musl"
        | "aarch64-linux-gnu"
        | "aarch64-linux"
        | "aarch64"
        | "arm64" => "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin" | "arm64-apple-darwin" | "aarch64-macos" | "arm64-macos" => {
            "aarch64-apple-darwin"
        }
        "aarch64-pc-windows-msvc" | "aarch64-windows" => "aarch64-pc-windows-msvc",
        "riscv64gc-unknown-linux-gnu"
        | "riscv64-unknown-linux-gnu"
        | "riscv64gc-unknown-linux-musl"
        | "riscv64-linux-gnu"
        | "riscv64-linux"
        | "riscv64gc"
        | "riscv64" => "riscv64gc-unknown-linux-gnu",
        other => {
            return Err(format!(
                "unsupported target '{other}'; supported targets: native, x86_64-unknown-linux-gnu, \
                 x86_64-pc-windows-msvc, x86_64-apple-darwin, aarch64-unknown-linux-gnu, \
                 aarch64-apple-darwin, aarch64-pc-windows-msvc, riscv64gc-unknown-linux-gnu, \
                 riscv64-unknown-linux-gnu, wasm32-wasip2"
            ));
        }
    };
    #[cfg(feature = "mlir")]
    if let Ok(ct) = avocet_codegen_mlir::CompileTarget::parse(raw)
        && ct.is_host()
    {
        return Ok(None);
    }
    Ok(Some(canonical.to_string()))
}

fn run_build(
    path: &Path,
    opts: &BuildOptions,
    release: bool,
    gpu: GpuBuild,
    emit_llvm_ir: Option<&Path>,
    error_format: ErrorFormat,
) -> ExitCode {
    let (mir, warnings) =
        match compile_to_mir_or_emit(path, error_format, opts.target_triple.is_none(), false) {
            Ok(compiled) => compiled,
            Err(code) => return code,
        };
    print_build_warnings(&warnings, error_format);

    let build = profile::stage("codegen", || {
        build_source_with_profile(path, &mir, opts, release, gpu, emit_llvm_ir)
    });
    match build {
        Ok((report, backend)) => {
            match error_format {
                ErrorFormat::AiJson => report_built(warnings, error_format),
                ErrorFormat::Human => {
                    let profile = if release { "release" } else { "debug" };
                    print_built(profile, &report, opts.artifact_kind, None, &backend);
                }
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: AOT build failed: {err}");
            ExitCode::from(2)
        }
    }
}

#[derive(Copy, Clone)]
struct GpuBuild {
    fat: bool,
    strict_gpu: bool,
}

impl GpuBuild {
    fn enabled(self) -> bool {
        self.fat || self.strict_gpu
    }

    fn package(
        self,
        programs: &[(&str, &avocet_mir::MirProgram)],
    ) -> Result<avocet_hal::FatBinary, String> {
        #[cfg(feature = "mlir")]
        {
            avocet_codegen_mlir::emit_fat_binary(programs, self.strict_gpu)
        }
        #[cfg(not(feature = "mlir"))]
        {
            let _ = programs;
            Err("GPU fat builds require the CLI's mlir feature".into())
        }
    }

    fn build_source(
        self,
        path: &Path,
        mir: &avocet_mir::MirProgram,
        opts: &BuildOptions,
    ) -> Result<avocet_codegen_cranelift::BuildReport, String> {
        if !self.enabled() {
            return avocet_codegen_cranelift::build_executable(mir, opts);
        }
        let name = path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("avocet");
        let package = self.package(&[(name, mir)])?;
        avocet_codegen_cranelift::build_fat_executable(mir, opts, &package)
    }

    fn build_project(
        self,
        modules: &[(String, &avocet_mir::MirProgram)],
        entry: &str,
        opts: &BuildOptions,
    ) -> Result<avocet_codegen_cranelift::BuildReport, String> {
        if !self.enabled() {
            return avocet_codegen_cranelift::build_project_executable(modules, entry, opts);
        }
        let programs: Vec<_> = modules
            .iter()
            .map(|(name, mir)| (name.as_str(), *mir))
            .collect();
        let package = self.package(&programs)?;
        avocet_codegen_cranelift::build_fat_project_executable(modules, entry, opts, &package)
    }
}

/// A build's report and the summary lines of its backends (`MLIR->LLVM`, `LLVM -O3`, ...).
type ProfileBuild = Result<(avocet_codegen_cranelift::BuildReport, Vec<SummaryLine>), String>;

/// One `label: value` line of the build summary.
type SummaryLine = (&'static str, String);

/// Prints the `Built` summary: the profile and output, then one line per category. With
/// `--verbose` the stage timings follow on stderr.
fn print_built(
    profile_name: &str,
    report: &avocet_codegen_cranelift::BuildReport,
    artifact_kind: BuildArtifactKind,
    packages: Option<usize>,
    backend: &[SummaryLine],
) {
    let mut lines: Vec<SummaryLine> = Vec::new();
    if let Some(packages) = packages {
        lines.push(("packages", packages.to_string()));
    }
    // `cranelift-cache=k/m`: Cranelift functions reused from the function cache / defined.
    let cache = report
        .cranelift_cache
        .map(|used| format!(", cranelift-cache={}/{}", used.reused, used.defined))
        .unwrap_or_default();
    let verb = if artifact_kind == BuildArtifactKind::StaticLibrary {
        "archived by"
    } else {
        "linked by"
    };
    lines.push((
        "object",
        format!(
            "{} bytes, {verb} {}{cache}",
            report.object_bytes, report.linker_used
        ),
    ));
    lines.push((
        "time",
        time_summary(
            report.link_ms,
            artifact_kind == BuildArtifactKind::StaticLibrary,
        ),
    ));
    lines.extend(backend.iter().cloned());
    println!("Built [{profile_name}] {}", report.output_path.display());
    print_summary_lines(&lines);
    print_profile();
}

fn print_summary_lines(lines: &[SummaryLine]) {
    let width = lines
        .iter()
        .map(|(label, _)| label.len() + 1)
        .max()
        .unwrap_or(0);
    for (label, value) in lines {
        println!("  {:<width$} {value}", format!("{label}:"));
    }
}

/// `total` is the wall clock since the command started; the stages it names are measured
/// around the frontend, the native selection check, code generation and the link/archive.
fn time_summary(link_ms: f64, is_archive: bool) -> String {
    let check = profile::top_level_ms("native check");
    let codegen = (profile::top_level_ms("codegen") - link_ms).max(0.0);
    let mut parts = vec![format!(
        "frontend {:.2} ms",
        profile::top_level_ms("frontend")
    )];
    if check > 0.0 {
        parts.push(format!("native check {check:.2} ms"));
    }
    parts.push(format!("code generation {codegen:.2} ms"));
    if link_ms > 0.0 {
        let stage = if is_archive { "archive" } else { "link" };
        parts.push(format!("{stage} {link_ms:.2} ms"));
    }
    format!("{:.2} ms ({})", profile::elapsed_ms(), parts.join(", "))
}

/// Runs the Cranelift build `build` (its objects and the link) as a stage, with the link time
/// the backend measured as its child.
fn cranelift_stage(
    build: impl FnOnce() -> Result<avocet_codegen_cranelift::BuildReport, String>,
) -> Result<avocet_codegen_cranelift::BuildReport, String> {
    profile::stage("objects and link", || {
        let report = build()?;
        if let Some(runtime) = &report.runtime {
            profile::note(format!("runtime: {}", runtime.description()));
            profile::note(format!(
                "runtime search  {:.2} ms",
                report.runtime_search_ms
            ));
        }
        if let Some(detail) = &report.link_detail {
            profile::note(format!(
                "link toolchain  {:.2} ms\nlink response   {:.2} ms\nlink process    {:.2} ms\nlink cleanup    {:.2} ms",
                detail.toolchain_ms, detail.response_ms, detail.process_ms, detail.cleanup_ms
            ));
        }
        profile::record("link", report.link_ms);
        Ok(report)
    })
}

/// With `--verbose`, prints the runtime and the stage timings on stderr.
fn print_profile() {
    if VERBOSE.load(Ordering::Relaxed) {
        eprintln!("{}", profile::report());
    }
}

fn build_source_with_profile(
    path: &Path,
    mir: &avocet_mir::MirProgram,
    opts: &BuildOptions,
    release: bool,
    gpu: GpuBuild,
    emit_llvm_ir: Option<&Path>,
) -> ProfileBuild {
    build_with_profile(
        path,
        mir,
        None,
        opts,
        release,
        emit_llvm_ir,
        gpu.enabled()
            .then_some("GPU fat builds use the Cranelift host wrapper"),
        || gpu.build_source(path, mir, opts),
    )
}

fn build_project_with_profile(
    (path, mir): (&Path, &avocet_mir::MirProgram),
    workspace: WorkspaceModules<'_>,
    opts: &BuildOptions,
    release: bool,
    gpu: GpuBuild,
    emit_llvm_ir: Option<&Path>,
) -> ProfileBuild {
    let restriction = gpu
        .enabled()
        .then_some("GPU fat builds use the Cranelift host wrapper");
    let WorkspaceModules { modules, entry, .. } = workspace;
    // Week 94: each module of a workspace gets its own LLVM object. Static libraries always
    // use the workspace module pipeline so single-module libraries keep module ABI symbols
    // and populate `llvm-objects`/`cranelift-objects`.
    build_with_profile(
        path,
        mir,
        (modules.len() != 1 || opts.artifact_kind == BuildArtifactKind::StaticLibrary)
            .then_some(workspace),
        opts,
        release,
        emit_llvm_ir,
        restriction,
        || gpu.build_project(modules, entry, opts),
    )
}

/// The modules of a workspace build and what its Release build reuses.
#[derive(Clone, Copy)]
struct WorkspaceModules<'a> {
    modules: &'a [(String, &'a avocet_mir::MirProgram)],
    entry: &'a str,
    /// The native exports of the native check (`module.fn`, `module.Type::method`).
    #[cfg_attr(not(feature = "mlir"), allow(dead_code))]
    native_exports: &'a std::collections::HashSet<String>,
    /// Where Release builds keep each module's LLVM object for the next build.
    #[cfg_attr(not(feature = "mlir"), allow(dead_code))]
    llvm_cache: Option<&'a Path>,
}

/// The persistent Cranelift function cache of a workspace (DESIGN-CG-007):
/// `target/<profile>/cranelift-objects` under its root.
fn cranelift_cache_dir(root: &Path, release: bool) -> PathBuf {
    root.join("target")
        .join(if release { "release" } else { "debug" })
        .join("cranelift-objects")
}

/// The LLVM object cache of a workspace: `target/release/llvm-objects` under its root.
fn llvm_cache_dir(root: &Path) -> PathBuf {
    root.join("target").join("release").join("llvm-objects")
}

/// Prepares each module of a workspace for a mixed Release build (Week 94).
#[cfg(feature = "mlir")]
fn prepare_workspace_release(
    WorkspaceModules {
        modules,
        native_exports,
        ..
    }: WorkspaceModules<'_>,
) -> Result<Vec<(Option<String>, avocet_codegen_mlir::NativeRelease)>, String> {
    let prepared: Vec<(String, avocet_mir::MirProgram)> = profile::stage("prepare MIR", || {
        modules
            .iter()
            .map(|(name, mir)| {
                let native = avocet_codegen_cranelift::prepare_native_mir(mir);
                (name.clone(), native)
            })
            .collect()
    });
    let project: Vec<(String, &avocet_mir::MirProgram)> = prepared
        .iter()
        .map(|(name, mir)| (name.clone(), mir))
        .collect();
    prepared
        .iter()
        .map(|(name, mir)| {
            let opts = avocet_codegen_mlir::MlirLowerOptions {
                module_name: name.clone(),
                include_tests: false,
            };
            let module = avocet_codegen_mlir::WorkspaceModule {
                name,
                project: &project,
                native_exports,
            };
            profile::stage("select functions", || {
                avocet_codegen_mlir::prepare_native_release_module(mir, &opts, &module)
            })
            .map(|release| (Some(name.clone()), release))
        })
        .collect()
}

/// Compiles the LLVM IR of workspace modules (`(module, ir)`), in parallel. With a `cache`
/// directory, a module whose IR, LLVM compiler and `avocet` executable are the same as in the
/// last Release build reuses that build's object. Returns the objects in order and how many
/// were reused. The cache is best effort: an unreadable or unwritable cache only recompiles.
///
/// Each module has one pack (DESIGN-CG-007) holding one entry: the SHA-256 of its IR and the
/// object. The identity names the compiler and the `avocet` executable.
#[cfg(feature = "mlir")]
fn compile_llvm_modules(
    tool: &str,
    modules: &[(String, String)],
    cache: Option<&Path>,
) -> Result<(Vec<Vec<u8>>, usize), String> {
    use avocet_codegen_cranelift::object_cache as packs;
    use avocet_codegen_mlir as llvm;
    let irs: Vec<&str> = modules.iter().map(|(_, ir)| ir.as_str()).collect();
    let identity = cache
        .filter(|dir| fs::create_dir_all(dir).is_ok())
        .zip(llvm_cache_identity(tool));
    let Some((dir, identity)) = identity else {
        return Ok((llvm::compile_llvm_irs_with(tool, &irs)?, 0));
    };
    remove_legacy_llvm_objects(dir);
    let slot = |module: &str| dir.join(format!("module-{}.llvm-pack", packs::file_segment(module)));
    let keys: Vec<Vec<u8>> = irs
        .iter()
        .map(|ir| packs::content_key(ir.as_bytes()))
        .collect();
    let mut objects: Vec<Option<Vec<u8>>> = modules
        .iter()
        .zip(&keys)
        .map(|((module, _), key)| packs::read_pack(&slot(module), &identity).remove(key))
        .collect();
    let reused = objects.iter().filter(|o| o.is_some()).count();
    let missing: Vec<usize> = (0..modules.len())
        .filter(|&i| objects[i].is_none())
        .collect();
    let missing_irs: Vec<&str> = missing.iter().map(|&i| irs[i]).collect();
    let compiled = llvm::compile_llvm_irs_with(tool, &missing_irs)?;
    for (&i, object) in missing.iter().zip(compiled) {
        packs::write_pack(
            &slot(&modules[i].0),
            &identity,
            [(keys[i].as_slice(), object.as_slice())],
        );
        objects[i] = Some(object);
    }
    Ok((objects.into_iter().flatten().collect(), reused))
}

/// Removes the objects of the first LLVM cache format (`module-*.llvm-object`), which no build
/// reads any more.
#[cfg(feature = "mlir")]
fn remove_legacy_llvm_objects(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "llvm-object") {
            let _ = fs::remove_file(path);
        }
    }
}

/// What an LLVM object depends on besides its IR: the compiler and its version, and the
/// `avocet` executable, which chooses the compiler flags. `None` when either is unknown.
#[cfg(feature = "mlir")]
fn llvm_cache_identity(tool: &str) -> Option<String> {
    let version = Command::new(tool).arg("--version").output().ok()?;
    let exe = fs::metadata(std::env::current_exe().ok()?).ok()?;
    let modified = exe
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some(format!(
        "avocet-llvm-object-v8-closure-env\n{tool}\n{}\n{} {}\n",
        String::from_utf8_lossy(&version.stdout).trim(),
        exe.len(),
        modified.as_nanos()
    ))
}

#[cfg(feature = "mlir")]
#[allow(clippy::too_many_arguments)]
fn build_with_profile(
    path: &Path,
    mir: &avocet_mir::MirProgram,
    workspace: Option<WorkspaceModules<'_>>,
    build: &BuildOptions,
    release: bool,
    emit_llvm_ir: Option<&Path>,
    restriction: Option<&str>,
    fallback: impl FnOnce() -> Result<avocet_codegen_cranelift::BuildReport, String>,
) -> ProfileBuild {
    use avocet_codegen_mlir as llvm;
    use std::time::Instant;

    if !release && emit_llvm_ir.is_none() {
        return Ok((cranelift_stage(fallback)?, Vec::new()));
    }
    let mod_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("avocet_release")
        .to_string();
    let opts = avocet_codegen_mlir::MlirLowerOptions {
        module_name: mod_name,
        include_tests: false,
    };
    let allow_fallback = ALLOW_CRANELIFT_FALLBACK.load(Ordering::Relaxed);
    let exempt_reason = restriction
        .or_else(|| {
            (build.artifact_kind == BuildArtifactKind::ObjectFile)
                .then_some("object files use the Cranelift object ABI")
        })
        .or_else(|| {
            build
                .target_triple
                .as_ref()
                .map(|_| "explicit native targets use Cranelift")
        });
    let strict_release = release && !allow_fallback && exempt_reason.is_none();

    // Host Release compiles a separate, ownership-aware module, so this inspection pipeline
    // decides neither the backend nor the outcome of a build. It runs only for the summary line
    // of `build --verbose` and for the analysis IR of a build that Cranelift compiles.
    let analyze = || {
        profile::stage("MLIR analysis", || match build.target_triple.as_deref() {
            Some(spec) => {
                let ct = avocet_codegen_mlir::CompileTarget::parse(spec)?;
                avocet_codegen_mlir::emit_llvm_for_target(mir, &opts, ct)
            }
            None => avocet_codegen_mlir::emit_llvm_release(mir, &opts),
        })
    };
    let writes_analysis_ir = emit_llvm_ir.is_some() && (!release || exempt_reason.is_some());
    let show_summary = ANALYSIS_SUMMARY.load(Ordering::Relaxed);
    let analysis = (show_summary || writes_analysis_ir).then(analyze);
    if writes_analysis_ir && let Some(Err(err)) = &analysis {
        return Err(err.clone());
    }
    let summary = analysis
        .as_ref()
        .filter(|_| show_summary)
        .map(|result| ("MLIR->LLVM", describe_analysis(result)));
    let write_ir = |ir: &str| -> Result<(), String> {
        if let Some(path) = emit_llvm_ir {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).map_err(|err| {
                    format!(
                        "failed to create directory for LLVM IR '{}': {err}",
                        parent.display()
                    )
                })?;
            }
            fs::write(path, ir)
                .map_err(|err| format!("failed to write LLVM IR '{}': {err}", path.display()))?;
        }
        Ok(())
    };
    if release {
        let selection = profile::stage("LLVM selection", || {
            exempt_reason
                .map_or_else(
                    || match workspace {
                        Some(workspace) => prepare_workspace_release(workspace),
                        None => {
                            let native = profile::stage("prepare MIR", || {
                                avocet_codegen_cranelift::prepare_native_mir(mir)
                            });
                            profile::stage("select functions", || {
                                llvm::prepare_native_release(&native, &opts)
                            })
                            .map(|r| vec![(None, r)])
                        }
                    },
                    |reason| Err(reason.into()),
                )
                .and_then(|prepared| {
                    profile::stage("find LLVM compiler", llvm::find_llvm_o3_compiler)
                        .map(|tool| (prepared, tool))
                        .ok_or_else(|| LLVM_COMPILER_UNAVAILABLE.to_string())
                })
        });
        // Week 93: LLVM emits the functions it supports; Cranelift compiles the others and the
        // entry point, and the objects are linked together. A workspace (Week 94) has one LLVM
        // object per module that has an LLVM function.
        let (left, total_selected): (Vec<(String, String)>, usize) = selection
            .as_ref()
            .map(|(releases, _)| {
                let left = releases
                    .iter()
                    .flat_map(|(module, release)| {
                        release.cranelift_fns.iter().map(move |(name, reason)| {
                            let name = avocet_mir::contracts::source_function(name);
                            let name = match module {
                                Some(module) => format!("{module}.{name}"),
                                None => name,
                            };
                            (name, reason.clone())
                        })
                    })
                    .collect();
                let total = releases.iter().map(|(_, r)| r.total_fns()).sum();
                (left, total)
            })
            .unwrap_or_default();
        let left_report =
            describe_cranelift_fns(&left, VERBOSE.load(std::sync::atomic::Ordering::Relaxed));
        if strict_release {
            if let Err(reason) = &selection {
                if reason == LLVM_COMPILER_UNAVAILABLE {
                    return Err(
                        "LLVM compiler unavailable (searched `AVOCET_LLVM_CLANG`, `clang` / `llc` on `PATH`, and default LLVM install directories)\n  \
                         = help: install LLVM/Clang (e.g. `clang`) or set `AVOCET_LLVM_CLANG=/path/to/clang`\n  \
                         = help: pass `--allow-cranelift-fallback` to compile with Cranelift, or omit `--release` for a Debug build"
                            .into(),
                    );
                }
                return Err(format!(
                    "LLVM Release unavailable: {reason}\n  = help: pass `--allow-cranelift-fallback` to compile with Cranelift, or omit `--release` for a Debug build"
                ));
            }
            if !left.is_empty() {
                return Err(format!(
                    "LLVM Release cannot lower {} of {total_selected} functions:{left_report}\n  \
                     = help: pass `--allow-cranelift-fallback` to compile unsupported functions with Cranelift, or omit `--release` for a Debug build",
                    left.len(),
                ));
            }
            if selection
                .as_ref()
                .is_ok_and(|(releases, _)| releases.iter().all(|(_, r)| r.llvm_symbols.is_empty()))
            {
                return Err(format!(
                    "LLVM Release unavailable: {NO_LLVM_LOWERING}\n  \
                     = help: pass `--allow-cranelift-fallback` to compile with Cranelift, or omit `--release` for a Debug build"
                ));
            }
        }
        let selection = selection.and_then(|(releases, tool)| {
            if releases.iter().all(|(_, r)| r.llvm_symbols.is_empty()) {
                Err(NO_LLVM_LOWERING.to_string())
            } else {
                Ok((releases, tool))
            }
        });
        match selection {
            Ok((releases, tool)) => {
                let llvm_fns: usize = releases.iter().map(|(_, r)| r.llvm_fns()).sum();
                let total: usize = releases.iter().map(|(_, r)| r.total_fns()).sum();
                // LLVM-4 (Week 95): a module is an LLVM module when LLVM compiles all of it.
                let llvm_mods = releases
                    .iter()
                    .filter(|(_, r)| r.cranelift_fns.is_empty())
                    .count();
                let mods = releases.len();
                if !left.is_empty() {
                    eprintln!(
                        "warning: LLVM Release leaves {} of {total} functions to Cranelift:{left_report}",
                        left.len(),
                    );
                }
                let (eliminated, checks) = releases.iter().fold((0, 0), |(e, t), (_, r)| {
                    (
                        e + r.checks.eliminated_bounds_checks,
                        t + r.checks.total_bounds_checks,
                    )
                });
                // `llvm-cache=k/m`: the LLVM objects a workspace build reused from its cache.
                let mut cache_use = String::new();
                let report = match workspace {
                    None => {
                        let release = &releases[0].1;
                        let symbols = release.llvm_symbols.iter().cloned().collect();
                        cranelift_stage(|| {
                            avocet_codegen_cranelift::build_mixed_host(mir, build, symbols, || {
                                let start = Instant::now();
                                let ir =
                                    profile::stage("LLVM IR", || llvm::native_release_ir(release))?;
                                write_ir(&ir)?;
                                let object = profile::stage("clang", || {
                                    llvm::compile_llvm_ir_with(&tool, &ir)
                                })?;
                                Ok((object, start.elapsed().as_secs_f64() * 1000.0))
                            })
                        })?
                    }
                    Some(WorkspaceModules {
                        modules,
                        entry,
                        llvm_cache,
                        ..
                    }) => {
                        let start = Instant::now();
                        let mut llvm_modules = avocet_codegen_cranelift::LlvmModules {
                            symbols: std::collections::HashMap::new(),
                            objects: Vec::new(),
                            compile_ms: 0.0,
                        };
                        let mut all_ir = String::new();
                        let mut irs: Vec<(String, String)> = Vec::new();
                        for (module, release) in &releases {
                            if release.llvm_symbols.is_empty() {
                                continue;
                            }
                            let module = module.clone().unwrap_or_default();
                            let ir =
                                profile::stage("LLVM IR", || llvm::native_release_ir(release))?;
                            all_ir.push_str(&format!("; ---- module {module} ----\n{ir}\n"));
                            llvm_modules.symbols.insert(
                                module.clone(),
                                release.llvm_symbols.iter().cloned().collect(),
                            );
                            irs.push((module, ir));
                        }
                        write_ir(&all_ir)?;
                        let (objects, reused) = profile::stage("clang", || {
                            compile_llvm_modules(&tool, &irs, llvm_cache)
                        })?;
                        llvm_modules.objects = objects;
                        if llvm_cache.is_some() {
                            cache_use = format!("llvm-cache={reused}/{}, ", irs.len());
                        }
                        llvm_modules.compile_ms = start.elapsed().as_secs_f64() * 1000.0;
                        cranelift_stage(|| {
                            avocet_codegen_cranelift::build_mixed_project(
                                modules,
                                entry,
                                build,
                                llvm_modules,
                            )
                        })?
                    }
                };
                let mut lines: Vec<_> = summary.into_iter().collect();
                lines.push((
                    "LLVM -O3",
                    format!(
                        "{tool}, cfg-bce={eliminated}/{checks}, {cache_use}llvm-modules={llvm_mods}/{mods}, llvm-fns={llvm_fns}/{total}"
                    ),
                ));
                return Ok((report, lines));
            }
            Err(reason) => {
                let report = if reason == NO_LLVM_LOWERING {
                    format!(":{left_report}")
                } else {
                    String::new()
                };
                eprintln!(
                    "warning: LLVM Release unavailable: {reason}; falling back to Cranelift{report}"
                )
            }
        }
    }
    if emit_llvm_ir.is_some() {
        write_ir(&analysis.unwrap_or_else(analyze)?.llvm.llvm_ir)?;
    }
    let mut lines: Vec<_> = summary.into_iter().collect();
    if release {
        lines.push(cranelift_fallback());
    }
    Ok((cranelift_stage(fallback)?, lines))
}

/// The `MLIR->LLVM` summary value: what the analysis counted, or why it has no result.
#[cfg(feature = "mlir")]
fn describe_analysis(
    result: &Result<avocet_codegen_mlir::ReleasePipelineReport, String>,
) -> String {
    match result {
        Ok(rel) => format!(
            "noalias={}, bce={}/{}, assumes={}, inline={}, folded={}",
            rel.llvm.noalias_stats.total_noalias_params,
            rel.contract_opt.eliminated_bounds_checks,
            rel.contract_opt.total_bounds_checks,
            rel.llvm.assume_intrinsics,
            rel.hot_opt.alwaysinline_fns + rel.hot_opt.inlinehint_fns,
            rel.hot_opt.folded_arith_ops,
        ),
        Err(err) => format!("unavailable: {err}"),
    }
}

/// The summary line of a Release build that Cranelift compiled entirely.
fn cranelift_fallback() -> SummaryLine {
    ("backend", "Cranelift fallback".into())
}

/// Why a Release build with no LLVM function falls back; the functions follow it.
#[cfg(feature = "mlir")]
const NO_LLVM_LOWERING: &str = "no function has an executable LLVM lowering";
#[cfg(feature = "mlir")]
const LLVM_COMPILER_UNAVAILABLE: &str = "LLVM compiler unavailable (clang or llc)";

/// The functions a Release build leaves to Cranelift, one line per cause with its count and
/// up to three functions; `verbose` lists each function as `'f' (reason)` under its cause.
#[cfg(feature = "mlir")]
fn describe_cranelift_fns(fns: &[(String, String)], verbose: bool) -> String {
    const EXAMPLES: usize = 3;
    let mut groups: Vec<(String, Vec<&(String, String)>)> = Vec::new();
    for entry in fns {
        let cause = fallback_cause(&entry.1);
        match groups.iter_mut().find(|(c, _)| *c == cause) {
            Some((_, members)) => members.push(entry),
            None => groups.push((cause, vec![entry])),
        }
    }
    // Stable: causes with the same count keep the order their first function appeared in.
    groups.sort_by_key(|group| std::cmp::Reverse(group.1.len()));
    let width = groups.first().map_or(1, |(_, m)| m.len().to_string().len());
    let mut out = String::new();
    for (cause, members) in &groups {
        out.push_str(&format!("\n  {:>width$}  {cause}", members.len()));
        if verbose {
            for (name, reason) in members {
                out.push_str(&format!("\n  {:width$}    '{name}' ({reason})", ""));
            }
        } else {
            let shown: Vec<_> = members
                .iter()
                .take(EXAMPLES)
                .map(|(n, _)| n.as_str())
                .collect();
            out.push_str(&format!(": {}", shown.join(", ")));
            if members.len() > EXAMPLES {
                out.push_str(&format!(", +{} more", members.len() - EXAMPLES));
            }
        }
    }
    if !verbose && !fns.is_empty() {
        out.push_str("\n  = note: pass --verbose to list every function with its reason");
    }
    out
}

/// The cause a fallback reason is grouped under: a method by its name whatever the receiver,
/// a module or runtime operation by its path, C calls together, and a type wherever it occurs.
#[cfg(feature = "mlir")]
fn fallback_cause(reason: &str) -> String {
    let quoted = |prefix: &str| {
        reason
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix('\''))
    };
    if let Some(op) = quoted("operation '") {
        // Drop a generic instance (`$...`) and the operand types of a runtime operation.
        let op = op.split(['$', '(']).next().unwrap_or(op);
        if op.starts_with("c:") {
            return "C function call".into();
        }
        if !["std.", "ffi.", "avocet."]
            .iter()
            .any(|p| op.starts_with(p))
            && let Some((_, method)) = op.rsplit_once('.')
            && let method = avocet_mir::source_method_name(method)
            && method.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        {
            return format!("method '.{method}'");
        }
        return format!("operation '{op}'");
    }
    if let Some(param) = quoted("parameter '")
        && let Some((_, ty)) = param.split_once(": ")
    {
        return format!("type '{}'", ty.strip_prefix("mut ").unwrap_or(ty));
    }
    if let Some(ty) = quoted("value of type '").or_else(|| quoted("return type '")) {
        return format!("type '{ty}'");
    }
    if reason.starts_with("call to '") {
        return "call to a function Cranelift compiles".into();
    }
    reason.to_string()
}

#[cfg(not(feature = "mlir"))]
#[allow(clippy::too_many_arguments)]
fn build_with_profile(
    _path: &Path,
    _mir: &avocet_mir::MirProgram,
    _workspace: Option<WorkspaceModules<'_>>,
    build: &BuildOptions,
    release: bool,
    emit_llvm_ir: Option<&Path>,
    restriction: Option<&str>,
    fallback: impl FnOnce() -> Result<avocet_codegen_cranelift::BuildReport, String>,
) -> ProfileBuild {
    if emit_llvm_ir.is_some() {
        return Err("emitting LLVM IR requires the CLI's mlir feature".into());
    }
    let summary = if release {
        let exempt = restriction.is_some()
            || build.artifact_kind == BuildArtifactKind::ObjectFile
            || build.target_triple.is_some();
        if !exempt && !ALLOW_CRANELIFT_FALLBACK.load(Ordering::Relaxed) {
            return Err(
                "LLVM Release unavailable: CLI built without the mlir feature\n  \
                 = help: rebuild `avocet-cli` with `--features mlir`, pass `--allow-cranelift-fallback` to compile with Cranelift, or omit `--release` for a Debug build"
                    .into(),
            );
        }
        eprintln!(
            "warning: LLVM Release unavailable: CLI built without the mlir feature; falling back to Cranelift"
        );
        vec![cranelift_fallback()]
    } else {
        Vec::new()
    };
    Ok((cranelift_stage(fallback)?, summary))
}

/// Runs the executable `run` built, then removes it. With `--verbose` the stage timings, the
/// run included, follow the program's output on stderr.
/// Runs a built program; a temporary one (`keep` false) is removed afterwards.
fn execute_built(exe: &Path, args: &[String], keep: bool) -> io::Result<std::process::ExitStatus> {
    let mut command = Command::new(exe);
    add_native_search_path(&mut command);
    let status = profile::stage("execute", || command.args(args).status());
    if !keep {
        let _ = fs::remove_file(exe);
    }
    print_profile();
    status
}

fn run_aot(
    path: &Path,
    release: bool,
    gpu: GpuBuild,
    error_format: ErrorFormat,
    args: &[String],
) -> ExitCode {
    let (mir, warnings) = match compile_to_mir_or_emit(path, error_format, true, false) {
        Ok(compiled) => compiled,
        Err(code) => return code,
    };

    let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let tmp_exe = std::env::temp_dir().join(format!("avocet_run_{pid}_{seq}{ext}"));

    let opts = BuildOptions {
        release,
        output_path: tmp_exe.clone(),
        artifact_kind: BuildArtifactKind::Executable,
        target_triple: None,
        ffi: ffi_link_options(),
        native_exports: None,
        object_cache: None,
    };

    if let Err(err) = profile::stage("codegen", || {
        build_source_with_profile(path, &mir, &opts, release, gpu, None)
    }) {
        eprintln!("error: AOT build failed: {err}");
        return ExitCode::from(2);
    }

    if let Err(code) = report_run_warnings(warnings, error_format) {
        let _ = fs::remove_file(&tmp_exe);
        return code;
    }
    let status = execute_built(&tmp_exe, args, false);
    run_exit_code(status)
}

fn collect_avo_targets(paths: &[PathBuf]) -> Result<Vec<PathBuf>, ExitCode> {
    let mut files = Vec::new();
    for path in paths {
        if path.is_dir() {
            collect_avo_dir_recursive(path, &mut files)?;
        } else {
            files.push(path.clone());
        }
    }
    files.sort();
    Ok(files)
}

fn collect_avo_dir_recursive(dir: &PathBuf, out: &mut Vec<PathBuf>) -> Result<(), ExitCode> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(err) => {
            eprintln!("error: failed to read directory '{}': {err}", dir.display());
            return Err(ExitCode::from(2));
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                eprintln!("error: directory entry error in '{}': {err}", dir.display());
                return Err(ExitCode::from(2));
            }
        };
        let path = entry.path();
        if path.is_dir() {
            collect_avo_dir_recursive(&path, out)?;
        } else if path.extension().and_then(|s| s.to_str()) == Some("avo") {
            out.push(path);
        }
    }
    Ok(())
}

fn run_fmt(paths: &[PathBuf], check: bool, stdout: bool, error_format: ErrorFormat) -> ExitCode {
    let files = match collect_avo_targets(paths) {
        Ok(f) => f,
        Err(code) => return code,
    };

    let mut had_error = false;
    let mut needs_formatting = false;

    for path in &files {
        let source = match load_source(path) {
            Ok(s) => s,
            Err(code) => return code,
        };
        match avocet_parser::format_source(&source) {
            Ok(formatted) => {
                // Line endings alone do not make a file unformatted.
                let changed =
                    source.content().replace("\r\n", "\n") != formatted.replace("\r\n", "\n");
                if stdout {
                    print!("{formatted}");
                } else if check {
                    if changed {
                        println!("would reformat {}", path.display());
                        needs_formatting = true;
                    }
                } else if changed {
                    if let Err(err) = fs::write(path, formatted) {
                        eprintln!("error: failed to write '{}': {err}", path.display());
                        return ExitCode::from(2);
                    }
                }
            }
            Err(diags) => {
                let report = AiJsonReport::from_diagnostics(diags);
                let _ = emit_report(&report, error_format);
                had_error = true;
            }
        }
    }

    if had_error || needs_formatting {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(feature = "mlir")]
#[allow(clippy::too_many_arguments)]
fn run_emit_mlir(
    path: &Path,
    output: Option<&Path>,
    pretty: bool,
    lower_scf: bool,
    lower_linalg: bool,
    simd: Option<&str>,
    wasm: bool,
    target: Option<&str>,
    emit_wit: bool,
    emit_llvm_dialect: bool,
    emit_llvm: bool,
    gpu: &GpuEmitOptions,
    verify_opt: bool,
    error_format: ErrorFormat,
) -> ExitCode {
    let source = match load_source(path) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let parsed = avocet_parser::parse(&source);
    let mut diagnostics = parsed.diagnostics;
    if !diagnostics.is_empty() {
        let report = AiJsonReport::from_diagnostics(diagnostics);
        return emit_report(&report, error_format);
    }
    let hir = lower_hir(&source, &parsed.program);
    diagnostics.extend(hir.diagnostics);
    let mir = avocet_mir::lower_and_check(&source, &hir.program);
    diagnostics.extend(mir.diagnostics);
    if !diagnostics.is_empty() {
        let report = AiJsonReport::from_diagnostics(diagnostics);
        return emit_report(&report, error_format);
    }

    let mod_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("avocet_module")
        .to_string();
    let opts = avocet_codegen_mlir::MlirLowerOptions {
        module_name: mod_name,
        include_tests: false,
    };
    let mode = if pretty {
        avocet_codegen_mlir::MlirPrintMode::Pretty
    } else {
        avocet_codegen_mlir::MlirPrintMode::Generic
    };

    let simd_target = match simd {
        Some(spec) => match avocet_codegen_mlir::SimdTarget::parse(spec) {
            Ok(t) => Some(t),
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::from(2);
            }
        },
        None => None,
    };

    let text = if gpu.enabled() {
        match run_gpu_pipeline(&mir.program, &opts, mode, gpu, path) {
            Ok(t) => t,
            Err(code) => return code,
        }
    } else if emit_wit {
        match avocet_codegen_mlir::generate_wit(
            &mir.program,
            &avocet_codegen_mlir::WitOptions::for_module(&opts.module_name),
        ) {
            Ok(w) => w.wit_text,
            Err(err) => {
                eprintln!("error: WIT generation failed: {err}");
                return ExitCode::from(1);
            }
        }
    } else if wasm {
        match avocet_codegen_mlir::emit_wasm_component(&mir.program, &opts) {
            Ok(rep) => {
                if emit_llvm {
                    rep.llvm_ir
                } else {
                    rep.module.print(mode)
                }
            }
            Err(err) => {
                eprintln!("error: WASM MLIR lowering failed: {err}");
                return ExitCode::from(1);
            }
        }
    } else if let Some(target_spec) = target {
        let ct = match avocet_codegen_mlir::CompileTarget::parse(target_spec) {
            Ok(t) => t,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::from(2);
            }
        };
        match avocet_codegen_mlir::emit_llvm_for_target(&mir.program, &opts, ct) {
            Ok(rel) => {
                if emit_llvm {
                    rel.llvm.llvm_ir
                } else if emit_llvm_dialect {
                    rel.llvm.llvm_dialect_mlir
                } else {
                    rel.module.print(mode)
                }
            }
            Err(err) => {
                eprintln!(
                    "error: cross-target MLIR/LLVM lowering failed for '{target_spec}': {err}"
                );
                return ExitCode::from(1);
            }
        }
    } else if emit_llvm || emit_llvm_dialect {
        let rel_res = match simd_target {
            Some(target) => {
                avocet_codegen_mlir::emit_simd_llvm_release(&mir.program, &opts, target)
            }
            None => avocet_codegen_mlir::emit_llvm_release(&mir.program, &opts),
        };
        match rel_res {
            Ok(rel) => {
                if verify_opt
                    && emit_llvm
                    && let Err(err) =
                        avocet_codegen_mlir::compile_llvm_ir_to_object(&rel.llvm.llvm_ir)
                {
                    eprintln!("error: LLVM -O3 object compilation failed: {err}");
                    return ExitCode::from(1);
                }
                if emit_llvm {
                    rel.llvm.llvm_ir
                } else {
                    rel.llvm.llvm_dialect_mlir
                }
            }
            Err(err) => {
                eprintln!("error: MLIR->LLVM lowering failed: {err}");
                return ExitCode::from(1);
            }
        }
    } else if let Some(target) = simd_target {
        match avocet_codegen_mlir::emit_simd_mlir(&mir.program, &opts, target, mode) {
            Ok((m, t, _, _)) => {
                if verify_opt && let Err(err) = avocet_codegen_mlir::verify_mlir_module_full(&m) {
                    eprintln!("error: mlir-opt verification failed: {err}");
                    return ExitCode::from(1);
                }
                t
            }
            Err(err) => {
                eprintln!("error: MLIR SIMD lowering/verification failed: {err}");
                return ExitCode::from(1);
            }
        }
    } else if lower_linalg {
        match avocet_codegen_mlir::emit_linalg_mlir(&mir.program, &opts, mode) {
            Ok((m, t, _, _)) => {
                if verify_opt && let Err(err) = avocet_codegen_mlir::verify_mlir_module_full(&m) {
                    eprintln!("error: mlir-opt verification failed: {err}");
                    return ExitCode::from(1);
                }
                t
            }
            Err(err) => {
                eprintln!("error: MLIR linalg lowering/verification failed: {err}");
                return ExitCode::from(1);
            }
        }
    } else if lower_scf {
        match avocet_codegen_mlir::emit_scf_memref_mlir(&mir.program, &opts, mode) {
            Ok((m, t, _, _)) => {
                if verify_opt && let Err(err) = avocet_codegen_mlir::verify_mlir_module_full(&m) {
                    eprintln!("error: mlir-opt verification failed: {err}");
                    return ExitCode::from(1);
                }
                t
            }
            Err(err) => {
                eprintln!("error: MLIR scf/memref lowering/verification failed: {err}");
                return ExitCode::from(1);
            }
        }
    } else {
        match avocet_codegen_mlir::emit_avocet_mlir(&mir.program, &opts, mode) {
            Ok((m, t)) => {
                if verify_opt && let Err(err) = avocet_codegen_mlir::verify_mlir_module_full(&m) {
                    eprintln!("error: mlir-opt verification failed: {err}");
                    return ExitCode::from(1);
                }
                t
            }
            Err(err) => {
                eprintln!("error: MLIR lowering/verification failed: {err}");
                return ExitCode::from(1);
            }
        }
    };

    if let Some(out_path) = output {
        if let Err(err) = fs::write(out_path, &text) {
            eprintln!("error: failed to write '{}': {err}", out_path.display());
            return ExitCode::from(2);
        }
    } else {
        print!("{text}");
    }
    ExitCode::SUCCESS
}

#[cfg(not(feature = "mlir"))]
#[allow(clippy::too_many_arguments)]
fn run_emit_mlir(
    _path: &Path,
    _output: Option<&Path>,
    _pretty: bool,
    _lower_scf: bool,
    _lower_linalg: bool,
    _simd: Option<&str>,
    _wasm: bool,
    _target: Option<&str>,
    _emit_wit: bool,
    _emit_llvm_dialect: bool,
    _emit_llvm: bool,
    _gpu: &GpuEmitOptions,
    _verify_opt: bool,
    _error_format: ErrorFormat,
) -> ExitCode {
    eprintln!(
        "error: MLIR backend is disabled in this build; rebuild with `cargo build -p avocet-cli --features mlir`."
    );
    ExitCode::from(2)
}

/// `avocet emit-mlir` GPU outputs (Week 44).
struct GpuEmitOptions {
    gpu: bool,
    ptx: Option<PathBuf>,
    nvvm: Option<PathBuf>,
    spirv: Option<PathBuf>,
    msl: Option<PathBuf>,
}

impl GpuEmitOptions {
    #[cfg_attr(not(feature = "mlir"), allow(dead_code))]
    fn enabled(&self) -> bool {
        self.gpu
            || self.ptx.is_some()
            || self.nvvm.is_some()
            || self.spirv.is_some()
            || self.msl.is_some()
    }
}

/// Runs the GPU outlining pipeline, writes the requested device files, reports outlining
/// decisions on stderr, and returns the host + device MLIR text.
#[cfg(feature = "mlir")]
fn run_gpu_pipeline(
    program: &avocet_mir::MirProgram,
    opts: &avocet_codegen_mlir::MlirLowerOptions,
    mode: avocet_codegen_mlir::MlirPrintMode,
    gpu: &GpuEmitOptions,
    source_path: &Path,
) -> Result<String, ExitCode> {
    let rep = avocet_codegen_mlir::emit_gpu_kernels(program, opts, mode).map_err(|err| {
        eprintln!("error: GPU kernel outlining failed: {err}");
        ExitCode::from(1)
    })?;
    let write = |p: &Path, bytes: &[u8]| {
        fs::write(p, bytes).map_err(|err| {
            eprintln!("error: failed to write '{}': {err}", p.display());
            ExitCode::from(2)
        })
    };
    if let Some(p) = &gpu.ptx {
        write(p, rep.ptx.as_bytes())?;
    }
    if let Some(p) = &gpu.nvvm {
        write(p, rep.nvvm_ir.as_bytes())?;
    }
    if let Some(p) = &gpu.msl {
        write(p, rep.msl.as_bytes())?;
    }
    if let Some(p) = &gpu.spirv {
        if rep.spirv.len() == 1 {
            write(p, &rep.spirv[0].to_bytes())?;
        } else {
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("kernels")
                .to_string();
            for bin in &rep.spirv {
                write(
                    &p.with_file_name(format!("{stem}.{}.spv", bin.kernel)),
                    &bin.to_bytes(),
                )?;
            }
        }
    }
    eprintln!(
        "gpu: {} kernel(s) outlined from {} into gpu.module @{}",
        rep.outline.outlined,
        source_path.display(),
        avocet_codegen_mlir::GPU_MODULE_NAME
    );
    for k in &rep.gpu.kernels {
        eprintln!("  {} <- {} in '{}'", k.name, k.source, k.host_func);
    }
    for s in &rep.outline.skipped {
        eprintln!(
            "  cpu fallback: {} in '{}': {}",
            s.source, s.host_func, s.reason
        );
    }
    for (k, reason) in &rep.msl_skipped {
        eprintln!("  no Metal source for {k}: {reason}");
    }
    Ok(rep.mlir)
}

#[cfg(test)]
mod tests {
    use super::windows_ntstatus_diagnostic;

    #[test]
    fn windows_ntstatus_diagnostic_identifies_dll_and_exception_codes() {
        let dll = windows_ntstatus_diagnostic(0xC000_0135_u32 as i32)
            .expect("STATUS_DLL_NOT_FOUND must be diagnosed");
        assert!(dll.contains("0xC0000135"), "{dll}");
        assert!(dll.contains("STATUS_DLL_NOT_FOUND"), "{dll}");

        let av = windows_ntstatus_diagnostic(0xC000_0005_u32 as i32)
            .expect("STATUS_ACCESS_VIOLATION must be diagnosed");
        assert!(av.contains("0xC0000005"), "{av}");
        assert!(av.contains("STATUS_ACCESS_VIOLATION"), "{av}");

        let stack = windows_ntstatus_diagnostic(0xC000_00FD_u32 as i32)
            .expect("STATUS_STACK_OVERFLOW must be diagnosed");
        assert!(stack.contains("STATUS_STACK_OVERFLOW"), "{stack}");

        let generic = windows_ntstatus_diagnostic(0xC000_DEAD_u32 as i32)
            .expect("unknown 0xC000xxxx NTSTATUS must be diagnosed");
        assert!(generic.contains("0xC000DEAD"), "{generic}");

        // Normal exit codes, negative user exit codes, and Ctrl+C must not trigger NTSTATUS errors.
        assert_eq!(windows_ntstatus_diagnostic(0), None);
        assert_eq!(windows_ntstatus_diagnostic(1), None);
        assert_eq!(windows_ntstatus_diagnostic(101), None);
        assert_eq!(windows_ntstatus_diagnostic(-1), None);
        assert_eq!(windows_ntstatus_diagnostic(0xC000_013A_u32 as i32), None);
    }
}
