//! Cross-platform native linker integration for `avocet build` / `avocet run` (Week 23).
//!
//! Links Cranelift `cranelift-object` `.o`/`.obj` artifacts statically with `avocet-rt`
//! into standalone native executables on Linux, macOS, and Windows.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime};

use avocet_mir::MirProgram;

use crate::aot::{ObjectOptions, compile_module_object, compile_to_object};
use crate::meta::{NativeExport, target_type_name};
use crate::msvc::{find_msvc_lib_exe, find_msvc_toolchain};
use crate::prepare::prepare_program;
use crate::support::ffi::FfiLinkOptions;
use crate::support::project as jit_project;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// The callees of every call in `mir`'s bodies.
pub(crate) fn mir_callees(mir: &MirProgram) -> impl Iterator<Item = &str> {
    mir.functions
        .iter()
        .chain(mir.impls.iter().flat_map(|imp| imp.methods.iter()))
        .map(|f| &f.cfg)
        .chain(mir.tests.iter().map(|t| &t.cfg))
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
}

/// Kind of native artifact produced by an AOT build.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
pub enum BuildArtifactKind {
    /// Standalone native executable linked with `avocet-rt`.
    #[default]
    Executable,
    /// Static library archive (`.lib` on Windows MSVC, `.a` on Unix) containing
    /// compiled module objects without linking `avocet-rt` or requiring `fn main()`.
    StaticLibrary,
    /// Single relocatable object file (`.obj`/`.o`) written without linking or archiving.
    ObjectFile,
}

/// Configuration for building a native executable, static library, or relocatable object file.
#[derive(Clone, Debug)]
pub struct BuildOptions {
    /// Destination path for the resulting executable, static library, or object file.
    pub output_path: PathBuf,
    /// Runtime profile of the program being built, independent of the compiler's profile.
    pub release: bool,
    /// Native artifact kind to emit (`Executable`, `StaticLibrary`, or `ObjectFile`).
    pub artifact_kind: BuildArtifactKind,
    /// Optional explicit Cranelift target triple for cross-compilation (`aarch64-unknown-linux-gnu`,
    /// `riscv64gc-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-unknown-linux-gnu`, ...).
    pub target_triple: Option<String>,
    /// Native libraries / search paths for `use c` imports (RFC-0004, Week 42).
    pub ffi: FfiLinkOptions,
    /// The native exports of a project's native check ([`crate::native_codegen_selection`]):
    /// the exports its modules' objects converge to. With them, every module of a project
    /// compiles once and in parallel; without them, in dependency order until they converge.
    pub native_exports: Option<HashMap<String, NativeExport>>,
    /// The directory of the persistent Cranelift function cache of a project build
    /// (DESIGN-CG-007), or `None` to compile every function. Single-file builds ignore it.
    pub object_cache: Option<PathBuf>,
}

/// Resolved `-l` libraries and `-L` directories handed to the system linker.
#[derive(Clone, Debug, Default)]
struct NativeLibs {
    libs: Vec<String>,
    dirs: Vec<PathBuf>,
    /// Libraries given to the linker as files, whatever `libs` says.
    files: Vec<PathBuf>,
    /// The build ships shared libraries beside the executable, so on Linux and macOS it searches
    /// its own directory for them.
    origin_rpath: bool,
}

impl NativeLibs {
    fn for_programs<'a>(
        opts: &BuildOptions,
        mirs: impl IntoIterator<Item = &'a MirProgram>,
    ) -> Self {
        let mut libs: Vec<String> = Vec::new();
        for mir in mirs {
            for lib in opts.ffi.libraries_for(mir) {
                if !libs.contains(&lib) {
                    libs.push(lib);
                }
            }
        }
        Self {
            libs,
            dirs: opts.ffi.lib_dirs.clone(),
            files: opts.ffi.built.iter().map(|l| l.link_path.clone()).collect(),
            origin_rpath: !opts.ffi.runtime_files.is_empty() || !opts.ffi.built.is_empty(),
        }
    }

    /// `-Wl,-rpath,...` naming the executable's own directory, when it needs one.
    fn rpath_arg(&self, macos: bool) -> Option<String> {
        self.origin_rpath.then(|| {
            let origin = if macos { "@executable_path" } else { "$ORIGIN" };
            format!("-Wl,-rpath,{origin}")
        })
    }

    /// Library files and `-L dir -l lib` arguments for a `cc`-style driver.
    fn cc_args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = self.files.iter().map(Into::into).collect();
        for dir in &self.dirs {
            let mut arg = OsString::from("-L");
            arg.push(dir);
            args.push(arg);
        }
        args.extend(self.libs.iter().map(|l| format!("-l{l}").into()));
        args.extend(self.rpath_arg(cfg!(target_os = "macos")).map(Into::into));
        args
    }
}

/// Summary of a completed AOT build.
#[derive(Clone, Debug)]
pub struct BuildReport {
    pub output_path: PathBuf,
    pub object_bytes: usize,
    pub compile_ms: f64,
    pub link_ms: f64,
    pub total_ms: f64,
    pub linker_used: String,
    /// The linked host runtime, if this build produced a host executable.
    pub runtime: Option<RuntimeInfo>,
    /// Windows linker wall-clock components, when measured.
    pub link_detail: Option<LinkTimings>,
    /// Wall time spent selecting the host runtime.
    pub runtime_search_ms: f64,
    /// How the persistent function cache served a project build's Cranelift functions;
    /// `None` without a cache.
    pub cranelift_cache: Option<crate::object_cache::CacheUse>,
}

/// Wall-clock link phases. The process duration includes operating-system overhead.
#[derive(Clone, Debug)]
pub struct LinkTimings {
    pub toolchain_ms: f64,
    pub response_ms: f64,
    pub process_ms: f64,
    pub cleanup_ms: f64,
}

/// Discovered `avocet-rt` library artifacts on disk.
#[derive(Clone, Debug)]
struct RtArtifacts {
    rlib: Option<PathBuf>,
    staticlib: Option<PathBuf>,
    /// `-L dependency=` directories holding the rlibs `avocet-rt` depends on.
    dep_dirs: Vec<PathBuf>,
    origin: &'static str,
    selected_profile: Option<&'static str>,
    fallback: bool,
}

/// The runtime selected for a host executable and whether another profile was used.
#[derive(Clone, Debug)]
pub struct RuntimeInfo {
    pub path: PathBuf,
    pub origin: &'static str,
    pub selected_profile: Option<&'static str>,
    pub fallback: bool,
}

impl RuntimeInfo {
    pub fn description(&self) -> String {
        let profile = self.selected_profile.unwrap_or("shared");
        format!(
            "{} ({}, {}, {})",
            self.path.display(),
            self.origin,
            profile,
            if self.fallback {
                "fallback"
            } else {
                "no fallback"
            }
        )
    }
}

fn runtime_info(rt: &RtArtifacts, direct: bool) -> Option<RuntimeInfo> {
    let path = if direct {
        rt.staticlib.as_ref()
    } else {
        rt.rlib.as_ref()
    }?;
    Some(RuntimeInfo {
        path: path.clone(),
        origin: rt.origin,
        selected_profile: rt.selected_profile,
        fallback: rt.fallback,
    })
}

/// Resolves the same host runtime that a build would use, for build-cache invalidation.
pub fn host_runtime_info(release: bool) -> Result<RuntimeInfo, String> {
    let rt = find_rt_artifacts(release)?;
    let direct = cfg!(windows) || (cfg!(unix) && rt.staticlib.is_some() && has_cc_linker());
    runtime_info(&rt, direct).ok_or_else(|| "no usable runtime for the host linker".into())
}

/// Compiles `mir` via `cranelift-object` and builds the configured native artifact
/// (executable, static library, or object file).
pub(crate) fn build_native(
    mir: &MirProgram,
    opts: &BuildOptions,
    fat: Option<&avocet_hal::FatBinary>,
) -> Result<BuildReport, String> {
    let total_start = Instant::now();
    if opts.artifact_kind == BuildArtifactKind::Executable
        && let Some(triple) = opts.target_triple.as_deref()
    {
        create_output_dir(&opts.output_path)?;
        return build_cross_native(mir, triple, opts, fat, total_start);
    }
    build_host_object(mir, opts, |emit_c_main| {
        let obj = compile_to_object(
            mir,
            &ObjectOptions {
                module_name: opts
                    .output_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("avocet_aot")
                    .to_string(),
                require_main: opts.artifact_kind == BuildArtifactKind::Executable,
                emit_c_main: emit_c_main && opts.artifact_kind == BuildArtifactKind::Executable,
                target_triple: opts.target_triple.clone(),
                llvm_symbols: HashSet::new(),
                function_cache: None,
            },
            fat,
        )?;
        Ok((obj.bytes, obj.compile_ms))
    })
}

/// A mixed Release build (Week 93): `llvm` compiles the functions named by `llvm_symbols` into
/// an LLVM object, Cranelift compiles the rest with the entry point, and both are linked.
pub fn build_mixed_host(
    mir: &MirProgram,
    opts: &BuildOptions,
    llvm_symbols: HashSet<String>,
    llvm: impl FnOnce() -> Result<(Vec<u8>, f64), String>,
) -> Result<BuildReport, String> {
    build_host_objects(mir, opts, |emit_c_main| {
        let (llvm_object, llvm_ms) = llvm()?;
        let obj = compile_to_object(
            mir,
            &ObjectOptions {
                module_name: opts
                    .output_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("avocet_aot")
                    .to_string(),
                require_main: opts.artifact_kind == BuildArtifactKind::Executable,
                emit_c_main: emit_c_main && opts.artifact_kind == BuildArtifactKind::Executable,
                target_triple: None,
                llvm_symbols,
                function_cache: None,
            },
            None,
        )?;
        Ok((vec![obj.bytes, llvm_object], obj.compile_ms + llvm_ms))
    })
}

