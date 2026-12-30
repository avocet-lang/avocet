//! Builds the `[[native.build]]` items of a dependency graph into shared libraries (RFC-0029,
//! DESIGN-TOOL-006). Only `avocet build`, `run` and `test` call this.
//!
//! A library is published in the workspace's `.avocet/build/native`, never in a package's own
//! directory. Two keys name it. The build key covers what is known before compiling: the
//! declaration, the sources, the names of the files a header could come from, and the tools. The
//! result key adds the headers that the compiler reported. Before a result is used, its headers
//! and files are compared with what `build-info.json` recorded.

mod cache;
mod headers;
mod tools;

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use avocet_pkg::{
    BuiltLibrary, FileLock, NativeBuildUnit, NativeSourceId, TargetOs, shared_library_file_name,
};

use cache::{Artifact, BuildInfo, Role, Staging};
use tools::{ToolInvocation, Toolchain};

/// The version of the cache layout and of the keys.
const FORMAT: u64 = 1;

/// Builds `units` in order for the host, reusing published results. `root` is the workspace's
/// directory.
pub(crate) fn build_native_libraries(
    root: &Path,
    units: &[NativeBuildUnit],
    release: bool,
    verbose: bool,
) -> Result<Vec<BuiltLibrary>, String> {
    if units.is_empty() {
        return Ok(Vec::new());
    }
    let toolchain = Toolchain::find()?;
    if verbose {
        eprintln!("native: using {}", toolchain.summary);
    }
    let builder = Builder {
        native_dir: root.join(".avocet").join("build").join("native"),
        toolchain,
        release,
    };
    units
        .iter()
        .map(|unit| {
            let started = Instant::now();
            let (library, reused) = builder.build(unit)?;
            if verbose {
                eprintln!(
                    "native: {} '{}' of package '{}' in {:.0} ms: {}",
                    if reused { "reused" } else { "built" },
                    library.name,
                    library.package,
                    started.elapsed().as_secs_f64() * 1000.0,
                    library.runtime_path.display()
                );
            }
            Ok(library)
        })
        .collect()
}

/// Reports items that apply to a target this toolchain cannot build C for.
pub(crate) fn check_target(units: &[NativeBuildUnit], cross: Option<&str>) -> Result<(), String> {
    let Some(unit) = units.first() else {
        return Ok(());
    };
    let supported = cfg!(all(windows, target_env = "msvc"))
        || cfg!(all(target_os = "linux", target_env = "gnu"));
    let host = host_triple();
    let cross = cross.filter(|target| *target != host);
    if cross.is_none() && supported {
        return Ok(());
    }
    let reason = match cross {
        Some(target) => format!("the target '{target}' is not the host '{host}'"),
        None => format!("the host '{host}' is not supported yet"),
    };
    Err(format!(
        "NATIVE_TARGET_UNSUPPORTED: package '{}' builds the library '{}' from C sources, but {reason}; C sources are built only on Windows (MSVC) and Linux (GNU), for the host itself",
        unit.package, unit.spec.name
    ))
}

fn host_triple() -> String {
    let system = if cfg!(windows) {
        "pc-windows-msvc"
    } else if cfg!(target_os = "macos") {
        "apple-darwin"
    } else {
        "unknown-linux-gnu"
    };
    format!("{}-{system}", std::env::consts::ARCH)
}

/// The names of the files one library consists of.
struct LibraryFiles {
    runtime: String,
    /// The import library, on Windows only.
    import: Option<String>,
    /// The debugger's symbol file, for a Debug build on Windows.
    symbols: Option<String>,
}

impl LibraryFiles {
    fn new(name: &str, release: bool) -> Self {
        let os = TargetOs::host().expect("the target was checked");
        let windows = os == TargetOs::Windows;
        Self {
            runtime: shared_library_file_name(os, name),
            import: windows.then(|| format!("{name}.lib")),
            symbols: (windows && !release).then(|| format!("{name}.pdb")),
        }
    }

