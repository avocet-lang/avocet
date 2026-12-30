//! Builds the `[[native.build]]` items of a dependency graph into shared libraries (RFC-0029,
//! DESIGN-TOOL-006). Only `avocet build`, `run` and `test` call this.
//!
//! A library is published in the workspace's `.avocet/build/native/<package>/<target>-<profile>`,
//! never in a package's own directory, and replaces the one made from earlier inputs. The record
//! beside it, `<library>.build-info.json`, holds two keys. The build key covers what is known
//! before compiling: the declaration, the sources, the names of the files a header could come
//! from, and the tools. The result key adds the headers that the compiler reported. Before a
//! library is used, its inputs and files are compared with the record.
//!
//! One lock covers the libraries of a target and profile. A command holds it shared while it uses
//! them and exclusively while it builds.

mod cache;
mod headers;
mod tools;

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use avocet_pkg::{
    BuiltLibrary, FileLock, LockMode, NativeBuildUnit, NativeLanguage, NativeSourceId, TargetOs,
    shared_library_file_name,
};

use cache::{Artifact, BuildInfo, Role, Staging};
use tools::{ToolInvocation, Toolchain};

/// The version of the record and of the keys.
const FORMAT: u64 = 1;
/// How long a command waits for a lock before it says so.
const QUIET_WAIT: Duration = Duration::from_secs(1);

/// How much a build says on standard error besides its error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Notes {
    /// Nothing: a tool reads the command's report there.
    Quiet,
    /// The compilers' messages, and what a command waits for.
    Messages,
    /// Also the tools, and what was built or reused.
    Verbose,
}

/// The libraries of a command, which no other process replaces while `lock` is held.
#[derive(Debug, Default)]
pub(crate) struct BuiltLibraries {
    pub(crate) libraries: Vec<BuiltLibrary>,
    pub(crate) lock: Option<FileLock>,
}

/// Builds `units` in order for the host, reusing the libraries whose inputs are the same. `root`
/// is the workspace's directory.
pub(crate) fn build_native_libraries(
    root: &Path,
    units: &[NativeBuildUnit],
    release: bool,
    notes: Notes,
) -> Result<BuiltLibraries, String> {
    if units.is_empty() {
        return Ok(BuiltLibraries::default());
    }
    let toolchain = Toolchain::find(units)?;
    if notes == Notes::Verbose {
        eprintln!("native: using {}", toolchain.summary);
    }
    let builder = Builder {
        native_dir: root.join(".avocet").join("build").join("native"),
        toolchain,
        release,
        notes,
    };
    let (built, times) = builder.build(units)?;
    if notes == Notes::Verbose {
        for (library, time) in built.libraries.iter().zip(times) {
            let (what, took) = match time {
                Some(time) => (
                    "built",
                    format!(" in {:.0} ms", time.as_secs_f64() * 1000.0),
                ),
                None => ("reused", String::new()),
            };
            eprintln!(
                "native: {what} '{}' of package '{}'{took}: {}",
                library.name,
                library.package,
                library.runtime_path.display()
            );
        }
    }
    Ok(built)
}

/// Reports items that apply to a target this toolchain cannot build libraries for.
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
        "NATIVE_TARGET_UNSUPPORTED: package '{}' builds the library '{}' from {} sources, but {reason}; C and C++ sources are built only on Windows (MSVC) and Linux (GNU), for the host itself",
        unit.package,
        unit.spec.name,
        unit.spec.language.title()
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
    /// The record of the build. It is not one of the library's own files.
    info: String,
}

