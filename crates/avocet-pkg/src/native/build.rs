//! `[[native.build]]` declarations (RFC-0029, [`docs/spec/package-manifest.md`] §6): parsing,
//! serialization, and the units a dependency graph builds for one platform. Nothing here runs a
//! compiler; `avocet build`, `run` and `test` do that in the CLI.
//!
//! [`docs/spec/package-manifest.md`]: ../../../../docs/spec/package-manifest.md

use std::fmt::Write as _;
use std::path::PathBuf;

use super::{TargetOs, resolve_native_path, toml_list};
use crate::{
    PackageSource, ResolvedWorkspace, escape_toml_str, parse_toml_string, parse_toml_string_array,
};

pub(crate) const BUILD_TABLE: &str = "[[native.build]]";

/// The language of a declaration's sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeLanguage {
    C,
    /// C++, and C for the sources named `.c`.
    Cpp,
}

impl NativeLanguage {
    /// The name in a manifest.
    pub fn name(self) -> &'static str {
        match self {
            Self::C => "c",
            Self::Cpp => "cpp",
        }
    }

    /// The name in messages.
    pub fn title(self) -> &'static str {
        match self {
            Self::C => "C",
            Self::Cpp => "C++",
        }
    }

    /// The language that a source file of this name is compiled as.
    pub fn of_source(source: &str) -> Option<Self> {
        let name = source.rsplit(['/', '\\']).next().unwrap_or_default();
        let (stem, extension) = name.rsplit_once('.')?;
        match extension {
            _ if stem.is_empty() => None,
            "c" => Some(Self::C),
            "cpp" | "cc" | "cxx" => Some(Self::Cpp),
            _ => None,
        }
    }
}

/// The kind of library a declaration produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeLibraryKind {
    Shared,
}

/// The language standard the sources are compiled as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeStandard {
    C11,
    C17,
    Cpp17,
    Cpp20,
}

impl NativeStandard {
    const ALL: [Self; 4] = [Self::C11, Self::C17, Self::Cpp17, Self::Cpp20];

    /// The name in a manifest, which is also what the compilers call it.
    pub fn name(self) -> &'static str {
        match self {
            Self::C11 => "c11",
            Self::C17 => "c17",
            Self::Cpp17 => "c++17",
            Self::Cpp20 => "c++20",
        }
    }

    pub fn language(self) -> NativeLanguage {
        match self {
            Self::C11 | Self::C17 => NativeLanguage::C,
            Self::Cpp17 | Self::Cpp20 => NativeLanguage::Cpp,
        }
    }

    pub fn default_for(language: NativeLanguage) -> Self {
        match language {
            NativeLanguage::C => Self::C11,
            NativeLanguage::Cpp => Self::Cpp17,
        }
    }
}

/// One `[[native.build]]` item, as written: a shared library built from C or C++ sources.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeBuildSpec {
    pub name: String,
    pub language: NativeLanguage,
    pub kind: NativeLibraryKind,
    pub sources: Vec<String>,
    pub include_dirs: Vec<String>,
    pub defines: Vec<String>,
    /// The standard of the sources in `language`.
    pub standard: NativeStandard,
    /// System libraries the shared library itself links.
    pub libs: Vec<String>,
    /// The platforms the item applies to; empty means all of them.
    pub platforms: Vec<TargetOs>,
}

impl NativeBuildSpec {
    pub fn applies_to(&self, os: Option<TargetOs>) -> bool {
        self.platforms.is_empty() || os.is_some_and(|os| self.platforms.contains(&os))
    }

    fn overlaps(&self, other: &Self) -> bool {
        TargetOs::ALL
            .iter()
            .any(|os| self.applies_to(Some(*os)) && other.applies_to(Some(*os)))
    }