    fn link(&self) -> &str {
        self.import.as_deref().unwrap_or(&self.runtime)
    }

    fn roles(&self) -> impl Iterator<Item = (Role, &str)> {
        [
            Some((Role::Runtime, self.runtime.as_str())),
            self.import.as_deref().map(|file| (Role::Import, file)),
            self.symbols.as_deref().map(|file| (Role::Symbols, file)),
        ]
        .into_iter()
        .flatten()
    }
}

struct Builder {
    native_dir: PathBuf,
    toolchain: Toolchain,
    release: bool,
}

/// The tool runs of one item. Their arguments name the outputs relative to the working
/// directory, so the build key and the build use the same values.
struct Plan {
    compiles: Vec<ToolInvocation>,
    link: ToolInvocation,
}

/// The size and modification time of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: String,
}

impl Stamp {
    fn of(path: &Path) -> io::Result<Self> {
        let meta = fs::metadata(path)?;
        let since = meta
            .modified()?
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        Ok(Self {
            len: meta.len(),
            modified: format!("{}.{:09}", since.as_secs(), since.subsec_nanos()),
        })
    }
}

impl Builder {
    fn plan(&self, unit: &NativeBuildUnit, files: &LibraryFiles) -> Plan {
        Plan {
            compiles: (0..unit.sources.len())
                .map(|index| self.toolchain.compile(unit, index, self.release))
                .collect(),
            link: self.toolchain.link(unit, files),
        }
    }

    /// Returns the library and whether it was already built.
    fn build(&self, unit: &NativeBuildUnit) -> Result<(BuiltLibrary, bool), String> {
        let files = LibraryFiles::new(&unit.spec.name, self.release);
        let plan = self.plan(unit, &files);
        loop {
            let key = self.build_key(unit, &plan)?;
            let results = self.results_dir(unit, &key);
            if let Some(library) = cache::probe(&results, unit, &files, &key).hit {
                return Ok((library, true));
            }
            let lock = self
                .native_dir
                .join("locks")
                .join(format!("{}.lock", short(&key)));
            let _lock = FileLock::wait_exclusive(&lock).map_err(|e| {
                format!("failed to lock the native build '{}': {e}", lock.display())
            })?;
            // Another process may have built it, and the sources may have changed, while this
            // one waited.
            if self.build_key(unit, &plan)? != key {
                continue;
            }
            let probe = cache::probe(&results, unit, &files, &key);
            if let Some(library) = probe.hit {
                return Ok((library, true));
            }
            for damaged in &probe.damaged {
                cache::set_aside(&self.native_dir, damaged)?;
            }
            return Ok((self.compile(unit, &files, &plan, &key, &results)?, false));
        }
    }

    fn results_dir(&self, unit: &NativeBuildUnit, key: &str) -> PathBuf {
        let package: String = unit
            .package
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let profile = if self.release { "release" } else { "debug" };
        self.native_dir
            .join(package)
            .join(format!("{}-{profile}", host_triple()))
            .join(short(key))
    }

    /// The key of everything that is known before the compiler runs.
    fn build_key(&self, unit: &NativeBuildUnit, plan: &Plan) -> Result<String, String> {
        let mut hash = cache::Fields::new("AVOCET-NATIVE-BUILD");
        match &unit.source_id {
            NativeSourceId::Git { url, rev } => {
                hash.add("git").add(url).add(rev);
            }
            NativeSourceId::Path { root } => {
                hash.add("path").path(root);
            }
        }
        hash.add(unit.spec.to_toml_string());
        hash.count(unit.sources.len());
        for (raw, source) in unit.spec.sources.iter().zip(&unit.sources) {
            let digest = cache::file_digest(source)
                .map_err(|e| failed(unit, &format!("cannot read '{}': {e}", source.display())))?;
            hash.add(raw).add(digest);
        }
        let listed = self.header_candidates(unit)?;
        hash.count(listed.len());
        for (dir, name, _) in &listed {
            hash.add(dir.to_string()).path(name);
        }
        hash.add(host_triple())
            .add(if self.release { "release" } else { "debug" });
        self.toolchain.hash_identity(&mut hash);
        hash.count(plan.compiles.len());
        for run in plan.compiles.iter().chain([&plan.link]) {
            run.hash(&mut hash);
        }
        Ok(hash.finish())
    }