impl LibraryFiles {
    fn new(name: &str, release: bool) -> Self {
        let os = TargetOs::host().expect("the target was checked");
        let windows = os == TargetOs::Windows;
        Self {
            runtime: shared_library_file_name(os, name),
            import: windows.then(|| format!("{name}.lib")),
            symbols: (windows && !release).then(|| format!("{name}.pdb")),
            info: format!("{name}.build-info.json"),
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
    notes: Notes,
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

    /// Returns the libraries of `units` and how long each took that this call built.
    fn build(
        &self,
        units: &[NativeBuildUnit],
    ) -> Result<(BuiltLibraries, Vec<Option<Duration>>), String> {
        let mut times = vec![None; units.len()];
        loop {
            let shared = self.lock(LockMode::Shared)?;
            let found: Option<Vec<_>> = units
                .iter()
                .map(|unit| self.find(unit))
                .collect::<Result<_, _>>()?;
            if let Some(libraries) = found {
                let lock = Some(shared);
                return Ok((BuiltLibraries { libraries, lock }, times));
            }
            drop(shared);
            let _exclusive = self.lock(LockMode::Exclusive)?;
            for (unit, time) in units.iter().zip(&mut times) {
                // Another process may have built it while this one waited.
                if self.find(unit)?.is_none() {
                    let started = Instant::now();
                    self.compile(unit)?;
                    *time = Some(started.elapsed());
                }
            }
            // Between the two locks another process may replace a library again, so the next
            // round checks all of them.
        }
    }

    fn lock(&self, mode: LockMode) -> Result<FileLock, String> {
        let path = self
            .native_dir
            .join("locks")
            .join(format!("{}.lock", self.variant()));
        let lock = match FileLock::create_within(&path, mode, QUIET_WAIT) {
            Ok(Some(lock)) => Ok(lock),
            Ok(None) => {
                if self.notes != Notes::Quiet {
                    eprintln!(
                        "note: waiting for another avocet command that uses the libraries in '{}'",
                        self.native_dir.display()
                    );
                }
                FileLock::wait(&path, mode)
            }
            Err(e) => Err(e),
        };
        lock.map_err(|e| format!("failed to lock the native build '{}': {e}", path.display()))
    }

    /// The published library of `unit`, if it is current.
    fn find(&self, unit: &NativeBuildUnit) -> Result<Option<BuiltLibrary>, String> {
        let files = LibraryFiles::new(&unit.spec.name, self.release);
        let key = self.build_key(unit, &self.plan(unit, &files))?;
        Ok(cache::probe(&self.library_dir(unit), unit, &files, &key))
    }

    /// The target and profile, as they name a directory and its lock.
    fn variant(&self) -> String {
        let profile = if self.release { "release" } else { "debug" };
        format!("{}-{profile}", host_triple())
    }

    /// Libraries of different items may share this directory: no two of a graph have the same
    /// file name.
    fn library_dir(&self, unit: &NativeBuildUnit) -> PathBuf {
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
        self.native_dir.join(package).join(self.variant())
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
        self.toolchain.hash_identity(unit, &mut hash);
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

    /// Compiles, links and publishes `unit`. The caller holds the exclusive lock.
    fn compile(&self, unit: &NativeBuildUnit) -> Result<(), String> {
        let files = &LibraryFiles::new(&unit.spec.name, self.release);
        let plan = &self.plan(unit, files);
        let key = &self.build_key(unit, plan)?;
        let started = SystemTime::now();
        let staging = Staging::create(&self.native_dir.join("staging").join(self.variant()))?;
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
        let used = headers::classify(unit, &self.toolchain.system_dirs(unit)?, work, &included)?;

        messages.push_str(&self.run(unit, &plan.link, work, &unit.package_root)?);
        if let Some(import) = &files.import
            && !work.join(import).is_file()
        {
            return Err(failed(
                unit,
                match unit.spec.language {
                    NativeLanguage::C => {
                        "the library exports no symbols; mark its functions with `__declspec(dllexport)`"
                    }
                    NativeLanguage::Cpp => {
                        "the library exports no symbols; mark its functions with `extern \"C\" __declspec(dllexport)`"
                    }
                },
            ));
        }

        self.check_unchanged(unit, plan, key, &used.package, &before, started)?;

        let mut artifacts = Vec::new();
        for (role, file) in files.roles() {
            let from = work.join(file);
            let digest = cache::sync_file(&from)
                .and_then(|()| cache::file_digest(&from))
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
            tools: self.toolchain.describe(unit),
            package_headers: used.package,
            system_headers: used.system,
            artifacts,
        };
        fault("publish");
        staging.publish(&self.library_dir(unit), &info, files)?;
        fault("published");
        if self.notes != Notes::Quiet && !messages.trim().is_empty() {
            eprintln!(
                "warning: {} compiler messages for library '{}' of package '{}':\n{}",
                unit.spec.language.title(),
                unit.spec.name,
                unit.package,
                messages.trim_end()
            );
        }
        Ok(())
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
        let what = changed.map_or("a source file".to_string(), |h| format!("'{h}'"));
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