    /// The item as canonical TOML: equal declarations have equal text.
    pub fn to_toml_string(&self) -> String {
        let mut out = format!("{BUILD_TABLE}\n");
        let _ = writeln!(out, "name = \"{}\"", escape_toml_str(&self.name));
        let language = self.language.name();
        let kind = match self.kind {
            NativeLibraryKind::Shared => "shared",
        };
        let _ = writeln!(out, "language = \"{language}\"\nkind = \"{kind}\"");
        if !self.platforms.is_empty() {
            let names: Vec<String> = self
                .platforms
                .iter()
                .map(|os| os.table_name().to_string())
                .collect();
            let _ = writeln!(out, "platforms = [{}]", toml_list(&names));
        }
        let _ = writeln!(out, "sources = [{}]", toml_list(&self.sources));
        for (key, items) in [
            ("include-dirs", &self.include_dirs),
            ("defines", &self.defines),
        ] {
            if !items.is_empty() {
                let _ = writeln!(out, "{key} = [{}]", toml_list(items));
            }
        }
        if self.standard != NativeStandard::default_for(self.language) {
            let _ = writeln!(out, "standard = \"{}\"", self.standard.name());
        }
        if !self.libs.is_empty() {
            let _ = writeln!(out, "libs = [{}]", toml_list(&self.libs));
        }
        out
    }
}

/// A `[[native.build]]` item being parsed.
pub(crate) struct NativeBuildDraft {
    /// The line of its header.
    line: usize,
    seen: Vec<String>,
    name: Option<String>,
    language: Option<NativeLanguage>,
    kind: Option<NativeLibraryKind>,
    sources: Option<Vec<String>>,
    include_dirs: Vec<String>,
    defines: Vec<String>,
    standard: Option<NativeStandard>,
    libs: Vec<String>,
    platforms: Vec<TargetOs>,
}

impl NativeBuildDraft {
    pub(crate) fn new(line: usize) -> Self {
        Self {
            line,
            seen: Vec::new(),
            name: None,
            language: None,
            kind: None,
            sources: None,
            include_dirs: Vec::new(),
            defines: Vec::new(),
            standard: None,
            libs: Vec::new(),
            platforms: Vec::new(),
        }
    }

    /// Applies one `key = value` line of the item.
    pub(crate) fn apply(&mut self, key: &str, value: &str) -> Result<(), String> {
        if self.seen.iter().any(|seen| seen == key) {
            return Err(format!("{BUILD_TABLE} key '{key}' is set twice"));
        }
        self.seen.push(key.to_string());
        let at = |e: String| format!("{BUILD_TABLE} key '{key}': {e}");
        let string = || parse_toml_string(value).map_err(at);
        let list = || parse_toml_string_array(value).map_err(at);
        match key {
            "name" => {
                let name = string()?;
                check_name(&name).map_err(at)?;
                self.name = Some(name);
            }
            "language" => {
                self.language = Some(match string()?.as_str() {
                    "c" => NativeLanguage::C,
                    "cpp" => NativeLanguage::Cpp,
                    other => {
                        return Err(at(format!(
                            "unknown value \"{other}\"; expected \"c\" or \"cpp\""
                        )));
                    }
                });
            }
            "kind" => {
                self.kind = Some(match string()?.as_str() {
                    "shared" => NativeLibraryKind::Shared,
                    "static" => {
                        return Err(at("\"static\" is not supported yet; use \"shared\"".into()));
                    }
                    other => {
                        return Err(at(format!(
                            "unknown value \"{other}\"; expected \"shared\""
                        )));
                    }
                });
            }
            "sources" => {
                let sources = list()?;
                if sources.is_empty() {
                    return Err(at("at least one source file is required".into()));
                }
                for (index, source) in sources.iter().enumerate() {
                    check_source(source).map_err(at)?;
                    if sources[..index].contains(source) {
                        return Err(at(format!("'{source}' is listed twice")));
                    }
                }
                self.sources = Some(sources);
            }
            "include-dirs" => {
                self.include_dirs = list()?;
                if self.include_dirs.iter().any(String::is_empty) {
                    return Err(at(
                        "an entry is empty; use \".\" for the package directory".into()
                    ));
                }
            }
            "defines" => {
                self.defines = list()?;
                for define in &self.defines {
                    check_define(define).map_err(at)?;
                }
            }
            "standard" => {
                let name = string()?;
                let known = NativeStandard::ALL.into_iter().find(|s| s.name() == name);
                self.standard = Some(known.ok_or_else(|| {
                    at(format!(
                        "unknown value \"{name}\"; expected \"c11\", \"c17\", \"c++17\" or \"c++20\""
                    ))
                })?);
            }
            "libs" => {
                self.libs = list()?;
                for lib in &self.libs {
                    check_library(lib).map_err(at)?;
                }
            }
            "platforms" => {
                for name in list()? {
                    let os = TargetOs::from_table_name(&name).ok_or_else(|| {
                        at(format!(
                            "unknown platform \"{name}\"; expected windows, linux or macos"
                        ))
                    })?;
                    if self.platforms.contains(&os) {
                        return Err(at(format!("\"{name}\" is listed twice")));
                    }
                    self.platforms.push(os);
                }
                if self.platforms.is_empty() {
                    return Err(at(
                        "the list is empty; omit the key to build on every platform".into(),
                    ));
                }
            }
            other => {
                let hint = match other {
                    "include_dirs" => " (did you mean 'include-dirs'?)",
                    "source" => " (did you mean 'sources'?)",
                    _ => "",
                };
                return Err(format!("unknown {BUILD_TABLE} key '{other}'{hint}"));
            }
        }
        Ok(())
    }