/// Writes, archives, or links an object produced by a host backend. The callback emits a C main
/// only when the system linker uses the runtime static library directly.
pub fn build_host_object(
    mir: &MirProgram,
    opts: &BuildOptions,
    compile: impl FnOnce(bool) -> Result<(Vec<u8>, f64), String>,
) -> Result<BuildReport, String> {
    build_host_objects(mir, opts, |emit_c_main| {
        compile(emit_c_main).map(|(object, ms)| (vec![object], ms))
    })
}

/// [`build_host_object`] for several objects; only a single object can be written alone.
fn build_host_objects(
    mir: &MirProgram,
    opts: &BuildOptions,
    compile: impl FnOnce(bool) -> Result<(Vec<Vec<u8>>, f64), String>,
) -> Result<BuildReport, String> {
    let total_start = Instant::now();
    create_output_dir(&opts.output_path)?;

    if opts.artifact_kind == BuildArtifactKind::ObjectFile {
        let (objects, compile_ms) = compile(false)?;
        let [object] = objects.as_slice() else {
            return Err(
                "an object file holds one backend's code; build an executable instead".into(),
            );
        };
        fs::write(&opts.output_path, object).map_err(|e| {
            format!(
                "failed to write object file '{}': {e}",
                opts.output_path.display()
            )
        })?;
        let target_label = opts.target_triple.as_deref().unwrap_or("host");
        return Ok(BuildReport {
            output_path: opts.output_path.clone(),
            object_bytes: object.len(),
            compile_ms,
            link_ms: 0.0,
            total_ms: total_start.elapsed().as_secs_f64() * 1000.0,
            linker_used: format!("none (--emit-obj, target={target_label})"),
            runtime: None,
            link_detail: None,
            runtime_search_ms: 0.0,
            cranelift_cache: None,
        });
    }

    if opts.artifact_kind == BuildArtifactKind::StaticLibrary {
        let (objects, compile_ms) = compile(false)?;
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let obj_ext = object_file_extension(opts.target_triple.as_deref());
        let tmp_dir = std::env::temp_dir().join(format!("avocet_lib_{pid}_{seq}"));
        fs::create_dir_all(&tmp_dir).map_err(|e| {
            format!(
                "failed to create temporary archive directory '{}': {e}",
                tmp_dir.display()
            )
        })?;
        let mut obj_paths = Vec::with_capacity(objects.len());
        for (k, object) in objects.iter().enumerate() {
            let tmp_obj = tmp_dir.join(format!("obj_{k:03}.{obj_ext}"));
            if let Err(e) = fs::write(&tmp_obj, object) {
                let _ = fs::remove_dir_all(&tmp_dir);
                return Err(format!(
                    "failed to write temporary object '{}': {e}",
                    tmp_obj.display()
                ));
            }
            obj_paths.push(tmp_obj);
        }
        let object_bytes = objects.iter().map(Vec::len).sum();
        let archive_start = Instant::now();
        let archive_result =
            archive_static_library(&obj_paths, &opts.output_path, opts.target_triple.as_deref());
        let _ = fs::remove_dir_all(&tmp_dir);
        let linker_used = archive_result?;
        let link_ms = archive_start.elapsed().as_secs_f64() * 1000.0;
        return Ok(BuildReport {
            output_path: opts.output_path.clone(),
            object_bytes,
            compile_ms,
            link_ms,
            total_ms: total_start.elapsed().as_secs_f64() * 1000.0,
            linker_used,
            runtime: None,
            link_detail: None,
            runtime_search_ms: 0.0,
            cranelift_cache: None,
        });
    }

    if opts.target_triple.is_some() {
        return Err("host object linker requires the host target".into());
    }

    let native = NativeLibs::for_programs(opts, [mir]);
    let runtime_start = Instant::now();
    let rt = find_rt_artifacts(opts.release)?;
    let runtime_search_ms = runtime_start.elapsed().as_secs_f64() * 1000.0;
    let prefer_direct_cc =
        cfg!(windows) || (cfg!(unix) && rt.staticlib.is_some() && has_cc_linker());

    let (objects, compile_ms) = compile(prefer_direct_cc)?;

    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let obj_ext = if cfg!(windows) { "obj" } else { "o" };
    let mut obj_paths = Vec::with_capacity(objects.len());
    for (k, object) in objects.iter().enumerate() {
        let tmp_obj = std::env::temp_dir().join(format!("avocet_aot_{pid}_{seq}_{k}.{obj_ext}"));
        fs::write(&tmp_obj, object).map_err(|e| {
            format!(
                "failed to write temporary object '{}': {e}",
                tmp_obj.display()
            )
        })?;
        obj_paths.push(tmp_obj);
    }
    let object_bytes = objects.iter().map(Vec::len).sum();

    let link_start = Instant::now();
    let mut link_detail = None;
    let link_result = if cfg!(windows) {
        link_with_msvc(
            &obj_paths,
            rt.staticlib.as_deref(),
            &native,
            &opts.output_path,
        )
        .map(|(name, detail)| {
            link_detail = Some(detail);
            name
        })
    } else if prefer_direct_cc {
        let staticlib = rt.staticlib.as_ref().expect("checked is_some above");
        link_with_cc(&obj_paths, staticlib, &native, &opts.output_path)
    } else if let Some(rlib) = &rt.rlib {
        link_with_rustc(&obj_paths, rlib, &rt.dep_dirs, &native, &opts.output_path)
            .map(|()| "rustc (native linker + avocet-rt)".to_string())
    } else {
        Err(
            "could not locate `libavocet_rt.rlib` or `libavocet_rt.a`; build `avocet-rt` first (`cargo build -p avocet-rt`) or set AVOCET_RT_DIR"
                .to_string(),
        )
    };
    for tmp_obj in &obj_paths {
        let _ = fs::remove_file(tmp_obj);
    }
    let linker_used = link_result?;
    let link_ms = link_start.elapsed().as_secs_f64() * 1000.0;

    Ok(BuildReport {
        output_path: opts.output_path.clone(),
        object_bytes,
        compile_ms,
        link_ms,
        total_ms: total_start.elapsed().as_secs_f64() * 1000.0,
        linker_used,
        runtime: runtime_info(&rt, prefer_direct_cc),
        link_detail,
        runtime_search_ms,
        cranelift_cache: None,
    })
}

fn create_output_dir(output: &Path) -> Result<(), String> {
    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| {
            format!(
                "failed to create output directory '{}': {e}",
                parent.display()
            )
        })?;
    }
    Ok(())
}

/// The LLVM part of a mixed Release workspace build (Week 94): per module, the module ABI
/// symbols (`avocet_mod_<mod>_fn_<name>`) its LLVM object defines, and the LLVM objects.
pub struct LlvmModules {
    pub symbols: HashMap<String, HashSet<String>>,
    pub objects: Vec<Vec<u8>>,
    pub compile_ms: f64,
}

/// Compiles every module of a project to a Cranelift object, importing the functions named in
/// `llvm` instead of compiling them.
fn compile_project_objects(
    modules: &[(String, &MirProgram)],
    entry_module: &str,
    opts: &BuildOptions,
    fat: Option<&avocet_hal::FatBinary>,
    llvm: Option<&HashMap<String, HashSet<String>>>,
    emit_c_main: bool,
) -> Result<Vec<crate::aot::AotObjectArtifact>, String> {
    let base_name = opts
        .output_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("avocet_pkg")
        .to_string();
    let compile =
        |mod_name: &String, mir: &MirProgram, native_exports: &HashMap<String, NativeExport>| {
            let is_entry = *mod_name == entry_module;
            compile_module_object(
                mod_name,
                mir,
                modules,
                is_entry,
                &ObjectOptions {
                    module_name: base_name.clone(),
                    require_main: is_entry && opts.artifact_kind == BuildArtifactKind::Executable,
                    emit_c_main: is_entry
                        && emit_c_main
                        && opts.artifact_kind == BuildArtifactKind::Executable,
                    target_triple: opts.target_triple.clone(),
                    llvm_symbols: llvm
                        .and_then(|symbols| symbols.get(mod_name))
                        .cloned()
                        .unwrap_or_default(),
                    function_cache: opts.object_cache.as_deref().map(|dir| {
                        crate::object_cache::cranelift_pack_path(
                            dir,
                            mod_name,
                            opts.target_triple.as_deref(),
                        )
                    }),
                },
                fat,
                native_exports,
            )
        };
    // Pre-populate native exports for every module so a dependency specialization that calls
    // back into a caller's impl method (`lib.first_name$app_2eUser` calling `app.User::name`)
    // sees the caller's native export on the very first compilation pass.
    let mut native_exports = HashMap::new();
    for (mod_name, raw_mir) in modules {
        let mir = prepare_program(raw_mir);
        let local_types = jit_project::local_types(&mir);
        let qualify = |ty: &avocet_hir::Ty| jit_project::qualify_ty(ty, mod_name, &local_types);
        for f in &mir.functions {
            if f.sig.generic_params.is_empty() && (f.sig.is_pub || f.sig.is_synthesized()) {
                native_exports.insert(
                    format!("{mod_name}.{}", f.sig.name),
                    NativeExport {
                        return_type: qualify(&f.sig.return_type),
                        owned_params: jit_project::owned_param_flags(f),
                    },
                );
            }
        }
        for imp in mir.impls.iter().filter(|imp| imp.generic_params.is_empty()) {
            let tname = target_type_name(&imp.target_type);
            let local = !tname.contains('.') && local_types.contains(tname.as_str());
            if !local {
                continue;
            }
            for m in imp
                .methods
                .iter()
                .filter(|m| m.sig.generic_params.is_empty())
            {
                native_exports.insert(
                    format!("{mod_name}.{tname}::{}", m.sig.name),
                    NativeExport {
                        return_type: qualify(&m.sig.return_type),
                        owned_params: jit_project::owned_param_flags(m),
                    },
                );
            }
        }
    }
    if let Some(known) = &opts.native_exports {
        native_exports.extend(
            known
                .iter()
                .map(|(name, export)| (name.clone(), export.clone())),
        );
        return compile_parallel(modules, |(mod_name, mir)| {
            compile(mod_name, mir, &native_exports)
        });
    }
    let mut objects = Vec::with_capacity(modules.len());
    let mut seen = Vec::with_capacity(modules.len());
    for (mod_name, mir) in modules {
        let obj = compile(mod_name, mir, &native_exports)?;
        seen.push(native_exports.keys().cloned().collect::<HashSet<_>>());
        native_exports.extend(obj.native_exports.clone());
        objects.push(obj);
    }
    // An instance a dependency compiles for its caller's type calls the caller's methods back
    // (`lib.first_name$app_2eUser` calls `app.User::name`): such a module is compiled again
    // with the exports of the modules after it, until no module calls one it did not see.
    for _ in 0..modules.len() {
        let mut changed = false;
        for (i, (mod_name, mir)) in modules.iter().enumerate() {
            let unseen = mir_callees(mir)
                .any(|callee| native_exports.contains_key(callee) && !seen[i].contains(callee));
            if !unseen {
                continue;
            }
            let obj = compile(mod_name, mir, &native_exports)?;
            seen[i] = native_exports.keys().cloned().collect();
            for (name, export) in &obj.native_exports {
                changed |= !native_exports.contains_key(name);
                native_exports.insert(name.clone(), export.clone());
            }
            objects[i] = obj;
        }
        if !changed {
            break;
        }
    }
    Ok(objects)
}