    /// The files under the directories that a quoted or `-I` include searches first: each with
    /// the index of its directory and its path below it, in byte order.
    fn header_candidates(
        &self,
        unit: &NativeBuildUnit,
    ) -> Result<Vec<(usize, PathBuf, PathBuf)>, String> {
        let mut dirs: Vec<&Path> = Vec::new();
        let source_dirs = unit.sources.iter().filter_map(|s| s.parent());
        for dir in source_dirs.chain(unit.include_dirs.iter().map(PathBuf::as_path)) {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        let mut out = Vec::new();
        for (index, dir) in dirs.into_iter().enumerate() {
            let mut names = Vec::new();
            headers::list_files(dir, &mut names)
                .map_err(|e| failed(unit, &format!("cannot list '{}': {e}", dir.display())))?;
            names.sort_by(|a, b| {
                a.as_os_str()
                    .as_encoded_bytes()
                    .cmp(b.as_os_str().as_encoded_bytes())
            });
            out.extend(names.into_iter().map(|name| {
                let path = dir.join(&name);
                (index, name, path)
            }));
        }
        Ok(out)
    }

    /// Compiles, links and publishes `unit`. The caller holds the lock of `key`.
    fn compile(
        &self,
        unit: &NativeBuildUnit,
        files: &LibraryFiles,
        plan: &Plan,
        key: &str,
        results: &Path,
    ) -> Result<BuiltLibrary, String> {
        let started = SystemTime::now();
        // Headers are hashed after the compiler read them. Comparing these stamps afterwards
        // shows whether one changed in between.
        let before: HashMap<OsString, Stamp> = self
            .header_candidates(unit)?
            .into_iter()
            .filter_map(|(_, _, path)| {
                let stamp = Stamp::of(&path).ok()?;
                Some((headers::path_id(&path), stamp))
            })
            .collect();
        let staging = Staging::create(&self.native_dir)?;
        let work = &staging.work;

        let mut included = Vec::new();
        let mut messages = String::new();
        for (index, run) in plan.compiles.iter().enumerate() {
            messages.push_str(&self.run(unit, run, work, &unit.sources[index])?);
            let found = self.toolchain.read_dependencies(work, index).map_err(|e| {
                failed(
                    unit,
                    &format!(
                        "cannot tell which headers '{}' includes: {e}",
                        unit.sources[index].display()
                    ),
                )
            })?;
            included.extend(found);
            fault("compile");
        }
        let used = headers::classify(unit, &self.toolchain.system_dirs()?, work, &included)?;

        messages.push_str(&self.run(unit, &plan.link, work, &unit.package_root)?);
        if let Some(import) = &files.import
            && !work.join(import).is_file()
        {
            return Err(failed(
                unit,
                "the library exports no symbols; mark its functions with `__declspec(dllexport)`",
            ));
        }

        self.check_unchanged(unit, plan, key, &used.package, &before, started)?;

        let mut artifacts = Vec::new();
        for (role, file) in files.roles() {
            let from = work.join(file);
            let publish = || -> io::Result<String> {
                let to = staging.out.join(file);
                fs::rename(&from, &to)?;
                cache::sync_file(&to)?;
                cache::file_digest(&to)
            };
            let digest = publish()
                .map_err(|e| failed(unit, &format!("cannot save '{}': {e}", from.display())))?;
            artifacts.push(Artifact {
                role,
                file: file.to_string(),
                digest,
            });
        }
        let info = BuildInfo {
            build_key: key.to_string(),
            package: unit.package.clone(),
            name: unit.spec.name.clone(),
            source: match &unit.source_id {
                NativeSourceId::Git { url, rev } => format!("git:{url}#{rev}"),
                NativeSourceId::Path { root } => format!("path:{}", root.display()),
            },
            tools: self.toolchain.describe(),
            package_headers: used.package,
            system_headers: used.system,
            artifacts,
        };
        fault("publish");
        let dir = staging.publish(&self.native_dir, results, &info, unit, files)?;
        fault("published");
        if !messages.trim().is_empty() {
            eprintln!(
                "warning: C compiler messages for library '{}' of package '{}':\n{}",
                unit.spec.name,
                unit.package,
                messages.trim_end()
            );
        }
        Ok(info.library(&dir, files))
    }

    /// Runs a tool on `subject` and returns the messages of a successful run.
    fn run(
        &self,
        unit: &NativeBuildUnit,
        run: &ToolInvocation,
        work: &Path,
        subject: &Path,
    ) -> Result<String, String> {
        let output = run.command(work).output().map_err(|e| {
            failed(
                unit,
                &format!("cannot run '{}': {e}", run.program.display()),
            )
        })?;
        // MSVC writes its errors to standard output.
        let mut text = tools::decode(&output.stdout);
        text.push_str(&tools::decode(&output.stderr));
        if !output.status.success() {
            return Err(failed(
                unit,
                &format!(
                    "'{}' failed ({}) for '{}'\n{}",
                    run.program.display(),
                    output.status,
                    subject.display(),
                    text.trim_end()
                ),
            ));
        }
        Ok(self.toolchain.messages(&text, subject))
    }

    /// Refuses a result whose inputs changed while the compiler ran: it may mix two versions.
    fn check_unchanged(
        &self,
        unit: &NativeBuildUnit,
        plan: &Plan,
        key: &str,
        package_headers: &BTreeMap<String, String>,
        before: &HashMap<OsString, Stamp>,
        started: SystemTime,
    ) -> Result<(), String> {
        let header_changed = |recorded: &String| {
            let path = unit.package_root.join(recorded);
            match before.get(&headers::path_id(&path)) {
                Some(stamp) => Stamp::of(&path).ok().as_ref() != Some(stamp),
                // A workspace member may include a file outside the listed directories.
                None => fs::metadata(&path)
                    .and_then(|meta| meta.modified())
                    .map_or(true, |modified| modified > started),
            }
        };
        let changed = package_headers.keys().find(|h| header_changed(h));
        if changed.is_none() && self.build_key(unit, plan)? == key {
            return Ok(());
        }
        let what = changed.map_or("the C sources".to_string(), |h| format!("'{h}'"));
        Err(match &unit.source_id {
            NativeSourceId::Git { .. } => format!(
                "SOURCE_INTEGRITY: {what} of Git package '{}' changed in '{}' while its library '{}' was built; delete that directory and run the command again",
                unit.package,
                unit.package_root.display(),
                unit.spec.name
            ),
            NativeSourceId::Path { .. } => format!(
                "NATIVE_INPUT_CHANGED: {what} of package '{}' changed while its library '{}' was built; run the command again",
                unit.package, unit.spec.name
            ),
        })
    }
}

/// The part of a key used in a directory name; `build-info.json` holds all of it.
fn short(key: &str) -> &str {
    &key[..16]
}

fn failed(unit: &NativeBuildUnit, detail: &str) -> String {
    format!(
        "NATIVE_BUILD_FAILED: library '{}' of package '{}': {detail}",
        unit.spec.name, unit.package
    )
}

/// Names a point of the build at which tests change inputs or end the process.
#[cfg(not(test))]
fn fault(_point: &str) {}

#[cfg(test)]
use tests::fault;

#[cfg(test)]
mod tests;
