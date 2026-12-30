//! The C and C++ compilers and the linker: finding them, and the command lines Avocet decides.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use avocet_codegen_cranelift::msvc::{self, MsvcToolchain};
use avocet_pkg::{NativeBuildUnit, NativeLanguage, NativeStandard};

use super::cache::Fields;
use super::{LibraryFiles, Stamp, headers};

/// Variables that add options or search directories behind the build's back, or make the compiler
/// write more files. The tools do not see them.
const REMOVED_ENV: [&str; 12] = [
    "CL",
    "_CL_",
    "LINK",
    "_LINK_",
    "CPATH",
    "C_INCLUDE_PATH",
    "CPLUS_INCLUDE_PATH",
    "LIBRARY_PATH",
    "LD_RUN_PATH",
    "DEPENDENCIES_OUTPUT",
    "SUNPRO_DEPENDENCIES",
    "CCC_OVERRIDE_OPTIONS",
];
/// Variables that say where GCC finds its own parts. The tools need them, so they are part of the
/// build key.
const KEPT_ENV: [&str; 2] = ["GCC_EXEC_PREFIX", "COMPILER_PATH"];
/// Visual Studio 2019 16.11, the first with `/std:c++20`. An older `cl` only warns about the
/// option and compiles as C++14.
const MIN_MSVC_CPP20: [u64; 3] = [14, 29, 30133];

/// One run of a tool, without a shell. The build key hashes all of it.
pub(super) struct ToolInvocation {
    pub(super) program: PathBuf,
    args: Vec<OsString>,
    /// Changes to the inherited environment; `None` removes a variable.
    env: Vec<(&'static str, Option<OsString>)>,
}

impl ToolInvocation {
    pub(super) fn command(&self, work: &Path) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .current_dir(work)
            .stdin(Stdio::null());
        for (name, value) in &self.env {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        command
    }

    pub(super) fn hash(&self, hash: &mut Fields) {
        hash.path(&self.program).count(self.args.len());
        for arg in &self.args {
            hash.add(arg.as_encoded_bytes());
        }
        hash.count(self.env.len());
        for (name, value) in &self.env {
            hash.add(name);
            match value {
                Some(value) => hash.add("set").add(value.as_encoded_bytes()),
                None => hash.add("removed"),
            };
        }
    }
}

/// An executable and what identifies its version.
#[derive(Clone)]
struct Tool {
    path: PathBuf,
    stamp: Stamp,
    version: String,
}

impl Tool {
    fn new(path: PathBuf, version: String) -> Result<Self, String> {
        let stamp =
            Stamp::of(&path).map_err(|e| unavailable(&format!("'{}': {e}", path.display())))?;
        Ok(Self {
            path,
            stamp,
            version,
        })
    }

    fn hash(&self, hash: &mut Fields) {
        hash.path(&self.path)
            .add(self.stamp.len.to_string())
            .add(&self.stamp.modified)
            .add(&self.version);
    }
}

enum Family {
    Msvc(MsvcToolchain),
    /// GCC or Clang, whose compiler also links.
    Gnu,
}

/// The compiler of one language, and the linker that finishes its libraries.
#[derive(Clone)]
struct Driver {
    language: NativeLanguage,
    compiler: Tool,
    linker: Tool,
}

pub(super) struct Toolchain {
    family: Family,
    /// One for each language that was asked for.
    drivers: Vec<Driver>,
    env: Vec<(&'static str, Option<OsString>)>,
    /// One line for `--verbose`.
    pub(super) summary: String,
}

fn unavailable(detail: &str) -> String {
    format!("NATIVE_TOOLCHAIN_UNAVAILABLE: {detail}")
}

/// The languages whose compilers build `unit`: that of the item, which decides the runtime the
/// library links, and that of each source.
pub(super) fn languages(unit: &NativeBuildUnit) -> Vec<NativeLanguage> {
    let sources = (0..unit.sources.len()).map(|index| source_language(unit, index));
    let mut found = vec![unit.spec.language];
    for language in sources {
        if !found.contains(&language) {
            found.push(language);
        }
    }
    found
}

fn source_language(unit: &NativeBuildUnit, index: usize) -> NativeLanguage {
    NativeLanguage::of_source(&unit.spec.sources[index]).unwrap_or(unit.spec.language)
}

impl Toolchain {
    /// Finds the tools that build `units`. A compiler of a language that none of them uses is not
    /// looked for.
    pub(super) fn find(units: &[NativeBuildUnit]) -> Result<Self, String> {
        let mut needed = Vec::new();
        for language in units.iter().flat_map(languages) {
            if !needed.contains(&language) {
                needed.push(language);
            }
        }
        let toolchain = Self::find_languages(&needed)?;
        if let Family::Msvc(found) = &toolchain.family
            && let Some(unit) = units
                .iter()
                .find(|unit| unit.spec.standard == NativeStandard::Cpp20)
            && !found.tools.is_at_least(&MIN_MSVC_CPP20)
        {
            return Err(unavailable(&format!(
                "library '{}' of package '{}' needs C++20, but MSVC {} at '{}' does not support it; install Visual Studio 2019 16.11 or newer, or its Build Tools",
                unit.spec.name,
                unit.package,
                found.tools.version,
                found.tools.dir.display()
            )));
        }
        Ok(toolchain)
    }