/// Runs `compile` for every module, one thread per available CPU at most, and returns the
/// results in module order; the first error in that order is returned.
fn compile_parallel<T: Send>(
    modules: &[(String, &MirProgram)],
    compile: impl Fn(&(String, &MirProgram)) -> Result<T, String> + Sync,
) -> Result<Vec<T>, String> {
    let workers = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(modules.len());
    if workers <= 1 {
        return modules.iter().map(compile).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut results: Vec<Option<Result<T, String>>> = modules.iter().map(|_| None).collect();
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(module) = modules.get(index) else {
                            break done;
                        };
                        done.push((index, compile(module)));
                    }
                })
            })
            .collect();
        for handle in handles {
            for (index, result) in handle.join().expect("module compile worker panicked") {
                results[index] = Some(result);
            }
        }
    });
    results
        .into_iter()
        .map(|result| result.expect("every module is compiled"))
        .collect()
}

/// Compiles a multi-module/multi-package project into per-module relocatable `.o`/`.obj` files
/// and statically links all of them together with `avocet-rt` into a single native executable.
/// `llvm` adds the LLVM objects of a mixed Release build and the functions they define.
pub(crate) fn build_project_native(
    modules: &[(String, &MirProgram)],
    entry_module: &str,
    opts: &BuildOptions,
    fat: Option<&avocet_hal::FatBinary>,
    llvm: Option<LlvmModules>,
) -> Result<BuildReport, String> {
    let total_start = Instant::now();

    if let Some(parent) = opts.output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| {
            format!(
                "failed to create output directory '{}': {e}",
                parent.display()
            )
        })?;
    }

    if !modules.iter().any(|(name, _)| name == entry_module) {
        return Err(format!(
            "entry module '{entry_module}' not found in project build graph"
        ));
    }

    let runtime_start = Instant::now();
    let (native, rt, prefer_direct_cc) = if opts.artifact_kind == BuildArtifactKind::Executable {
        let native = NativeLibs::for_programs(opts, modules.iter().map(|(_, m)| *m));
        let rt = find_rt_artifacts(opts.release)?;
        let prefer_direct_cc =
            cfg!(windows) || (cfg!(unix) && rt.staticlib.is_some() && has_cc_linker());
        (Some(native), Some(rt), prefer_direct_cc)
    } else {
        (None, None, false)
    };
    let runtime_search_ms = if rt.is_some() {
        runtime_start.elapsed().as_secs_f64() * 1000.0
    } else {
        0.0
    };

    let pid = std::process::id();
    let obj_ext = object_file_extension(opts.target_triple.as_deref());
    let static_lib_dir = if opts.artifact_kind == BuildArtifactKind::StaticLibrary {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("avocet_lib_{pid}_{seq}"));
        fs::create_dir_all(&dir).map_err(|e| {
            format!(
                "failed to create temporary archive directory '{}': {e}",
                dir.display()
            )
        })?;
        Some(dir)
    } else {
        None
    };
    let mut tmp_objs: Vec<PathBuf> = Vec::with_capacity(modules.len());
    let mut total_obj_bytes = 0usize;
    let mut total_compile_ms = 0.0f64;

    let objects = match compile_project_objects(
        modules,
        entry_module,
        opts,
        fat,
        llvm.as_ref().map(|l| &l.symbols),
        prefer_direct_cc,
    ) {
        Ok(objs) => objs,
        Err(err) => {
            if let Some(dir) = &static_lib_dir {
                let _ = fs::remove_dir_all(dir);
            }
            return Err(err);
        }
    };
    let mut cranelift_cache = opts
        .object_cache
        .as_ref()
        .map(|_| crate::object_cache::CacheUse::default());
    for (idx, ((mod_name, _), obj)) in modules.iter().zip(objects).enumerate() {
        let is_entry = *mod_name == entry_module;
        total_obj_bytes += obj.bytes.len();
        total_compile_ms += obj.compile_ms;
        if let (Some(total), Some(used)) = (&mut cranelift_cache, obj.cache_use) {
            *total += used;
        }

        if opts.artifact_kind == BuildArtifactKind::ObjectFile {
            if is_entry {
                fs::write(&opts.output_path, &obj.bytes).map_err(|e| {
                    format!(
                        "failed to write object file '{}': {e}",
                        opts.output_path.display()
                    )
                })?;
            }
            continue;
        }

        let safe_mod = mod_name.replace(['.', '-'], "_");
        let tmp_obj = if let Some(dir) = &static_lib_dir {
            dir.join(format!("clif_{idx:03}_{safe_mod}.{obj_ext}"))
        } else {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            std::env::temp_dir().join(format!("avocet_pkg_{safe_mod}_{pid}_{seq}.{obj_ext}"))
        };
        if let Err(e) = fs::write(&tmp_obj, &obj.bytes) {
            if let Some(dir) = &static_lib_dir {
                let _ = fs::remove_dir_all(dir);
            } else {
                for obj in &tmp_objs {
                    let _ = fs::remove_file(obj);
                }
            }
            return Err(format!(
                "failed to write temporary object '{}': {e}",
                tmp_obj.display()
            ));
        }
        tmp_objs.push(tmp_obj);
    }

    if let Some(llvm) = &llvm {
        if opts.artifact_kind == BuildArtifactKind::ObjectFile {
            return Err(
                "an object file holds one backend's code; build an executable or library instead"
                    .into(),
            );
        }
        total_compile_ms += llvm.compile_ms;
        for (k, object) in llvm.objects.iter().enumerate() {
            total_obj_bytes += object.len();
            let tmp_obj = if let Some(dir) = &static_lib_dir {
                dir.join(format!("llvm_{k:03}.{obj_ext}"))
            } else {
                let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
                std::env::temp_dir().join(format!("avocet_pkg_llvm{k}_{pid}_{seq}.{obj_ext}"))
            };
            if let Err(e) = fs::write(&tmp_obj, object) {
                if let Some(dir) = &static_lib_dir {
                    let _ = fs::remove_dir_all(dir);
                } else {
                    for obj in &tmp_objs {
                        let _ = fs::remove_file(obj);
                    }
                }
                return Err(format!(
                    "failed to write temporary object '{}': {e}",
                    tmp_obj.display()
                ));
            }
            tmp_objs.push(tmp_obj);
        }
    }

    if opts.artifact_kind == BuildArtifactKind::ObjectFile {
        return Ok(BuildReport {
            output_path: opts.output_path.clone(),
            object_bytes: total_obj_bytes,
            compile_ms: total_compile_ms,
            link_ms: 0.0,
            total_ms: total_start.elapsed().as_secs_f64() * 1000.0,
            linker_used: "none (--emit-obj)".to_string(),
            runtime: None,
            link_detail: None,
            runtime_search_ms: 0.0,
            cranelift_cache,
        });
    }

    let link_start = Instant::now();
    let mut link_detail = None;
    let link_result = if opts.artifact_kind == BuildArtifactKind::StaticLibrary {
        archive_static_library(&tmp_objs, &opts.output_path, opts.target_triple.as_deref())
    } else {
        let native = native.as_ref().expect("executable native libs");
        let rt = rt.as_ref().expect("executable rt artifacts");
        if cfg!(windows) {
            link_with_msvc(
                &tmp_objs,
                rt.staticlib.as_deref(),
                native,
                &opts.output_path,
            )
            .map(|(name, detail)| {
                link_detail = Some(detail);
                name
            })
        } else if prefer_direct_cc {
            let staticlib = rt.staticlib.as_ref().expect("checked is_some above");
            link_with_cc(&tmp_objs, staticlib, native, &opts.output_path)
        } else if let Some(rlib) = &rt.rlib {
            link_with_rustc(&tmp_objs, rlib, &rt.dep_dirs, native, &opts.output_path)
                .map(|()| "rustc (native linker + avocet-rt)".to_string())
        } else {
            Err(
                "could not locate `libavocet_rt.rlib` or `libavocet_rt.a`; build `avocet-rt` first (`cargo build -p avocet-rt`) or set AVOCET_RT_DIR"
                    .to_string(),
            )
        }
    };
    if let Some(dir) = &static_lib_dir {
        let _ = fs::remove_dir_all(dir);
    } else {
        for obj in &tmp_objs {
            let _ = fs::remove_file(obj);
        }
    }
    let linker_used = link_result?;
    let link_ms = link_start.elapsed().as_secs_f64() * 1000.0;
    // The packs of modules this project no longer has (DESIGN-CG-007 capacity policy).
    if let Some(dir) = &opts.object_cache {
        let names: Vec<&str> = modules.iter().map(|(name, _)| name.as_str()).collect();
        crate::object_cache::remove_stale_cranelift_packs(
            dir,
            &names,
            opts.target_triple.as_deref(),
        );
    }

    Ok(BuildReport {
        output_path: opts.output_path.clone(),
        object_bytes: total_obj_bytes,
        compile_ms: total_compile_ms,
        link_ms,
        total_ms: total_start.elapsed().as_secs_f64() * 1000.0,
        linker_used,
        runtime: rt
            .as_ref()
            .and_then(|rt| runtime_info(rt, prefer_direct_cc)),
        link_detail,
        runtime_search_ms,
        cranelift_cache,
    })
}