    /// Checks that the item is complete and consistent, and adds it to `builds`.
    pub(crate) fn finish(self, builds: &mut Vec<NativeBuildSpec>) -> Result<(), String> {
        let line = self.line;
        let missing =
            |key: &str| format!("line {line}: {BUILD_TABLE} is missing required key '{key}'");
        let name = self.name.ok_or_else(|| missing("name"))?;
        let language = self.language.ok_or_else(|| missing("language"))?;
        let kind = self.kind.ok_or_else(|| missing("kind"))?;
        let sources = self.sources.ok_or_else(|| missing("sources"))?;
        // The keys may come in any order, so what depends on the language is checked here.
        if language == NativeLanguage::C
            && let Some(source) = sources
                .iter()
                .find(|s| NativeLanguage::of_source(s) == Some(NativeLanguage::Cpp))
        {
            return Err(format!(
                "line {line}: {BUILD_TABLE} item '{name}' has the C++ source '{source}'; set language = \"cpp\""
            ));
        }
        let standard = self
            .standard
            .unwrap_or(NativeStandard::default_for(language));
        if standard.language() != language {
            return Err(format!(
                "line {line}: {BUILD_TABLE} item '{name}' has the standard \"{}\", which is not one of language \"{}\"",
                standard.name(),
                language.name()
            ));
        }
        let spec = NativeBuildSpec {
            name,
            language,
            kind,
            sources,
            include_dirs: self.include_dirs,
            defines: self.defines,
            standard,
            libs: self.libs,
            platforms: self.platforms,
        };
        if builds
            .iter()
            .any(|other| other.name == spec.name && other.overlaps(&spec))
        {
            return Err(format!(
                "line {line}: more than one {BUILD_TABLE} item named '{}' applies to the same platform; give each a different 'platforms' list",
                spec.name
            ));
        }
        builds.push(spec);
        Ok(())
    }
}

fn check_name(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if valid {
        return Ok(());
    }
    Err(format!(
        "invalid library name '{name}'; start with a letter or '_' and use only letters, digits, '_' and '-'"
    ))
}

fn check_source(source: &str) -> Result<(), String> {
    if source.contains(['*', '?']) {
        return Err(format!(
            "'{source}' looks like a pattern; list each source file"
        ));
    }
    if NativeLanguage::of_source(source).is_none() || source.contains(char::is_control) {
        return Err(format!(
            "'{source}' is not a '.c', '.cpp', '.cc' or '.cxx' file"
        ));
    }
    Ok(())
}

fn check_define(define: &str) -> Result<(), String> {
    let name = define.split_once('=').map_or(define, |(name, _)| name);
    let mut chars = name.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !define.contains(char::is_control);
    if valid {
        return Ok(());
    }
    Err(format!(
        "invalid macro '{define}'; write \"NAME\" or \"NAME=VALUE\""
    ))
}

/// A name reaches the linker's command line, so one that the linker would read as an option, a
/// response file or a path is refused.
fn check_library(lib: &str) -> Result<(), String> {
    if lib.is_empty()
        || lib.starts_with(['-', '@'])
        || lib.contains(['/', '\\', ':'])
        || lib.contains(char::is_control)
    {
        return Err(format!(
            "library name '{lib}' must be a plain name without path separators"
        ));
    }
    Ok(())
}

/// Where the package of a build came from, as the build key identifies it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeSourceId {
    Git { url: String, rev: String },
    Path { root: PathBuf },
}