    pub(super) fn find_languages(languages: &[NativeLanguage]) -> Result<Self, String> {
        let removed = REMOVED_ENV.iter().map(|name| (*name, None));
        let kept = KEPT_ENV
            .iter()
            .filter_map(|name| Some((*name, Some(std::env::var_os(name)?))));
        let env = removed.chain(kept).collect();
        if cfg!(windows) {
            Self::find_msvc(languages, env)
        } else {
            Self::find_gnu(languages, env)
        }
    }

    fn find_msvc(
        languages: &[NativeLanguage],
        mut env: Vec<(&'static str, Option<OsString>)>,
    ) -> Result<Self, String> {
        let found = msvc::find_msvc_toolchain().map_err(|e| unavailable(&e))?;
        // The version is that of the tools' directory: running `cl` to ask it would cost more
        // than checking the whole cache.
        let version = &found.tools.version;
        let summary = format!(
            "MSVC {version} ('{}'), {}",
            found.tools.dir.display(),
            match &found.sdk {
                Some(sdk) => format!("Windows SDK {} ('{}')", sdk.version, sdk.root.display()),
                None => "INCLUDE and LIB of the developer command prompt".to_string(),
            }
        );
        env.push(("INCLUDE", Some(found.include.clone())));
        env.push(("LIB", Some(found.lib.clone())));
        // One `cl` compiles both languages.
        let compiler = Tool::new(found.compiler(), version.clone())?;
        let linker = Tool::new(found.linker(), version.clone())?;
        let drivers = languages.iter().map(|language| Driver {
            language: *language,
            compiler: compiler.clone(),
            linker: linker.clone(),
        });
        Ok(Self {
            drivers: drivers.collect(),
            family: Family::Msvc(found),
            env,
            summary,
        })
    }

    fn find_gnu(
        languages: &[NativeLanguage],
        env: Vec<(&'static str, Option<OsString>)>,
    ) -> Result<Self, String> {
        let mut drivers = Vec::new();
        let mut summaries = Vec::new();
        for language in languages {
            let (driver, summary) = Self::find_gnu_driver(*language, &env)?;
            drivers.push(driver);
            summaries.push(summary);
        }
        Ok(Self {
            family: Family::Gnu,
            drivers,
            env,
            summary: summaries.join("; "),
        })
    }

    /// The compiler of `language` with its linker, and a line about them.
    fn find_gnu_driver(
        language: NativeLanguage,
        env: &[(&'static str, Option<OsString>)],
    ) -> Result<(Driver, String), String> {
        let (variable, usual) = match language {
            NativeLanguage::C => ("AVOCET_CC", "cc"),
            NativeLanguage::Cpp => ("AVOCET_CXX", "c++"),
        };
        let chosen = std::env::var_os(variable);
        let path = find_program(chosen.as_deref().unwrap_or(OsStr::new(usual))).ok_or_else(|| {
            unavailable(&match &chosen {
                Some(name) => format!(
                    "{variable} names '{}', which is not an executable file or a program on PATH",
                    name.to_string_lossy()
                ),
                None => format!(
                    "no {} compiler: '{usual}' is not on PATH; install GCC or Clang (on Debian and Ubuntu: `sudo apt install build-essential`) or set {variable}",
                    language.title()
                ),
            })
        })?;
        let machine = ask(&path, &["-dumpmachine"], env)?;
        let arch = machine.split('-').next().unwrap_or_default();
        if arch != std::env::consts::ARCH {
            return Err(unavailable(&format!(
                "'{}' compiles for '{machine}', but the host is {}; set {variable} to a compiler for the host",
                path.display(),
                std::env::consts::ARCH
            )));
        }
        let version = ask(&path, &["--version"], env)?;
        let ld = ask(&path, &["-print-prog-name=ld"], env)?;
        let ld = find_program(OsStr::new(&ld)).ok_or_else(|| {
            unavailable(&format!(
                "'{}' has no linker: '{ld}' was not found; install binutils",
                path.display()
            ))
        })?;
        let ld_version = ask(&ld, &["--version"], env)?;
        let summary = format!(
            "{version} ('{}'), {ld_version} ('{}')",
            path.display(),
            ld.display()
        );
        let driver = Driver {
            language,
            compiler: Tool::new(path, format!("{version} {machine}"))?,
            linker: Tool::new(ld, ld_version)?,
        };
        Ok((driver, summary))
    }

    fn driver(&self, language: NativeLanguage) -> &Driver {
        self.drivers
            .iter()
            .find(|driver| driver.language == language)
            .expect("the tools were found for the languages of every unit")
    }

    /// Hashes the tools that build `unit`.
    pub(super) fn hash_identity(&self, unit: &NativeBuildUnit, hash: &mut Fields) {
        for language in languages(unit) {
            let driver = self.driver(language);
            driver.compiler.hash(hash);
            driver.linker.hash(hash);
        }
        if let Family::Msvc(found) = &self.family {
            match &found.sdk {
                Some(sdk) => hash.path(&sdk.root).add(&sdk.version),
                None => hash.add("developer prompt"),
            };
        }
    }

    /// The tools that build `unit`.
    pub(super) fn describe(&self, unit: &NativeBuildUnit) -> Vec<String> {
        let mut lines = Vec::new();
        for language in languages(unit) {
            let driver = self.driver(language);
            for tool in [&driver.compiler, &driver.linker] {
                let line = format!("{} ({})", tool.path.display(), tool.version);
                if !lines.contains(&line) {
                    lines.push(line);
                }
            }
        }
        lines
    }

    /// Compiles source `index` to `<index>.obj` or `<index>.o`, and lists its headers in
    /// `<index>.json` or `<index>.d`. The number keeps sources of the same name apart.
    pub(super) fn compile(
        &self,
        unit: &NativeBuildUnit,
        index: usize,
        release: bool,
    ) -> ToolInvocation {
        let spec = &unit.spec;
        let language = source_language(unit, index);
        // The C sources of a C++ library use the usual C standard.
        let standard = if language == spec.language {
            spec.standard
        } else {
            NativeStandard::default_for(language)
        }
        .name();
        let mut args: Vec<OsString> = Vec::new();
        let (define, include) = match self.family {
            Family::Msvc(_) => {
                // `/MD` in both profiles: a program and its libraries share one C runtime, and
                // the debug runtime cannot be distributed. `/utf-8` because sources would
                // otherwise be read in the code page of the machine that builds them.
                args.extend(["/nologo", "/c", "/utf-8", "/MD"].map(Into::into));
                // C++ exceptions work and `__cplusplus` is true, as with GCC and Clang. Without
                // these, `cl` accepts what other compilers refuse.
                let dialect: &[&str] = match language {
                    NativeLanguage::C => &["/TC"],
                    NativeLanguage::Cpp => &["/TP", "/EHsc", "/permissive-", "/Zc:__cplusplus"],
                };
                args.extend(dialect.iter().map(Into::into));
                args.push(format!("/std:{standard}").into());
                let profile: &[&str] = if release { &["/O2"] } else { &["/Od", "/Z7"] };
                args.extend(profile.iter().map(Into::into));
                ("/D", "/I")
            }
            Family::Gnu => {
                args.extend(["-c", "-fPIC"].map(Into::into));
                args.push(format!("-std={standard}").into());
                let profile: &[&str] = if release { &["-O2"] } else { &["-O0", "-g"] };
                args.extend(profile.iter().map(Into::into));
                ("-D", "-I")
            }
        };
        args.extend(spec.defines.iter().map(|d| format!("{define}{d}").into()));
        for dir in &unit.include_dirs {
            args.push(joined(include, dir));
        }
        match self.family {
            Family::Msvc(_) => {
                args.push("/sourceDependencies".into());
                args.push(format!("{index}.json").into());
                args.push(format!("/Fo{index}.obj").into());
            }
            Family::Gnu => {
                args.extend(["-MD", "-MF"].map(Into::into));
                args.push(format!("{index}.d").into());
                args.push("-o".into());
                args.push(format!("{index}.o").into());
            }
        }
        args.push(unit.sources[index].clone().into());
        self.invocation(&self.driver(language).compiler, args)
    }

    /// Links the objects into the shared library. The C++ compiler of a GNU toolchain adds the
    /// C++ runtime as a shared library; objects of MSVC name theirs.
    pub(super) fn link(&self, unit: &NativeBuildUnit, files: &LibraryFiles) -> ToolInvocation {
        let mut args: Vec<OsString> = Vec::new();
        let count = unit.sources.len();
        let driver = self.driver(unit.spec.language);
        match self.family {
            Family::Msvc(_) => {
                args.extend(["/NOLOGO", "/DLL", "/INCREMENTAL:NO"].map(Into::into));
                args.push(format!("/OUT:{}", files.runtime).into());
                if let Some(import) = &files.import {
                    args.push(format!("/IMPLIB:{import}").into());
                }
                if let Some(symbols) = &files.symbols {
                    // The library names only the file, which a debugger looks for beside it.
                    args.push("/DEBUG".into());
                    args.push(format!("/PDB:{symbols}").into());
                    args.push(format!("/PDBALTPATH:{symbols}").into());
                }
                args.extend((0..count).map(|index| format!("{index}.obj").into()));
                args.extend(unit.spec.libs.iter().map(|lib| format!("{lib}.lib").into()));
                self.invocation(&driver.linker, args)
            }
            Family::Gnu => {
                args.extend(["-shared", "-fPIC", "-o"].map(Into::into));
                args.push(files.runtime.clone().into());
                args.push(format!("-Wl,-soname,{}", files.runtime).into());
                args.push("-Wl,--no-undefined".into());
                args.extend((0..count).map(|index| format!("{index}.o").into()));
                args.extend(unit.spec.libs.iter().map(|lib| format!("-l{lib}").into()));
                self.invocation(&driver.compiler, args)
            }
        }
    }

    fn invocation(&self, tool: &Tool, args: Vec<OsString>) -> ToolInvocation {
        ToolInvocation {
            program: tool.path.clone(),
            args,
            env: self.env.clone(),
        }
    }

    /// The headers that compiling source `index` in `work` read.
    pub(super) fn read_dependencies(
        &self,
        work: &Path,
        index: usize,
    ) -> Result<Vec<PathBuf>, String> {
        let msvc = matches!(self.family, Family::Msvc(_));
        let file = work.join(format!("{index}.{}", if msvc { "json" } else { "d" }));
        let bytes = fs::read(&file)
            .map_err(|e| format!("the compiler did not write '{}': {e}", file.display()))?;
        if msvc {
            headers::parse_source_dependencies(&bytes)
        } else {
            headers::parse_make_rule(&bytes)
        }
    }

    /// The real paths of the directories that hold the toolchain's and the system's headers for
    /// the languages of `unit`.
    pub(super) fn system_dirs(&self, unit: &NativeBuildUnit) -> Result<Vec<PathBuf>, String> {
        let mut dirs = Vec::new();
        for language in languages(unit) {
            for dir in self.language_dirs(language)? {
                if !dirs.contains(&dir) {
                    dirs.push(dir);
                }
            }
        }
        Ok(dirs)
    }

    fn language_dirs(&self, language: NativeLanguage) -> Result<Vec<PathBuf>, String> {
        let compiler = &self.driver(language).compiler;
        let dirs: Vec<PathBuf> = match &self.family {
            Family::Msvc(found) => std::env::split_paths(&found.include).collect(),
            Family::Gnu => {
                let name = match language {
                    NativeLanguage::C => "c",
                    NativeLanguage::Cpp => "c++",
                };
                // The list is on standard error, with headings in the user's language unless
                // the C locale is set.
                let output = ToolInvocation {
                    program: compiler.path.clone(),
                    args: ["-E", "-v", "-x", name, "/dev/null"].map(Into::into).into(),
                    env: self
                        .env
                        .iter()
                        .cloned()
                        .chain([("LC_ALL", Some("C".into()))])
                        .collect(),
                }
                .command(Path::new("/"))
                .output()
                .map_err(|e| {
                    unavailable(&format!("cannot run '{}': {e}", compiler.path.display()))
                })?;
                parse_search_dirs(&String::from_utf8_lossy(&output.stderr))
            }
        };
        let dirs: Vec<PathBuf> = dirs
            .iter()
            .filter(|dir| dir.is_absolute())
            .filter_map(|dir| headers::real_path(dir).ok())
            .collect();
        if dirs.is_empty() {
            return Err(unavailable(&format!(
                "'{}' names no system header directory",
                compiler.path.display()
            )));
        }
        Ok(dirs)
    }

    /// What a successful run printed, without the lines MSVC always prints: the name of the
    /// source and the import library it creates.
    pub(super) fn messages(&self, text: &str, subject: &Path) -> String {
        if matches!(self.family, Family::Gnu) {
            return text.to_string();
        }
        let source = subject.file_name().map(OsStr::to_string_lossy);
        text.lines()
            .filter(|line| {
                let line = line.trim();
                let echo = source.as_deref().is_some_and(|name| line == name);
                let creating = line.contains(".lib") && line.contains(".exp");
                !line.is_empty() && !echo && !creating
            })
            .map(|line| format!("{line}\n"))
            .collect()
    }
}

/// The directories between "search starts here" and "End of search list" of `cc -E -v`.
fn parse_search_dirs(text: &str) -> Vec<PathBuf> {
    text.lines()
        .skip_while(|line| !line.starts_with("#include <...>"))
        .skip(1)
        .take_while(|line| line.starts_with(' '))
        .map(|line| PathBuf::from(line.trim()))
        .collect()
}

fn joined(option: &str, path: &Path) -> OsString {
    let mut arg = OsString::from(option);
    arg.push(path);
    arg
}

/// The first line `program` prints for `args`.
fn ask(
    program: &Path,
    args: &[&str],
    env: &[(&'static str, Option<OsString>)],
) -> Result<String, String> {
    let run = ToolInvocation {
        program: program.to_path_buf(),
        args: args.iter().map(Into::into).collect(),
        env: env.to_vec(),
    };
    let problem = |detail: String| {
        unavailable(&format!(
            "'{} {}' {detail}",
            program.display(),
            args.join(" ")
        ))
    };
    let output = run
        .command(Path::new("/"))
        .output()
        .map_err(|e| problem(format!("cannot run: {e}")))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next().unwrap_or_default().trim();
    if !output.status.success() || line.is_empty() {
        return Err(problem(format!("failed ({})", output.status)));
    }
    Ok(line.to_string())
}

/// The absolute path of `name`: a path as it is, or a program on `PATH`. A link is not followed,
/// because compilers look at the name they were started with.
fn find_program(name: &OsStr) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.components().count() > 1 {
        return std::path::absolute(path).ok().filter(|p| p.is_file());
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(path))
        .find(|candidate| candidate.is_file())
}

/// The text a tool printed. MSVC uses the console's or the system's code page, not UTF-8.
pub(super) fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => decode_system(bytes),
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn decode_system(bytes: &[u8]) -> String {
    const CP_ACP: u32 = 0;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MultiByteToWideChar(
            page: u32,
            flags: u32,
            text: *const u8,
            len: i32,
            out: *mut u16,
            out_len: i32,
        ) -> i32;
    }
    let Ok(len) = i32::try_from(bytes.len()) else {
        return String::from_utf8_lossy(bytes).into_owned();
    };
    // A code page never yields more UTF-16 units than it has bytes.
    let mut wide = vec![0u16; bytes.len()];
    // SAFETY: `len` is the length of both buffers, which stay alive during the call.
    let written =
        unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), len) };
    if written <= 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    String::from_utf16_lossy(&wide[..written as usize])
}

#[cfg(not(windows))]
fn decode_system(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_directories_are_read_from_the_verbose_output() {
        let text = "Target: x\n#include \"...\" search starts here:\n#include <...> search starts here:\n /usr/lib/gcc/x/13/include\n /usr/include\nEnd of search list.\n /not/this\n";
        assert_eq!(
            parse_search_dirs(text),
            [
                PathBuf::from("/usr/lib/gcc/x/13/include"),
                PathBuf::from("/usr/include")
            ]
        );
        assert!(parse_search_dirs("cc: error\n").is_empty());
    }
}