fn is_windows_target(target_triple: Option<&str>) -> bool {
    target_triple.map_or(cfg!(windows), |triple| triple.contains("windows"))
}

fn object_file_extension(target_triple: Option<&str>) -> &'static str {
    if is_windows_target(target_triple) {
        "obj"
    } else {
        "o"
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum ArchiverKind {
    /// MSVC `lib.exe` or LLVM `llvm-lib` (`/NOLOGO /IGNORE:4221 /OUT:<out> @<rsp>`).
    MsvcLib,
    /// POSIX `ar` or `llvm-ar` (`rcs <out> ...`).
    PosixAr,
}

struct ArchiverTool {
    program: PathBuf,
    kind: ArchiverKind,
    label: String,
}

fn find_on_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
        if cfg!(windows) && !bin.ends_with(".exe") {
            let exe = dir.join(format!("{bin}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

fn find_llvm_bin_tool(tool_name: &str) -> Option<PathBuf> {
    if let Some(found) = find_on_path(tool_name) {
        return Some(found);
    }
    let exe_name = if cfg!(windows) && !tool_name.ends_with(".exe") {
        format!("{tool_name}.exe")
    } else {
        tool_name.to_string()
    };
    if let Ok(explicit_clang) = std::env::var("AVOCET_LLVM_CLANG")
        && let Some(dir) = Path::new(&explicit_clang).parent()
    {
        let sibling = dir.join(&exe_name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramW6432"] {
            if let Some(root) = std::env::var_os(var) {
                let candidate = Path::new(&root).join("LLVM").join("bin").join(&exe_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn find_archiver(target_triple: Option<&str>) -> Result<ArchiverTool, String> {
    if let Ok(explicit) = std::env::var("AVOCET_AR")
        && !explicit.trim().is_empty()
    {
        let program = PathBuf::from(explicit.trim());
        let stem = program
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("ar")
            .to_ascii_lowercase();
        let kind = if stem == "lib" || stem == "llvm-lib" {
            ArchiverKind::MsvcLib
        } else {
            ArchiverKind::PosixAr
        };
        let name = program
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&stem)
            .to_string();
        return Ok(ArchiverTool {
            program,
            kind,
            label: format!("{name} (staticlib)"),
        });
    }

    let is_windows_coff = is_windows_target(target_triple);
    if cfg!(windows) {
        if is_windows_coff {
            if let Some(program) = find_on_path("lib") {
                return Ok(ArchiverTool {
                    program,
                    kind: ArchiverKind::MsvcLib,
                    label: "lib.exe (staticlib)".to_string(),
                });
            }
            if let Some(program) = find_llvm_bin_tool("llvm-lib") {
                return Ok(ArchiverTool {
                    program,
                    kind: ArchiverKind::MsvcLib,
                    label: "llvm-lib (staticlib)".to_string(),
                });
            }
            if let Some(program) = find_llvm_bin_tool("llvm-ar") {
                return Ok(ArchiverTool {
                    program,
                    kind: ArchiverKind::PosixAr,
                    label: "llvm-ar (staticlib)".to_string(),
                });
            }
            if let Some(program) = find_msvc_lib_exe() {
                return Ok(ArchiverTool {
                    program,
                    kind: ArchiverKind::MsvcLib,
                    label: "lib.exe (staticlib)".to_string(),
                });
            }
            return Err(
                "could not locate a static library archiver (`lib.exe`, `llvm-lib`, or `llvm-ar`); install Visual Studio Build Tools or LLVM, or set AVOCET_AR"
                    .to_string(),
            );
        }
        if let Some(program) = find_llvm_bin_tool("llvm-ar") {
            return Ok(ArchiverTool {
                program,
                kind: ArchiverKind::PosixAr,
                label: "llvm-ar (staticlib)".to_string(),
            });
        }
        if let Some(program) = find_on_path("ar") {
            return Ok(ArchiverTool {
                program,
                kind: ArchiverKind::PosixAr,
                label: "ar (staticlib)".to_string(),
            });
        }
        return Err(
            "could not locate a cross-target archiver (`llvm-ar` or `ar`); install LLVM or set AVOCET_AR"
                .to_string(),
        );
    }

    if let Some(program) = find_on_path("ar") {
        return Ok(ArchiverTool {
            program,
            kind: ArchiverKind::PosixAr,
            label: "ar (staticlib)".to_string(),
        });
    }
    for bin in [
        "llvm-ar",
        "llvm-ar-20",
        "llvm-ar-19",
        "llvm-ar-18",
        "llvm-ar-17",
    ] {
        if let Some(program) = find_on_path(bin) {
            return Ok(ArchiverTool {
                program,
                kind: ArchiverKind::PosixAr,
                label: format!("{bin} (staticlib)"),
            });
        }
    }
    Err(
        "could not locate a static library archiver (`ar` or `llvm-ar`); install binutils/Xcode CLT or LLVM, or set AVOCET_AR"
            .to_string(),
    )
}

/// Packages compiled object files into a static library archive (`.lib` on Windows, `.a` on Unix).
///
/// Writes into a fresh sibling temporary archive and replaces `output_path` so stale members from
/// previous builds never remain inside the archive.
fn archive_static_library(
    obj_paths: &[PathBuf],
    output_path: &Path,
    target_triple: Option<&str>,
) -> Result<String, String> {
    if obj_paths.is_empty() {
        return Err("cannot archive static library with zero object files".to_string());
    }
    create_output_dir(output_path)?;
    let archiver = find_archiver(target_triple)?;

    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = output_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let tmp_out = output_path.with_file_name(format!(".{pid}-{seq}-{file_name}"));
    let _ = fs::remove_file(&tmp_out);

    let mut rsp_path: Option<PathBuf> = None;
    let mut cmd = Command::new(&archiver.program);
    match archiver.kind {
        ArchiverKind::MsvcLib => {
            let rsp = std::env::temp_dir().join(format!("avocet_ar_{pid}_{seq}.rsp"));
            let mut body = String::new();
            for obj in obj_paths {
                body.push('"');
                body.push_str(&obj.to_string_lossy());
                body.push_str("\"\n");
            }
            fs::write(&rsp, body).map_err(|e| {
                format!(
                    "failed to write archiver response file '{}': {e}",
                    rsp.display()
                )
            })?;
            cmd.arg("/NOLOGO")
                .arg("/IGNORE:4221")
                .arg(format!("/OUT:{}", tmp_out.display()))
                .arg(format!("@{}", rsp.display()));
            rsp_path = Some(rsp);
        }
        ArchiverKind::PosixAr => {
            cmd.arg("rcs").arg(&tmp_out);
            if cfg!(windows) {
                // LLVM's GNU response file parser treats `\` as an escape character, so normalize
                // Windows paths to `/` inside `@rsp`.
                let rsp = std::env::temp_dir().join(format!("avocet_ar_{pid}_{seq}.rsp"));
                let mut body = String::new();
                for obj in obj_paths {
                    body.push('"');
                    body.push_str(&obj.to_string_lossy().replace('\\', "/"));
                    body.push_str("\"\n");
                }
                fs::write(&rsp, body).map_err(|e| {
                    format!(
                        "failed to write archiver response file '{}': {e}",
                        rsp.display()
                    )
                })?;
                cmd.arg(format!("@{}", rsp.display()));
                rsp_path = Some(rsp);
            } else {
                for obj in obj_paths {
                    cmd.arg(obj);
                }
            }
        }
    }

    let out = cmd.output().map_err(|e| {
        if let Some(rsp) = &rsp_path {
            let _ = fs::remove_file(rsp);
        }
        let _ = fs::remove_file(&tmp_out);
        format!(
            "failed to invoke archiver '{}': {e}",
            archiver.program.display()
        )
    })?;
    if let Some(rsp) = &rsp_path {
        let _ = fs::remove_file(rsp);
    }
    if !out.status.success() {
        let _ = fs::remove_file(&tmp_out);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let detail = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        return Err(format!(
            "static library archiver '{}' failed:\n{detail}",
            archiver.program.display()
        ));
    }

    if output_path.exists() {
        let _ = fs::remove_file(output_path);
    }
    fs::rename(&tmp_out, output_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_out);
        format!(
            "failed to move static library '{}' into place at '{}': {e}",
            tmp_out.display(),
            output_path.display()
        )
    })?;
    Ok(archiver.label)
}

/// The C compiler driver of a Unix host: `AVOCET_CC`, or `cc`.
pub fn host_cc() -> std::ffi::OsString {
    std::env::var_os("AVOCET_CC").unwrap_or_else(|| "cc".into())
}

fn has_cc_linker() -> bool {
    Command::new(host_cc())
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// rustc's MSVC dynamic-library search checks each `-L native` directory in order, trying
/// `<name>.lib`, `lib<name>.dll.a`, then `lib<name>.a` in each directory. A name that already
/// has an extension is still a name (e.g. `foo.lib` searches `foo.lib.lib`).
fn msvc_named_library(name: &str, dirs: &[PathBuf]) -> OsString {
    let names = [
        format!("{name}.lib"),
        format!("lib{name}.dll.a"),
        format!("lib{name}.a"),
    ];
    for dir in dirs {
        for candidate in &names {
            let path = dir.join(candidate);
            if path.exists() {
                return path.into_os_string();
            }
        }
    }
    names[0].clone().into()
}

fn msvc_native_args(native: &NativeLibs) -> Vec<OsString> {
    let mut args = Vec::new();
    for dir in &native.dirs {
        let mut arg = OsString::from("/LIBPATH:");
        arg.push(dir);
        args.push(arg);
    }
    args.extend(
        native
            .libs
            .iter()
            .map(|name| msvc_named_library(name, &native.dirs)),
    );
    args
}

/// The linker that `AVOCET_LINKER` asks for on Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowsLinker {
    /// LLVM `lld-link` when it is installed, otherwise MSVC `link.exe`.
    Auto,
    Msvc,
    Lld,
}

impl WindowsLinker {
    fn parse(value: Option<&str>) -> Result<Self, String> {
        match value.map(str::trim) {
            None | Some("") => Ok(Self::Auto),
            Some("msvc") => Ok(Self::Msvc),
            Some("lld") => Ok(Self::Lld),
            Some(other) => Err(format!(
                "AVOCET_LINKER is '{other}', but it must be 'msvc' or 'lld'"
            )),
        }
    }

    /// The `lld-link` to use, or `None` for `link.exe`. `find` is called only when it matters.
    fn lld_link(self, find: impl FnOnce() -> Option<PathBuf>) -> Result<Option<PathBuf>, String> {
        match self {
            Self::Msvc => Ok(None),
            Self::Auto => Ok(find()),
            Self::Lld => find().map(Some).ok_or_else(|| {
                "AVOCET_LINKER is 'lld', but lld-link.exe was not found on PATH, beside AVOCET_LLVM_CLANG or in the default LLVM directory".to_string()
            }),
        }
    }
}

/// Links the same static runtime in a development tree and an extracted release package. Both
/// linkers take the same arguments and the libraries of the MSVC tools and the Windows SDK.
fn link_with_msvc(
    objects: &[PathBuf],
    runtime: Option<&Path>,
    native: &NativeLibs,
    output: &Path,
) -> Result<(String, LinkTimings), String> {
    let runtime = runtime.ok_or_else(|| "could not locate `avocet_rt.lib`; build `avocet-rt` (`cargo build -p avocet-rt`) or set AVOCET_RT_DIR".to_string())?;
    let started = Instant::now();
    let tools = find_msvc_toolchain()?;
    let choice = std::env::var("AVOCET_LINKER").ok();
    let lld =
        WindowsLinker::parse(choice.as_deref())?.lld_link(|| find_llvm_bin_tool("lld-link"))?;
    let (linker, name) = match lld {
        Some(path) => (path, "LLVM lld-link"),
        None => (tools.linker(), "MSVC link.exe"),
    };
    let toolchain_ms = started.elapsed().as_secs_f64() * 1000.0;
    let response_started = Instant::now();
    let mut command = Command::new(&linker);
    command.env("LIB", &tools.lib);
    let mut args: Vec<OsString> = vec![
        "/NOLOGO".into(),
        "/SUBSYSTEM:CONSOLE".into(),
        "/NXCOMPAT".into(),
        "/OPT:REF,NOICF".into(),
    ];
    let mut out_arg = OsString::from("/OUT:");
    out_arg.push(output);
    args.push(out_arg);
    args.extend(objects.iter().map(OsString::from));
    args.push(runtime.into());
    args.extend(msvc_native_args(native));
    args.extend(
        include_str!("windows-native-static-libs.txt")
            .split_whitespace()
            .map(OsString::from),
    );
    // rustc placed explicit `-C link-arg` files after its named native and system libraries.
    args.extend(native.files.iter().map(OsString::from));
    // LINK reads UTF-16 response files, preserving Unicode paths and avoiding the Windows
    // command-line length limit for large workspaces.
    let rsp = std::env::temp_dir().join(format!(
        "avocet_link_{}_{}.rsp",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut text = String::new();
    for arg in args {
        let arg = arg.to_string_lossy();
        text.push('"');
        let mut slashes = 0;
        for ch in arg.chars() {
            if ch == '\\' {
                slashes += 1;
                continue;
            }
            if ch == '"' {
                text.push_str(&"\\".repeat(slashes * 2 + 1));
            } else {
                text.push_str(&"\\".repeat(slashes));
            }
            slashes = 0;
            text.push(ch);
        }
        text.push_str(&"\\".repeat(slashes * 2));
        text.push_str("\"\n");
    }
    let bytes: Vec<u8> = std::iter::once(0xfeff)
        .chain(text.encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    fs::write(&rsp, bytes).map_err(|e| {
        format!(
            "failed to write linker response file '{}': {e}",
            rsp.display()
        )
    })?;
    let mut response = OsString::from("@");
    response.push(&rsp);
    let response_ms = response_started.elapsed().as_secs_f64() * 1000.0;
    let process_started = Instant::now();
    let result = command.arg(response).output();
    let process_ms = process_started.elapsed().as_secs_f64() * 1000.0;
    let cleanup_started = Instant::now();
    let _ = fs::remove_file(&rsp);
    let cleanup_ms = cleanup_started.elapsed().as_secs_f64() * 1000.0;
    let result =
        result.map_err(|e| format!("failed to invoke {name} '{}': {e}", linker.display()))?;
    if !result.status.success() {
        return Err(format!(
            "{name} failed:\n{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    Ok((
        format!("{name} (staticlib)"),
        LinkTimings {
            toolchain_ms,
            response_ms,
            process_ms,
            cleanup_ms,
        },
    ))
}

/// Whether the default Linux link uses LLVM `lld`: it links the large `avocet-rt` staticlib
/// several times faster than GNU ld. `AVOCET_CC` selects a linker explicitly and turns this off.
fn use_lld() -> bool {
    cfg!(target_os = "linux")
        && std::env::var_os("AVOCET_CC").is_none()
        && Command::new("ld.lld")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
}

/// Links with the host C compiler and returns the linker description for the build summary.
fn link_with_cc(
    obj_paths: &[PathBuf],
    staticlib: &Path,
    native: &NativeLibs,
    output_path: &Path,
) -> Result<String, String> {
    let cc = host_cc();
    let lld = use_lld();
    let mut cmd = Command::new(&cc);
    if lld {
        cmd.arg("-fuse-ld=lld");
    }
    for obj in obj_paths {
        cmd.arg(obj);
    }
    cmd.arg(staticlib).arg("-o").arg(output_path);
    // The runtime also holds HTTP, TLS and GPU code that most programs never call.
    cmd.arg(if cfg!(target_os = "macos") {
        "-Wl,-dead_strip"
    } else {
        "-Wl,--gc-sections"
    });
    cmd.args(native.cc_args());
    if cfg!(target_os = "macos") {
        cmd.args(["-lpthread", "-lm", "-liconv"]);
    } else {
        cmd.args(["-lpthread", "-ldl", "-lm"]);
    }
    let out = cmd.output().map_err(|e| {
        format!(
            "failed to invoke system linker '{}': {e}",
            cc.to_string_lossy()
        )
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "system linker '{}' failed:\n{stderr}",
            cc.to_string_lossy()
        ));
    }
    Ok(if lld {
        "cc + lld (staticlib)".to_string()
    } else {
        "cc (staticlib)".to_string()
    })
}

fn link_with_rustc(
    obj_paths: &[PathBuf],
    rlib_path: &Path,
    dep_dirs: &[PathBuf],
    native: &NativeLibs,
    output_path: &Path,
) -> Result<(), String> {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let shim_path = std::env::temp_dir().join(format!("avocet_entry_{pid}_{seq}.rs"));
    let shim_src = r#"unsafe extern "C" {
    fn avocet_user_main() -> i64;
}

fn main() {
    avocet_rt::force_link();
    let code = unsafe { avocet_user_main() };
    if code != 0 {
        std::process::exit(code as i32);
    }
}
"#;
    fs::write(&shim_path, shim_src).map_err(|e| {
        format!(
            "failed to write AOT entry shim '{}': {e}",
            shim_path.display()
        )
    })?;

    let mut cmd = Command::new("rustc");
    cmd.arg("--edition")
        .arg("2024")
        .arg("--crate-type")
        .arg("bin")
        .arg("-C")
        .arg("debuginfo=0")
        .arg("--extern")
        .arg(format!("avocet_rt={}", rlib_path.display()));
    for obj in obj_paths {
        cmd.arg("-C").arg(format!("link-arg={}", obj.display()));
    }
    // Cargo's newer build-dir layout gives every unit its own directory; passing them
    // through an argument file keeps the command under the Windows length limit.
    let argfile_path = std::env::temp_dir().join(format!("avocet_link_{pid}_{seq}.args"));
    let argfile: String = dep_dirs
        .iter()
        .map(|deps| format!("-L\ndependency={}\n", deps.display()))
        .collect();
    fs::write(&argfile_path, argfile).map_err(|e| {
        format!(
            "failed to write linker argument file '{}': {e}",
            argfile_path.display()
        )
    })?;
    cmd.arg(format!("@{}", argfile_path.display()));
    for file in &native.files {
        cmd.arg("-C").arg(format!("link-arg={}", file.display()));
    }
    // `use c` libraries (RFC-0004): `-l sqlite3` → `sqlite3.lib` (MSVC) / `-lsqlite3`.
    for dir in &native.dirs {
        cmd.arg("-L").arg(format!("native={}", dir.display()));
    }
    for lib in &native.libs {
        cmd.arg("-l").arg(lib);
    }
    if cfg!(unix)
        && let Some(rpath) = native.rpath_arg(cfg!(target_os = "macos"))
    {
        cmd.arg("-C").arg(format!("link-arg={rpath}"));
    }
    cmd.arg("-o").arg(output_path).arg(&shim_path);

    let out = cmd
        .output()
        .map_err(|e| format!("failed to invoke linker driver 'rustc': {e}"))?;
    let _ = fs::remove_file(&shim_path);
    let _ = fs::remove_file(&argfile_path);

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("linker driver failed:\n{stderr}"));
    }
    Ok(())
}

fn find_rt_artifacts(release: bool) -> Result<RtArtifacts, String> {
    let custom = std::env::var_os("AVOCET_RT_DIR").map(PathBuf::from);
    let executable = std::env::current_exe().ok();
    let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from);
    let cwd = std::env::current_dir().ok();
    select_rt_artifacts(
        release,
        custom.as_deref(),
        executable.as_deref(),
        target.as_deref(),
        cwd.as_deref(),
    )
}

fn usable_rt(rt: &RtArtifacts) -> bool {
    rt.staticlib.is_some() || (cfg!(unix) && rt.rlib.is_some())
}

fn cargo_target_for_executable(executable: &Path) -> Option<PathBuf> {
    executable
        .ancestors()
        .find(|dir| {
            dir.file_name()
                .is_some_and(|name| name == "debug" || name == "release")
                && (dir.join("build").is_dir() || dir.join("deps").is_dir())
        })
        .and_then(Path::parent)
        .map(Path::to_path_buf)
}

fn select_rt_artifacts(
    release: bool,
    custom: Option<&Path>,
    executable: Option<&Path>,
    target: Option<&Path>,
    cwd: Option<&Path>,
) -> Result<RtArtifacts, String> {
    if let Some(dir) = custom {
        let mut rt = scan_rt_artifacts(&[dir.to_path_buf(), dir.join("deps")]);
        rt.origin = "AVOCET_RT_DIR";
        return if usable_rt(&rt) {
            Ok(rt)
        } else {
            Err(format!(
                "no usable avocet runtime in AVOCET_RT_DIR '{}'",
                dir.display()
            ))
        };
    }
    if let Some(dir) = executable.and_then(Path::parent) {
        let packaged = dir.join("avocet-runtime");
        if packaged.is_dir() {
            let mut rt = scan_rt_artifacts(std::slice::from_ref(&packaged));
            rt.origin = "package";
            return if usable_rt(&rt) {
                Ok(rt)
            } else {
                Err(format!(
                    "no usable avocet runtime in package '{}'",
                    packaged.display()
                ))
            };
        }
    }
    let from_exe = executable.and_then(cargo_target_for_executable);
    let (base, origin) = if let Some(base) = from_exe {
        (base, "executable target")
    } else if let Some(base) = target {
        (base.to_path_buf(), "CARGO_TARGET_DIR")
    } else if let Some(base) =
        cwd.and_then(|p| p.ancestors().map(|a| a.join("target")).find(|p| p.is_dir()))
    {
        (base, "working directory target")
    } else {
        return Err("could not find a Cargo target directory or packaged avocet runtime".into());
    };
    let profiles = if release {
        ["release", "debug"]
    } else {
        ["debug", "release"]
    };
    for (index, profile) in profiles.into_iter().enumerate() {
        let dir = base.join(profile);
        let mut rt = scan_rt_artifacts(&[dir.clone(), dir.join("deps")]);
        if usable_rt(&rt) {
            rt.origin = origin;
            rt.selected_profile = Some(profile);
            rt.fallback = index != 0;
            return Ok(rt);
        }
    }
    Err(format!(
        "no usable avocet runtime in '{}' (build avocet-rt or set AVOCET_RT_DIR)",
        base.display()
    ))
}

/// The per-unit output directories (`<profile>/build/<crate>/<hash>/out`) that newer Cargo
/// releases use instead of `<profile>/deps`.
fn unit_out_dirs(profile: &Path, krate: Option<&str>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let Ok(crates) = fs::read_dir(profile.join("build")) else {
        return dirs;
    };
    for krate_dir in crates.flatten() {
        if krate.is_some_and(|k| krate_dir.file_name() != k) {
            continue;
        }
        let Ok(units) = fs::read_dir(krate_dir.path()) else {
            continue;
        };
        for unit in units.flatten() {
            let out = unit.path().join("out");
            if out.is_dir() {
                dirs.push(out);
            }
        }
    }
    dirs.sort();
    dirs
}

fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].iter().position(|&b| b == needle[0]) {
        let start = offset + pos;
        if haystack[start..].starts_with(needle) {
            return true;
        }
        offset = start + 1;
    }
    false
}

/// Checks whether an `ar` archive (`.rlib`, `.a`, `.lib`) actually compiles and exports `symbol`,
/// ignoring Rust `lib.rmeta` crate metadata members (which record `#[cfg]`-disabled item names
/// even when the feature is off). When the archive has leading symbol-table members (`/` or
/// `__.SYMDEF`), only those members are inspected.
fn archive_contains_compiled_symbol(mut reader: impl Read + Seek, symbol: &[u8]) -> Option<bool> {
    let mut magic = [0u8; 8];
    if reader.read_exact(&mut magic).is_err() {
        return None;
    }
    if &magic != b"!<arch>\n" {
        reader.seek(SeekFrom::Start(0)).ok()?;
        let mut all = Vec::new();
        reader.read_to_end(&mut all).ok()?;
        return Some(bytes_contain(&all, symbol));
    }

    let mut saw_symtab = false;
    let mut hdr = [0u8; 60];
    loop {
        match reader.read_exact(&mut hdr) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Some(false),
            Err(_) => return None,
        }
        if &hdr[58..60] != b"`\n" {
            return None;
        }
        let raw_name = std::str::from_utf8(&hdr[0..16]).ok()?.trim();
        let size: u64 = std::str::from_utf8(&hdr[48..58])
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let pad = size % 2;

        let (member_name, payload_size) = if let Some(rest) = raw_name.strip_prefix("#1/") {
            let ext_len: u64 = rest.trim().parse().ok()?;
            if ext_len > size {
                return None;
            }
            let mut ext_buf = vec![0u8; usize::try_from(ext_len).ok()?];
            reader.read_exact(&mut ext_buf).ok()?;
            let name = String::from_utf8_lossy(&ext_buf)
                .trim_end_matches(['\0', ' '])
                .to_string();
            (name, size - ext_len)
        } else {
            (raw_name.to_string(), size)
        };

        let is_symtab =
            member_name == "/" || member_name == "/SYM64/" || member_name.starts_with("__.SYMDEF");
        if is_symtab {
            if payload_size > 0 {
                saw_symtab = true;
                let mut buf = vec![0u8; usize::try_from(payload_size).ok()?];
                reader.read_exact(&mut buf).ok()?;
                if bytes_contain(&buf, symbol) {
                    return Some(true);
                }
            }
            if pad != 0 {
                reader.seek(SeekFrom::Current(1)).ok()?;
            }
            continue;
        }

        // Symbol tables precede metadata and object members in every standard `ar` archive.
        if saw_symtab {
            return Some(false);
        }

        let trimmed = member_name.trim_end_matches('/');
        let skip = member_name == "//" || trimmed.starts_with("lib.rmeta");
        if skip {
            reader
                .seek(SeekFrom::Current(i64::try_from(payload_size + pad).ok()?))
                .ok()?;
            continue;
        }

        let mut buf = vec![0u8; usize::try_from(payload_size).ok()?];
        reader.read_exact(&mut buf).ok()?;
        if bytes_contain(&buf, symbol) {
            return Some(true);
        }
        if pad != 0 {
            reader.seek(SeekFrom::Current(1)).ok()?;
        }
    }
}

fn artifact_matches_map_counters(path: &Path) -> bool {
    const MARKER: &[u8] = b"AVOCET_RT_FEAT_MAP_COUNTERS_V1";
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let Some(has_marker) = archive_contains_compiled_symbol(file, MARKER) else {
        return false;
    };
    has_marker == avocet_rt::MAP_COUNTERS_FEATURE
}

fn scan_rt_artifacts(search_dirs: &[PathBuf]) -> RtArtifacts {
    let search_dirs: Vec<PathBuf> = search_dirs
        .iter()
        .flat_map(|dir| {
            let mut dirs = vec![dir.clone()];
            dirs.extend(unit_out_dirs(dir, Some("avocet-rt")));
            dirs
        })
        .collect();
    // One profile can hold several builds of the runtime. A test-only build refreshes just the
    // hashed name, so the newest file is the current one; the other keys break ties.
    let mut rlibs: Vec<(Reverse<SystemTime>, bool, usize, PathBuf)> = Vec::new();
    let mut staticlibs: Vec<(Reverse<SystemTime>, bool, usize, PathBuf)> = Vec::new();
    let host_archive = if cfg!(target_env = "msvc") {
        "avocet_rt.lib"
    } else {
        "libavocet_rt.a"
    };

    for (index, dir) in search_dirs.iter().enumerate() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            let mtime = Reverse(metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH));
            if (name == "libavocet_rt.rlib"
                || (name.starts_with("libavocet_rt-") && name.ends_with(".rlib")))
                && artifact_matches_map_counters(&path)
            {
                rlibs.push((mtime, name != "libavocet_rt.rlib", index, path.clone()));
            } else if (name == host_archive
                || (cfg!(unix) && name.starts_with("libavocet_rt-") && name.ends_with(".a"))
                // A test-only build leaves just the hashed name, as in CI.
                || (cfg!(target_env = "msvc")
                    && name.starts_with("avocet_rt-")
                    && name.ends_with(".lib")))
                && artifact_matches_map_counters(&path)
            {
                staticlibs.push((mtime, name != host_archive, index, path.clone()));
            }
        }
    }

    rlibs.sort();
    staticlibs.sort();
    let rlib = rlibs.into_iter().next().map(|(.., p)| p);
    let staticlib = staticlibs.into_iter().next().map(|(.., p)| p);
    let mut dep_dirs = Vec::new();
    if let Some(dir) = rlib.as_deref().and_then(Path::parent) {
        // `<profile>/deps/x.rlib`, `<profile>/x.rlib`, or `<profile>/build/<crate>/<hash>/out/x.rlib`.
        let profile = if dir.file_name().is_some_and(|n| n == "out") {
            dir.ancestors().nth(4)
        } else if dir.file_name().is_some_and(|n| n == "deps") {
            dir.parent()
        } else {
            Some(dir)
        };
        let deps = dir.join("deps");
        dep_dirs.push(if deps.is_dir() {
            deps
        } else {
            dir.to_path_buf()
        });
        if let Some(profile) = profile {
            dep_dirs.extend(unit_out_dirs(profile, None));
        }
    }

    RtArtifacts {
        rlib,
        staticlib,
        dep_dirs,
        origin: "unknown",
        selected_profile: None,
        fallback: false,
    }
}