/// A declaration that applies to the target, with checked paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeBuildUnit {
    pub package: String,
    pub source_id: NativeSourceId,
    pub package_root: PathBuf,
    /// Whether the package may only read files of its own directory: every package that is not a
    /// workspace member.
    pub confined: bool,
    pub sources: Vec<PathBuf>,
    pub include_dirs: Vec<PathBuf>,
    pub spec: NativeBuildSpec,
}

/// A library made from a [`NativeBuildUnit`], for the linker and the JIT.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltLibrary {
    pub package: String,
    pub name: String,
    /// What a program links: the import library on Windows, the shared library elsewhere.
    pub link_path: PathBuf,
    /// The shared library that a program loads.
    pub runtime_path: PathBuf,
    pub result_key: String,
    /// SHA-256 over the library's files.
    pub digest: String,
}

/// The file name of the shared library `name` on `os`.
pub fn shared_library_file_name(os: TargetOs, name: &str) -> String {
    match os {
        TargetOs::Windows => format!("{name}.dll"),
        TargetOs::Linux => format!("lib{name}.so"),
        TargetOs::Macos => format!("lib{name}.dylib"),
    }
}

impl ResolvedWorkspace {
    /// The `[[native.build]]` items of every package that apply to `os`, dependents first. Checks
    /// their paths and that no two libraries of the graph share a file name.
    pub fn native_builds(&self, os: Option<TargetOs>) -> Result<Vec<NativeBuildUnit>, String> {
        let mut units = Vec::new();
        for package in self.packages.iter().rev() {
            let applying = package.native.builds.iter().filter(|b| b.applies_to(os));
            for spec in applying {
                let resolve = |key: &str, raw: &String, want_dir: bool| {
                    let what = format!("{BUILD_TABLE} '{}' {key}", spec.name);
                    resolve_native_path(package, &what, raw, want_dir)
                };
                let sources = spec
                    .sources
                    .iter()
                    .map(|raw| resolve("sources", raw, false))
                    .collect::<Result<_, _>>()?;
                let include_dirs = spec
                    .include_dirs
                    .iter()
                    .map(|raw| resolve("include-dirs", raw, true))
                    .collect::<Result<_, _>>()?;
                let package_root = package.root().to_path_buf();
                units.push(NativeBuildUnit {
                    package: package.name.clone(),
                    source_id: match &package.source {
                        PackageSource::Git { url, rev, .. } => NativeSourceId::Git {
                            url: url.clone(),
                            rev: rev.clone(),
                        },
                        PackageSource::Path(_) => NativeSourceId::Path {
                            root: package_root.clone(),
                        },
                    },
                    package_root,
                    confined: !package.is_workspace_member,
                    sources,
                    include_dirs,
                    spec: spec.clone(),
                });
            }
        }
        if let Some(os) = os
            && !units.is_empty()
        {
            self.check_library_names(os, &units)?;
        }
        Ok(units)
    }

    /// Every library ends up beside the executable, so their file names must differ.
    fn check_library_names(&self, os: TargetOs, units: &[NativeBuildUnit]) -> Result<(), String> {
        let same = |a: &str, b: &str| {
            if os == TargetOs::Windows {
                a.to_lowercase() == b.to_lowercase()
            } else {
                a == b
            }
        };
        let conflict = |file: &str, a: &str, b: &str| {
            let owners = if a == b {
                format!("package '{a}' provides it twice")
            } else {
                format!("packages '{a}' and '{b}' both provide it")
            };
            format!("NATIVE_NAME_CONFLICT: library file '{file}': {owners}")
        };
        let mut built: Vec<(String, &str)> = Vec::new();
        for unit in units {
            let file = shared_library_file_name(os, &unit.spec.name);
            if let Some((_, other)) = built.iter().find(|(name, _)| same(name, &file)) {
                return Err(conflict(&file, other, &unit.package));
            }
            built.push((file, &unit.package));
        }
        for package in self.packages.iter().rev() {
            for raw in package.native.merged(Some(os)).runtime_files {
                let name = raw.rsplit(['/', '\\']).next().unwrap_or_default();
                if let Some((file, owner)) = built.iter().find(|(file, _)| same(file, name)) {
                    return Err(conflict(file, owner, &package.name));
                }
            }
        }
        Ok(())
    }
}