/// Cross-compiles `mir` for a foreign target triple (`aarch64-unknown-linux-gnu`,
/// `riscv64gc-unknown-linux-gnu`, etc.) and links it into a standalone target executable
/// when the target cross-linker (`aarch64-linux-gnu-gcc` / `riscv64-linux-gnu-gcc`) and
/// cross-built `avocet-rt` staticlib are available on the host/CI.
fn build_cross_native(
    mir: &MirProgram,
    triple: &str,
    opts: &BuildOptions,
    fat: Option<&avocet_hal::FatBinary>,
    total_start: Instant,
) -> Result<BuildReport, String> {
    let cross_cc = if triple.starts_with("aarch64") && triple.contains("linux") {
        Some("aarch64-linux-gnu-gcc")
    } else if triple.starts_with("riscv64") && triple.contains("linux") {
        Some("riscv64-linux-gnu-gcc")
    } else if triple.starts_with("x86_64") && triple.contains("linux") {
        Some("x86_64-linux-gnu-gcc")
    } else {
        None
    };

    let obj = compile_to_object(
        mir,
        &ObjectOptions {
            module_name: opts
                .output_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("avocet_cross")
                .to_string(),
            require_main: true,
            emit_c_main: true,
            target_triple: Some(triple.to_string()),
            llvm_symbols: HashSet::new(),
            function_cache: None,
        },
        fat,
    )?;

    let Some(cc_bin) = cross_cc.filter(|cc| {
        Command::new(cc)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }) else {
        return Err(format!(
            "compiled {} bytes of '{triple}' machine code, but cross-linker '{}' is not installed on PATH; \
             pass `--emit-obj` to emit the relocatable target object file directly",
            obj.bytes.len(),
            cross_cc.unwrap_or("target-cc")
        ));
    };

    let rt_staticlib = find_cross_rt_staticlib(triple).ok_or_else(|| {
        format!(
            "could not locate cross-compiled `libavocet_rt.a` for '{triple}'; \
             build it via `cargo build -p avocet-rt --target {triple}` or pass `--emit-obj`"
        )
    })?;

    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_obj = std::env::temp_dir().join(format!("avocet_cross_{pid}_{seq}.o"));
    fs::write(&tmp_obj, &obj.bytes).map_err(|e| {
        format!(
            "failed to write temporary cross object '{}': {e}",
            tmp_obj.display()
        )
    })?;

    let link_start = Instant::now();
    let mut cmd = Command::new(cc_bin);
    cmd.arg(&tmp_obj)
        .arg(&rt_staticlib)
        .arg("-o")
        .arg(&opts.output_path)
        .arg("-Wl,--gc-sections")
        .args(NativeLibs::for_programs(opts, [mir]).cc_args())
        .args(["-lpthread", "-ldl", "-lm"]);
    let out = cmd
        .output()
        .map_err(|e| format!("failed to execute cross-linker '{cc_bin}': {e}"))?;
    let _ = fs::remove_file(&tmp_obj);
    if !out.status.success() {
        return Err(format!(
            "cross-linker '{cc_bin}' failed for '{triple}':\n{}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }

    let link_ms = link_start.elapsed().as_secs_f64() * 1000.0;
    Ok(BuildReport {
        output_path: opts.output_path.clone(),
        object_bytes: obj.bytes.len(),
        compile_ms: obj.compile_ms,
        link_ms,
        total_ms: total_start.elapsed().as_secs_f64() * 1000.0,
        linker_used: format!("{cc_bin} (cross staticlib, target={triple})"),
        runtime: None,
        link_detail: None,
        runtime_search_ms: 0.0,
        cranelift_cache: None,
    })
}

fn find_cross_rt_staticlib(triple: &str) -> Option<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(explicit) = std::env::var("AVOCET_RT_DIR") {
        dirs.push(PathBuf::from(explicit));
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.join("target").join(triple).join("release"));
        dirs.push(cwd.join("target").join(triple).join("debug"));
    }
    let manifest_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent);
    if let Some(root) = manifest_root {
        dirs.push(root.join("target").join(triple).join("release"));
        dirs.push(root.join("target").join(triple).join("debug"));
    }
    for dir in dirs {
        let cand = dir.join("libavocet_rt.a");
        if cand.exists() {
            return Some(cand);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        NativeLibs, archive_contains_compiled_symbol, msvc_named_library, msvc_native_args,
    };
    use std::io::Cursor;

    #[test]
    fn runtime_selection_uses_profile_not_modification_time_or_other_targets() {
        use super::{TEMP_SEQ, select_rt_artifacts};
        use std::sync::atomic::Ordering;
        use std::time::{Duration, UNIX_EPOCH};

        let root = std::env::temp_dir().join(format!(
            "avocet-runtime-selection-{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let target = root.join("chosen");
        let debug = target.join("debug");
        let release = target.join("release");
        let other = root.join("other");
        for dir in [&debug, &release, &other.join("debug")] {
            std::fs::create_dir_all(dir.join("build")).unwrap();
        }
        let filename = if cfg!(target_env = "msvc") {
            "avocet_rt.lib"
        } else {
            "libavocet_rt.a"
        };
        let hashed_a = if cfg!(target_env = "msvc") {
            "avocet_rt-aaa.lib"
        } else {
            "libavocet_rt-aaa.a"
        };
        let hashed_b = if cfg!(target_env = "msvc") {
            "avocet_rt-bbb.lib"
        } else {
            "libavocet_rt-bbb.a"
        };
        let bytes = if avocet_rt::MAP_COUNTERS_FEATURE {
            make_ar_archive(&[("/", b"AVOCET_RT_FEAT_MAP_COUNTERS_V1")])
        } else {
            b"!<arch>\n".to_vec()
        };
        let dbg = debug.join(filename);
        let rel = release.join(filename);
        std::fs::write(&dbg, &bytes).unwrap();
        std::fs::write(&rel, &bytes).unwrap();
        std::fs::write(other.join("debug").join(filename), &bytes).unwrap();
        let exe = debug.join("avocet.exe");
        let choose = |want_release| {
            select_rt_artifacts(want_release, None, Some(&exe), Some(&other), Some(&root)).unwrap()
        };
        let set_time = |path: &std::path::Path, seconds| {
            let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            file.set_times(
                std::fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(seconds)),
            )
            .unwrap();
        };
        for (a, b) in [
            (1_600_000_000, 1_700_000_000),
            (1_700_000_000, 1_600_000_000),
        ] {
            set_time(&dbg, a);
            set_time(&rel, b);
            assert_eq!(choose(false).staticlib.as_deref(), Some(dbg.as_path()));
            assert_eq!(choose(true).staticlib.as_deref(), Some(rel.as_path()));
        }
        std::fs::remove_file(&rel).unwrap();
        let fallback = choose(true);
        assert!(fallback.fallback);
        assert_eq!(fallback.staticlib.as_deref(), Some(dbg.as_path()));
        std::fs::write(release.join(hashed_b), &bytes).unwrap();
        std::fs::write(release.join(hashed_a), &bytes).unwrap();
        set_time(&release.join(hashed_a), 1_600_000_000);
        set_time(&release.join(hashed_b), 1_600_000_000);
        let selected = choose(true);
        assert!(!selected.fallback);
        assert_eq!(selected.staticlib.unwrap(), release.join(hashed_a));
        std::fs::write(&rel, &bytes).unwrap();
        set_time(&rel, 1_600_000_000);
        assert_eq!(choose(true).staticlib.unwrap(), rel);
        // A test-only build after a change of the runtime refreshes only a hashed name.
        set_time(&release.join(hashed_b), 1_700_000_000);
        assert_eq!(choose(true).staticlib.unwrap(), release.join(hashed_b));
        assert!(
            select_rt_artifacts(
                false,
                Some(&root.join("missing")),
                Some(&exe),
                Some(&other),
                Some(&root)
            )
            .is_err()
        );
        for path in [&dbg, &rel, &release.join(hashed_a), &release.join(hashed_b)] {
            std::fs::remove_file(path).unwrap();
        }
        assert!(
            select_rt_artifacts(false, None, Some(&exe), Some(&other), Some(&root)).is_err(),
            "an executable's empty target must not borrow the other target's runtime"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn runtime_sources_are_authoritative_and_not_mixed() {
        use super::{TEMP_SEQ, select_rt_artifacts};
        use std::sync::atomic::Ordering;
        let root = std::env::temp_dir().join(format!(
            "avocet-runtime-sources-{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let target = root.join("env-target");
        let cwd = root.join("cwd");
        let package = root.join("package");
        let custom = root.join("custom");
        for path in [
            &target.join("debug"),
            &cwd.join("target/debug"),
            &package.join("avocet-runtime"),
            &custom,
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        let name = if cfg!(target_env = "msvc") {
            "avocet_rt.lib"
        } else {
            "libavocet_rt.a"
        };
        let bytes = if avocet_rt::MAP_COUNTERS_FEATURE {
            make_ar_archive(&[("/", b"AVOCET_RT_FEAT_MAP_COUNTERS_V1")])
        } else {
            b"!<arch>\n".to_vec()
        };
        for path in [
            &target.join("debug"),
            &cwd.join("target/debug"),
            &package.join("avocet-runtime"),
            &custom,
        ] {
            std::fs::write(path.join(name), &bytes).unwrap();
        }
        let exe = package.join("avocet.exe");
        let rt = select_rt_artifacts(true, None, Some(&exe), Some(&target), Some(&cwd)).unwrap();
        assert_eq!(
            rt.staticlib.unwrap(),
            package.join("avocet-runtime").join(name)
        );
        assert_eq!(rt.origin, "package");
        assert!(!rt.fallback);
        let rt = select_rt_artifacts(true, Some(&custom), Some(&exe), Some(&target), Some(&cwd))
            .unwrap();
        assert_eq!(rt.staticlib.unwrap(), custom.join(name));
        assert_eq!(rt.origin, "AVOCET_RT_DIR");
        std::fs::remove_dir_all(package.join("avocet-runtime")).unwrap();
        let rt = select_rt_artifacts(true, None, Some(&exe), Some(&target), Some(&cwd)).unwrap();
        assert_eq!(rt.staticlib.unwrap(), target.join("debug").join(name));
        assert!(rt.fallback);
        std::fs::remove_file(target.join("debug").join(name)).unwrap();
        assert!(select_rt_artifacts(false, None, Some(&exe), Some(&target), Some(&cwd)).is_err());
        let rt = select_rt_artifacts(false, None, Some(&exe), None, Some(&cwd)).unwrap();
        assert_eq!(rt.staticlib.unwrap(), cwd.join("target/debug").join(name));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn windows_linker_choice_is_explicit_or_automatic() {
        use super::WindowsLinker::{self, Auto, Lld, Msvc};
        let lld = || Some(std::path::PathBuf::from("lld-link.exe"));
        assert_eq!(WindowsLinker::parse(None), Ok(Auto));
        assert_eq!(WindowsLinker::parse(Some("")), Ok(Auto));
        assert_eq!(WindowsLinker::parse(Some("msvc")), Ok(Msvc));
        assert_eq!(WindowsLinker::parse(Some("lld")), Ok(Lld));
        assert!(WindowsLinker::parse(Some("gold")).is_err());
        assert_eq!(Auto.lld_link(lld), Ok(lld()));
        assert_eq!(Auto.lld_link(|| None), Ok(None));
        assert_eq!(Msvc.lld_link(|| panic!("not searched")), Ok(None));
        assert_eq!(Lld.lld_link(lld), Ok(lld()));
        assert!(Lld.lld_link(|| None).is_err());
    }

    #[test]
    fn msvc_named_libraries_follow_rustc_search_order() {
        let root = std::env::temp_dir().join(format!(
            "avocet-msvc-search-{}-{}",
            std::process::id(),
            super::TEMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let first = root.join("한글 first");
        let second = root.join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let dirs = vec![first.clone(), second.clone()];
        let touch =
            |dir: &std::path::Path, name: &str| std::fs::write(dir.join(name), b"").unwrap();
        assert_eq!(msvc_named_library("foo", &dirs), "foo.lib");
        touch(&second, "foo.lib");
        touch(&first, "libfoo.a");
        assert_eq!(msvc_named_library("foo", &dirs), first.join("libfoo.a"));
        touch(&first, "libfoo.dll.a");
        assert_eq!(msvc_named_library("foo", &dirs), first.join("libfoo.dll.a"));
        touch(&first, "foo.lib");
        assert_eq!(msvc_named_library("foo", &dirs), first.join("foo.lib"));
        assert_eq!(msvc_named_library("foo.lib", &dirs), "foo.lib.lib");
        touch(&second, "foo.lib.lib");
        assert_eq!(
            msvc_named_library("foo.lib", &dirs),
            second.join("foo.lib.lib")
        );
        let args = msvc_native_args(&NativeLibs {
            dirs,
            libs: vec!["foo".into(), "missing".into(), "foo".into()],
            files: vec![root.join("explicit.lib")],
            origin_rpath: false,
        });
        assert_eq!(args[2], first.join("foo.lib"));
        assert_eq!(args[3], "missing.lib");
        assert_eq!(args[4], first.join("foo.lib"));
        assert_eq!(args.len(), 5);
        std::fs::remove_dir_all(root).unwrap();
    }

    fn make_ar_archive(members: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = b"!<arch>\n".to_vec();
        for (name, body) in members {
            let hdr = format!(
                "{name:<16}0           0     0     644     {:<10}`\n",
                body.len()
            );
            assert_eq!(hdr.len(), 60);
            out.extend_from_slice(hdr.as_bytes());
            out.extend_from_slice(body);
            if body.len() % 2 == 1 {
                out.push(b'\n');
            }
        }
        out
    }

    #[test]
    fn rlib_metadata_marker_does_not_false_positive_as_compiled_symbol() {
        let marker = b"AVOCET_RT_FEAT_MAP_COUNTERS_V1";
        let disabled = make_ar_archive(&[
            ("/", b"\0\0\0\x01avocet_map_new_v1\0"),
            (
                "lib.rmeta/",
                b"cfg(feature=\"map-counters\") AVOCET_RT_FEAT_MAP_COUNTERS_V1",
            ),
            ("rt.rcgu.o/", b"object bytes without counter marker"),
        ]);
        assert_eq!(
            archive_contains_compiled_symbol(Cursor::new(disabled), marker),
            Some(false)
        );

        let enabled = make_ar_archive(&[
            (
                "/",
                b"\0\0\0\x02avocet_map_new_v1\0AVOCET_RT_FEAT_MAP_COUNTERS_V1\0",
            ),
            ("lib.rmeta/", b"AVOCET_RT_FEAT_MAP_COUNTERS_V1"),
            ("rt.rcgu.o/", b"AVOCET_RT_FEAT_MAP_COUNTERS_V1"),
        ]);
        assert_eq!(
            archive_contains_compiled_symbol(Cursor::new(enabled), marker),
            Some(true)
        );

        let no_symtab_disabled = make_ar_archive(&[
            ("lib.rmeta/", b"AVOCET_RT_FEAT_MAP_COUNTERS_V1"),
            ("rt.rcgu.o/", b"plain object"),
        ]);
        assert_eq!(
            archive_contains_compiled_symbol(Cursor::new(no_symtab_disabled), marker),
            Some(false)
        );

        let no_symtab_enabled = make_ar_archive(&[
            ("lib.rmeta/", b"AVOCET_RT_FEAT_MAP_COUNTERS_V1"),
            ("rt.rcgu.o/", b"exported AVOCET_RT_FEAT_MAP_COUNTERS_V1"),
        ]);
        assert_eq!(
            archive_contains_compiled_symbol(Cursor::new(no_symtab_enabled), marker),
            Some(true)
        );
    }

    #[test]
    fn static_library_archiver_replaces_stale_members() {
        use super::{BuildArtifactKind, BuildOptions, build_project_native};
        use avocet_diag::SourceFile;

        let compile_mir = |name: &str, src: &str| {
            let file = SourceFile::new(name, src);
            let parsed = avocet_parser::parse(&file);
            assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
            let hir = avocet_hir::lower_and_check(&file, &parsed.program);
            assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
            let mir = avocet_mir::lower_and_check(&file, &hir.program);
            assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
            mir.program
        };

        let m1 = compile_mir("a.avo", "pub fn alpha(x: i64) -> i64 { return x + 1 }\n");
        let m2 = compile_mir("b.avo", "pub fn beta(x: i64) -> i64 { return x + 2 }\n");
        let seq = super::TEMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let ext = if cfg!(windows) { "lib" } else { "a" };
        let out = std::env::temp_dir().join(format!(
            "avocet_unit_staticlib_{}_{seq}.{ext}",
            std::process::id()
        ));
        let opts = BuildOptions {
            release: false,
            output_path: out.clone(),
            artifact_kind: BuildArtifactKind::StaticLibrary,
            target_triple: None,
            ffi: Default::default(),
            native_exports: None,
            object_cache: None,
        };

        let first = build_project_native(
            &[("a".to_string(), &m1), ("b".to_string(), &m2)],
            "a",
            &opts,
            None,
            None,
        )
        .expect("initial static library build must succeed");
        assert!(
            first.linker_used.contains("staticlib"),
            "{}",
            first.linker_used
        );
        let bytes1 = std::fs::read(&out).unwrap();
        assert!(bytes1.starts_with(b"!<arch>\n"));
        assert_eq!(
            archive_contains_compiled_symbol(Cursor::new(&bytes1), b"avocet_mod_62_fn_beta"),
            Some(true)
        );

        // Rebuilding without module `b` must not leave stale `beta` member in the archive.
        build_project_native(&[("a".to_string(), &m1)], "a", &opts, None, None)
            .expect("second static library build must succeed");
        let bytes2 = std::fs::read(&out).unwrap();
        let _ = std::fs::remove_file(&out);
        assert_eq!(
            archive_contains_compiled_symbol(Cursor::new(&bytes2), b"avocet_mod_61_fn_alpha"),
            Some(true)
        );
        assert_eq!(
            archive_contains_compiled_symbol(Cursor::new(&bytes2), b"avocet_mod_62_fn_beta"),
            Some(false)
        );
    }
}
