//! `[native]` manifest tables (NAT-1–NAT-3, [`docs/spec/package-manifest.md`] §5): the native
//! libraries, search directories, C include directories and runtime files a package's `use c`
//! imports need, merged per target platform and gathered over the whole dependency graph.
//!
//! [`docs/spec/package-manifest.md`]: ../../../docs/spec/package-manifest.md

use std::fmt::Write as _;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::{ResolvedPackage, ResolvedWorkspace, escape_toml_str, parse_toml_string_array};

mod build;

pub(crate) use build::{BUILD_TABLE, NativeBuildDraft};
pub use build::{
    BuiltLibrary, NativeBuildSpec, NativeBuildUnit, NativeLanguage, NativeLibraryKind,
    NativeSourceId, NativeStandard, shared_library_file_name,
};

/// A platform that has its own `[native.<name>]` table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetOs {
    Windows,
    Linux,
    Macos,
}

impl TargetOs {
    pub const ALL: [TargetOs; 3] = [TargetOs::Windows, TargetOs::Linux, TargetOs::Macos];

    /// The platform `check`, `test` and `run` target.
    pub fn host() -> Option<Self> {
        if cfg!(windows) {
            Some(Self::Windows)
        } else if cfg!(target_os = "macos") {
            Some(Self::Macos)
        } else if cfg!(target_os = "linux") {
            Some(Self::Linux)
        } else {
            None
        }
    }

    /// The platform of a target triple: `x86_64-pc-windows-msvc` is Windows, a triple naming
    /// `apple`, `darwin` or `macos` is macOS, one naming `linux` is Linux; others have none.
    pub fn from_triple(triple: &str) -> Option<Self> {
        let triple = triple.to_ascii_lowercase();
        if triple.contains("windows") {
            Some(Self::Windows)
        } else if ["apple", "darwin", "macos"]
            .iter()
            .any(|s| triple.contains(s))
        {
            Some(Self::Macos)
        } else if triple.contains("linux") {
            Some(Self::Linux)
        } else {
            None
        }
    }

    pub fn table_name(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Macos => "macos",
        }
    }

    fn from_table_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|os| os.table_name() == name)
    }
}

/// One `[native]` or `[native.<platform>]` table, as written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativeTable {
    /// `None` when the table does not set `libs`; `Some(vec![])` replaces the header-implied
    /// libraries with none.
    pub libs: Option<Vec<String>>,
    pub lib_dirs: Vec<String>,
    pub include_dirs: Vec<String>,
    pub runtime_files: Vec<String>,
}

impl NativeTable {
    pub fn is_empty(&self) -> bool {
        self.libs.is_none()
            && self.lib_dirs.is_empty()
            && self.include_dirs.is_empty()
            && self.runtime_files.is_empty()
    }

    /// Applies `key = value` from a `[native]` table.
    pub(crate) fn apply(&mut self, table: &str, key: &str, value: &str) -> Result<(), String> {
        let list =
            parse_toml_string_array(value).map_err(|e| format!("[{table}] key '{key}': {e}"))?;
        match key {
            "libs" => {
                for lib in &list {
                    if lib.is_empty() || lib.contains(['/', '\\']) {
                        return Err(format!(
                            "[{table}] library name '{lib}' must be a non-empty name without path separators; put its directory in 'lib-dirs'"
                        ));
                    }
                }
                self.libs = Some(list);
            }
            "lib-dirs" => self.lib_dirs = list,
            "include-dirs" => self.include_dirs = list,
            "runtime-files" => self.runtime_files = list,
            other => {
                let hint = match other {
                    "lib_dirs" => " (did you mean 'lib-dirs'?)",
                    "include_dirs" => " (did you mean 'include-dirs'?)",
                    "runtime_files" => " (did you mean 'runtime-files'?)",
                    _ => "",
                };
                return Err(format!("unknown [{table}] key '{other}'{hint}"));
            }
        }
        Ok(())
    }

    fn write_toml(&self, out: &mut String, header: &str) {
        if self.is_empty() {
            return;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = writeln!(out, "[{header}]");
        if let Some(libs) = &self.libs {
            let _ = writeln!(out, "libs = [{}]", toml_list(libs));
        }
        for (key, items) in [
            ("lib-dirs", &self.lib_dirs),
            ("include-dirs", &self.include_dirs),
            ("runtime-files", &self.runtime_files),
        ] {
            if !items.is_empty() {
                let _ = writeln!(out, "{key} = [{}]", toml_list(items));
            }
        }
    }
}

fn toml_list(items: &[String]) -> String {
    items
        .iter()
        .map(|item| format!("\"{}\"", escape_toml_str(item)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The `[native]` table, its platform tables and the `[[native.build]]` items.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativeSpec {
    pub common: NativeTable,
    pub windows: NativeTable,
    pub linux: NativeTable,
    pub macos: NativeTable,
    /// The libraries the package builds from C sources (RFC-0029).
    pub builds: Vec<NativeBuildSpec>,
}

impl NativeSpec {
    pub fn is_empty(&self) -> bool {
        self.common.is_empty()
            && TargetOs::ALL.iter().all(|os| self.table(*os).is_empty())
            && self.builds.is_empty()
    }

    pub fn table(&self, os: TargetOs) -> &NativeTable {
        match os {
            TargetOs::Windows => &self.windows,
            TargetOs::Linux => &self.linux,
            TargetOs::Macos => &self.macos,
        }
    }

    pub(crate) fn table_mut(&mut self, os: Option<TargetOs>) -> &mut NativeTable {
        match os {
            None => &mut self.common,
            Some(TargetOs::Windows) => &mut self.windows,
            Some(TargetOs::Linux) => &mut self.linux,
            Some(TargetOs::Macos) => &mut self.macos,
        }
    }

    /// The table a `[native...]` header names: `native` or `native.<platform>`.
    pub(crate) fn section(header: &str) -> Option<Result<Option<TargetOs>, String>> {
        if header == "native" {
            return Some(Ok(None));
        }
        let platform = header.strip_prefix("native.")?.trim();
        if platform == "build" {
            return Some(Err(format!(
                "'[native.build]' is a list of items; write '{BUILD_TABLE}'"
            )));
        }
        Some(TargetOs::from_table_name(platform).map(Some).ok_or_else(|| {
            format!(
                "unknown platform table '[native.{platform}]' (expected windows, linux or macos)"
            )
        }))
    }

    /// `[native]` followed by the table of `os`, keeping the first of repeated entries.
    pub fn merged(&self, os: Option<TargetOs>) -> NativeTable {
        let platform = os.map(|os| self.table(os));
        let join = |common: &[String], specific: Option<&Vec<String>>| {
            let mut out: Vec<String> = Vec::new();
            for item in common.iter().chain(specific.into_iter().flatten()) {
                if !out.contains(item) {
                    out.push(item.clone());
                }
            }
            out
        };
        let libs = match (&self.common.libs, platform.and_then(|t| t.libs.as_ref())) {
            (None, None) => None,
            (common, specific) => Some(join(common.as_deref().unwrap_or_default(), specific)),
        };
        NativeTable {
            libs,
            lib_dirs: join(&self.common.lib_dirs, platform.map(|t| &t.lib_dirs)),
            include_dirs: join(&self.common.include_dirs, platform.map(|t| &t.include_dirs)),
            runtime_files: join(
                &self.common.runtime_files,
                platform.map(|t| &t.runtime_files),
            ),
        }
    }

    pub(crate) fn write_toml(&self, out: &mut String) {
        self.common.write_toml(out, "native");
        for os in TargetOs::ALL {
            self.table(os)
                .write_toml(out, &format!("native.{}", os.table_name()));
        }
        for build in &self.builds {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&build.to_toml_string());
        }
    }
}

/// A value of the native plan and the package that declared it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeItem<T> {
    pub value: T,
    pub package: String,
}

/// The native settings of a whole dependency graph for one target (NAT-2): each list puts
/// dependents before their dependencies and keeps the first of repeated entries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativePlan {
    pub libs: Vec<NativeItem<String>>,
    pub lib_dirs: Vec<NativeItem<PathBuf>>,
    pub include_dirs: Vec<NativeItem<PathBuf>>,
    pub runtime_files: Vec<NativeItem<PathBuf>>,
    /// Packages whose `libs` replace the libraries their `use c` headers imply.
    pub replaces_header_libs: Vec<String>,
    /// The libraries built from `[[native.build]]` items. [`ResolvedWorkspace::native_plan`]
    /// leaves this empty; the command that builds them fills it in.
    pub built: Vec<BuiltLibrary>,
}

impl NativePlan {
    pub fn is_empty(&self) -> bool {
        self.libs.is_empty()
            && self.lib_dirs.is_empty()
            && self.include_dirs.is_empty()
            && self.runtime_files.is_empty()
            && self.replaces_header_libs.is_empty()
            && self.built.is_empty()
    }

    /// Directories `run`, `test` and the JIT load native libraries from: the `lib-dirs`, then
    /// the directories of the `runtime-files`.
    pub fn runtime_dirs(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        let parents = self
            .runtime_files
            .iter()
            .filter_map(|f| f.value.parent().map(Path::to_path_buf));
        for dir in self.lib_dirs.iter().map(|d| d.value.clone()).chain(parents) {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
        dirs
    }

    /// `libs` with the package each came from, for diagnostics: `mathx (mathx-sys)`.
    pub fn describe_libs(&self) -> String {
        self.libs
            .iter()
            .map(|l| format!("{} ({})", l.value, l.package))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl ResolvedWorkspace {
    /// Gathers the `[native]` settings of every package for target `os` (`None`: only the
    /// `[native]` tables), resolving each path against its package's manifest directory.
    pub fn native_plan(&self, os: Option<TargetOs>) -> Result<NativePlan, String> {
        let mut plan = NativePlan::default();
        // `packages` lists dependencies before dependents.
        for package in self.packages.iter().rev() {
            if package.native.is_empty() {
                continue;
            }
            let table = package.native.merged(os);
            let resolve = |key: &str, raw: &str, want_dir: bool| {
                resolve_native_path(package, &format!("[native] {key}"), raw, want_dir)
            };
            if let Some(libs) = &table.libs {
                plan.replaces_header_libs.push(package.name.clone());
                for lib in libs {
                    push_item(&mut plan.libs, lib.clone(), &package.name);
                }
            }
            for raw in &table.lib_dirs {
                let path = resolve("lib-dirs", raw, true)?;
                push_item(&mut plan.lib_dirs, path, &package.name);
            }
            for raw in &table.include_dirs {
                let path = resolve("include-dirs", raw, true)?;
                push_item(&mut plan.include_dirs, path, &package.name);
            }
            for raw in &table.runtime_files {
                let path = resolve("runtime-files", raw, false)?;
                if let Some(other) = plan
                    .runtime_files
                    .iter()
                    .find(|f| f.value.file_name() == path.file_name() && f.value != path)
                {
                    if !same_contents(&other.value, &path) {
                        return Err(format!(
                            "runtime file '{}' of package '{}' ('{}') differs from the file of the same name of package '{}' ('{}')",
                            path.file_name().unwrap_or_default().to_string_lossy(),
                            package.name,
                            path.display(),
                            other.package,
                            other.value.display()
                        ));
                    }
                    continue;
                }
                push_item(&mut plan.runtime_files, path, &package.name);
            }
        }
        Ok(plan)
    }
}

impl ResolvedWorkspace {
    /// The existing `include-dirs` of every package for target `os`, dependents first, for
    /// editor tools: unlike [`ResolvedWorkspace::native_plan`] it skips invalid entries instead
    /// of failing, so one bad entry does not hide every header.
    pub fn native_include_dirs(&self, os: Option<TargetOs>) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        for package in self.packages.iter().rev() {
            let Some(dir) = package.manifest_path.parent() else {
                continue;
            };
            for raw in package.native.merged(os).include_dirs {
                let path = lexical_normalize(&dir.join(raw));
                let inside = package.is_workspace_member || path.starts_with(dir);
                if inside && path.is_dir() && !dirs.contains(&path) {
                    dirs.push(path);
                }
            }
        }
        dirs
    }
}

/// Resolves the manifest path `raw`, named by `what` in errors, against its package's directory.
/// It must exist, and a package that is not a workspace member may only name its own files.
fn resolve_native_path(
    package: &ResolvedPackage,
    what: &str,
    raw: &str,
    want_dir: bool,
) -> Result<PathBuf, String> {
    let manifest = package.manifest_path.display();
    let dir = package.root();
    let path = lexical_normalize(&dir.join(raw));
    if !package.is_workspace_member && !path.starts_with(dir) {
        return Err(format!(
            "invalid manifest '{manifest}': {what} entry '{raw}' points outside package '{}'; a dependency may only name paths inside its own directory",
            package.name
        ));
    }
    let exists = if want_dir {
        path.is_dir()
    } else {
        path.is_file()
    };
    if !exists {
        let kind = if want_dir { "directory" } else { "file" };
        return Err(format!(
            "invalid manifest '{manifest}': {what} entry '{raw}' is not an existing {kind} ('{}')",
            path.display()
        ));
    }
    Ok(path)
}

fn push_item<T: PartialEq>(items: &mut Vec<NativeItem<T>>, value: T, package: &str) {
    if !items.iter().any(|item| item.value == value) {
        items.push(NativeItem {
            value,
            package: package.to_string(),
        });
    }
}

fn same_contents(a: &Path, b: &Path) -> bool {
    matches!((fs::read(a), fs::read(b)), (Ok(a), Ok(b)) if a == b)
}

/// Resolves `.` and `..` without touching the file system, so the containment check works
/// for paths that do not exist.
pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Manifest, resolve_workspace_offline};

    fn parse_err(src: &str) -> String {
        Manifest::parse(src).expect_err("manifest should be rejected")
    }

    #[test]
    fn native_tables_parse_and_round_trip() {
        let src = "[package]\nname = \"sys\"\n\n[native]\nlibs = [\"mathx\"]\nlib-dirs = [\n    \"lib\",\n]\ninclude-dirs = [\"include\"]\n\n[native.windows]\nruntime-files = [\"bin/mathx.dll\"]\n\n[native.linux]\nlibs = []\n";
        let manifest = Manifest::parse(src).unwrap();
        assert_eq!(manifest.native.common.libs, Some(vec!["mathx".to_string()]));
        assert_eq!(manifest.native.common.lib_dirs, ["lib"]);
        assert_eq!(manifest.native.windows.runtime_files, ["bin/mathx.dll"]);
        assert_eq!(manifest.native.linux.libs, Some(Vec::new()));
        assert!(manifest.native.macos.is_empty());
        let again = Manifest::parse(&manifest.to_toml_string()).unwrap();
        assert_eq!(again.native, manifest.native);
    }

    #[test]
    fn native_errors_name_the_table_and_key() {
        let pkg = "[package]\nname = \"p\"\n";
        assert!(parse_err(&format!("{pkg}[native.bsd]\nlibs = []\n")).contains("[native.bsd]"));
        assert!(
            parse_err(&format!("{pkg}[native]\nlib_dirs = [\"lib\"]\n"))
                .contains("unknown [native] key 'lib_dirs' (did you mean 'lib-dirs'?)")
        );
        assert!(
            parse_err(&format!("{pkg}[native.windows]\nframeworks = []\n"))
                .contains("unknown [native.windows] key 'frameworks'")
        );
        assert!(parse_err(&format!("{pkg}[native]\nlibs = \"z\"\n")).contains("expected array"));
        assert!(
            parse_err(&format!("{pkg}[native]\nlibs = [\"lib/z\"]\n"))
                .contains("library name 'lib/z'")
        );
        assert!(parse_err(&format!("{pkg}[native]\nlibs = [\"\"]\n")).contains("library name ''"));
        assert!(
            parse_err("[workspace]\nmembers = []\n\n[native]\nlibs = [\"z\"]\n")
                .contains("requires a `[package]` section")
        );
    }

    #[test]
    fn platform_tables_merge_after_the_common_table_without_duplicates() {
        let manifest = Manifest::parse(
            "[package]\nname = \"p\"\n\n[native]\nlibs = [\"z\", \"m\"]\nlib-dirs = [\"lib\"]\n\n[native.windows]\nlibs = [\"zlib\", \"z\"]\nlib-dirs = [\"win\", \"lib\"]\n\n[native.macos]\nruntime-files = [\"a.dylib\"]\n",
        )
        .unwrap();
        let windows = manifest.native.merged(Some(TargetOs::Windows));
        assert_eq!(windows.libs.unwrap(), ["z", "m", "zlib"]);
        assert_eq!(windows.lib_dirs, ["lib", "win"]);
        let linux = manifest.native.merged(Some(TargetOs::Linux));
        assert_eq!(linux.libs.unwrap(), ["z", "m"]);
        assert!(linux.runtime_files.is_empty());
        assert_eq!(
            manifest.native.merged(Some(TargetOs::Macos)).runtime_files,
            ["a.dylib"]
        );
        assert_eq!(manifest.native.merged(None).lib_dirs, ["lib"]);
        // `libs` set only by a platform table.
        let only =
            Manifest::parse("[package]\nname = \"p\"\n\n[native.linux]\nlibs = [\"m\"]\n").unwrap();
        assert_eq!(only.native.merged(Some(TargetOs::Windows)).libs, None);
        assert_eq!(
            only.native.merged(Some(TargetOs::Linux)).libs.unwrap(),
            ["m"]
        );
    }

    #[test]
    fn target_triples_select_the_platform_table() {
        assert_eq!(
            TargetOs::from_triple("x86_64-pc-windows-msvc"),
            Some(TargetOs::Windows)
        );
        assert_eq!(
            TargetOs::from_triple("aarch64-apple-darwin"),
            Some(TargetOs::Macos)
        );
        assert_eq!(
            TargetOs::from_triple("riscv64gc-unknown-linux-gnu"),
            Some(TargetOs::Linux)
        );
        assert_eq!(TargetOs::from_triple("wasm32-wasip2"), None);
        assert!(TargetOs::host().is_some());
    }

    struct Tree(PathBuf);

    impl Tree {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("avocet_pkg_native_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self, rel: &str, text: &str) -> &Self {
            let path = self.0.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
            self
        }

        fn package(&self, dir: &str, name: &str, deps: &str, native: &str) -> &Self {
            self.file(
                &format!("{dir}/Avocet.toml"),
                &format!("[package]\nname = \"{name}\"\n\n[dependencies]\n{deps}\n{native}"),
            )
            .file(
                &format!("{dir}/src/lib.avo"),
                "pub fn f() -> i64 {\n    return 1\n}\n",
            )
        }

        fn plan(&self, os: Option<TargetOs>) -> Result<NativePlan, String> {
            let workspace = resolve_workspace_offline(&self.0.join("app/Avocet.toml"))?;
            workspace.native_plan(os)
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn values<T: Clone>(items: &[NativeItem<T>]) -> Vec<T> {
        items.iter().map(|i| i.value.clone()).collect()
    }

    #[test]
    fn plans_gather_transitive_settings_dependents_first() {
        let tree = Tree::new("graph");
        tree.package(
            "app",
            "app",
            "wrap = { path = \"../wrap\" }\nother = { path = \"../other\" }",
            "[native]\nlibs = [\"app_extra\", \"shared\"]\n",
        )
        .package(
            "wrap",
            "wrap",
            "sys = { path = \"../sys\" }",
            "[native]\nlibs = [\"shared\"]\n",
        )
        .package("other", "other", "", "")
        .package(
            "sys",
            "sys",
            "",
            "[native]\nlibs = [\"mathx\"]\nlib-dirs = [\"lib\"]\ninclude-dirs = [\"include\"]\n\n[native.windows]\nruntime-files = [\"bin/mathx.dll\"]\n\n[native.linux]\nlib-dirs = [\"missing\"]\n",
        )
        .file("sys/lib/.keep", "")
        .file("sys/include/mathx.h", "")
        .file("sys/bin/mathx.dll", "dll");

        let plan = tree.plan(Some(TargetOs::Windows)).unwrap();
        assert_eq!(values(&plan.libs), ["app_extra", "shared", "mathx"]);
        assert_eq!(plan.libs[1].package, "app");
        assert_eq!(plan.libs[2].package, "sys");
        assert_eq!(
            plan.describe_libs(),
            "app_extra (app), shared (app), mathx (sys)"
        );
        let sys = fs::canonicalize(tree.0.join("sys")).unwrap();
        let sys = PathBuf::from(sys.to_string_lossy().trim_start_matches(r"\\?\"));
        assert_eq!(values(&plan.lib_dirs), [sys.join("lib")]);
        assert_eq!(values(&plan.include_dirs), [sys.join("include")]);
        assert_eq!(
            values(&plan.runtime_files),
            [sys.join("bin").join("mathx.dll")]
        );
        assert_eq!(plan.runtime_dirs(), [sys.join("lib"), sys.join("bin")]);
        assert_eq!(plan.replaces_header_libs, ["app", "wrap", "sys"]);

        // Only the target's platform table is checked: Linux names a missing directory.
        let err = tree.plan(Some(TargetOs::Linux)).unwrap_err();
        assert!(
            err.contains("lib-dirs entry 'missing' is not an existing directory"),
            "{err}"
        );
        assert!(
            tree.plan(Some(TargetOs::Macos))
                .unwrap()
                .runtime_files
                .is_empty()
        );
    }

    #[test]
    fn dependencies_may_not_point_outside_their_directory() {
        let tree = Tree::new("escape");
        tree.package(
            "app",
            "app",
            "sys = { path = \"../sys\" }",
            "[native]\nlib-dirs = [\"../shared\"]\n",
        )
        .package(
            "sys",
            "sys",
            "",
            "[native]\ninclude-dirs = [\"../shared\"]\n",
        )
        .file("shared/.keep", "");
        let err = tree.plan(Some(TargetOs::Windows)).unwrap_err();
        assert!(
            err.contains("include-dirs entry '../shared' points outside package 'sys'"),
            "{err}"
        );
        // The root package (a member) may point anywhere.
        tree.package(
            "sys",
            "sys",
            "",
            "[native]\ninclude-dirs = [\"include/../include\"]\n",
        )
        .file("sys/include/.keep", "");
        let plan = tree.plan(Some(TargetOs::Windows)).unwrap();
        assert_eq!(plan.lib_dirs.len(), 1);
        assert!(plan.include_dirs[0].value.ends_with("include"));
    }

    #[test]
    fn runtime_files_of_the_same_name_must_match() {
        let tree = Tree::new("runtime");
        tree.package(
            "app",
            "app",
            "a = { path = \"../a\" }\nb = { path = \"../b\" }",
            "",
        )
        .package("a", "a", "", "[native]\nruntime-files = [\"x.dll\"]\n")
        .package("b", "b", "", "[native]\nruntime-files = [\"x.dll\"]\n")
        .file("a/x.dll", "same")
        .file("b/x.dll", "same");
        let plan = tree.plan(Some(TargetOs::Windows)).unwrap();
        assert_eq!(plan.runtime_files.len(), 1);
        tree.file("b/x.dll", "different");
        let err = tree.plan(Some(TargetOs::Windows)).unwrap_err();
        assert!(err.contains("runtime file 'x.dll' of package"), "{err}");
        assert!(err.contains("'a'") && err.contains("'b'"), "{err}");
    }

    const BUILD: &str = "[[native.build]]\nname = \"x\"\nlanguage = \"c\"\nkind = \"shared\"\nsources = [\"x.c\"]\n";

    #[test]
    fn native_build_items_parse_and_round_trip() {
        let src = "[package]\nname = \"sys\"\n\n[native]\ninclude-dirs = [\"native\"]\n\n[[native.build]]\nname = \"sys_native\"\nlanguage = \"c\"\nkind = \"shared\"\nplatforms = [\"windows\"]\nsources = [\n    \"native/a.c\", # first\n    \"native/b.c\",\n]\ninclude-dirs = [\"native/inc\"]\ndefines = [\"A\", \"B=\\\"#1\\\"\"]\nstandard = \"c17\"\nlibs = [\"user32\"]\n\n[[ native.build ]]\nname = \"sys_native\"\nlanguage = \"c\"\nkind = \"shared\"\nplatforms = [\"linux\", \"macos\"]\nsources = [\"native/a.c\"]\n\n[dependencies]\n";
        let manifest = Manifest::parse(src).unwrap();
        let [windows, unix] = &manifest.native.builds[..] else {
            panic!("{:?}", manifest.native.builds);
        };
        assert_eq!(windows.name, "sys_native");
        assert_eq!(windows.sources, ["native/a.c", "native/b.c"]);
        assert_eq!(windows.include_dirs, ["native/inc"]);
        assert_eq!(windows.defines, ["A", "B=\"#1\""]);
        assert_eq!(windows.standard, NativeStandard::C17);
        assert_eq!(windows.libs, ["user32"]);
        assert!(windows.applies_to(Some(TargetOs::Windows)) && !windows.applies_to(None));
        assert_eq!(unix.standard, NativeStandard::C11);
        assert_eq!(unix.platforms, [TargetOs::Linux, TargetOs::Macos]);
        assert!(!manifest.native.is_empty());
        let again = Manifest::parse(&manifest.to_toml_string()).unwrap();
        assert_eq!(again.native, manifest.native);
        // Spelling out a default does not change the declaration.
        let spelled = Manifest::parse(&format!(
            "[package]\nname = \"p\"\n{BUILD}standard = \"c11\"\nlibs = []\n"
        ));
        let implied = Manifest::parse(&format!("[package]\nname = \"p\"\n{BUILD}"));
        assert_eq!(
            spelled.unwrap().to_toml_string(),
            implied.unwrap().to_toml_string()
        );
    }

    #[test]
    fn cpp_items_take_both_languages_and_a_cpp_standard() {
        let cpp = BUILD.replace("\"c\"", "\"cpp\"");
        let parse = |item: &str| Manifest::parse(&format!("[package]\nname = \"p\"\n{item}"));
        // `standard` may come before `language`.
        let mixed = cpp
            .replace("[\"x.c\"]", "[\"a.c\", \"b.cpp\", \"c.cc\", \"d.cxx\"]")
            .replace("language", "standard = \"c++20\"\nlanguage");
        let manifest = parse(&mixed).unwrap();
        let spec = &manifest.native.builds[0];
        assert_eq!(spec.language, NativeLanguage::Cpp);
        assert_eq!(spec.standard, NativeStandard::Cpp20);
        let languages: Vec<_> = spec
            .sources
            .iter()
            .map(|s| NativeLanguage::of_source(s).unwrap().title())
            .collect();
        assert_eq!(languages, ["C", "C++", "C++", "C++"]);
        let again = Manifest::parse(&manifest.to_toml_string()).unwrap();
        assert_eq!(again.native, manifest.native);

        let implied = parse(&cpp).unwrap();
        assert_eq!(implied.native.builds[0].standard, NativeStandard::Cpp17);
        let spelled = parse(&format!("{cpp}standard = \"c++17\"\n")).unwrap();
        assert_eq!(implied.to_toml_string(), spelled.to_toml_string());

        for (item, expected) in [
            (
                format!("{cpp}standard = \"c17\"\n"),
                "line 3: [[native.build]] item 'x' has the standard \"c17\", which is not one of language \"cpp\"",
            ),
            (
                format!("{BUILD}standard = \"c++17\"\n"),
                "has the standard \"c++17\", which is not one of language \"c\"",
            ),
        ] {
            let err = parse_err(&format!("[package]\nname = \"p\"\n{item}"));
            assert!(err.contains(expected), "{err}");
        }
    }

    /// Locks written before RFC-0029 hold this fingerprint; it must not change for a manifest
    /// without `[[native.build]]`.
    #[test]
    fn manifests_without_native_builds_keep_their_serialization() {
        let manifest = Manifest::parse(
            "[package]\nname = \"p\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\n[native]\nlibs = [\"z\"]\n",
        )
        .unwrap();
        assert_eq!(
            manifest.to_toml_string(),
            "[package]\nname = \"p\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\n[dependencies]\n\n[native]\nlibs = [\"z\"]\n"
        );
    }

    #[test]
    fn native_build_errors_name_the_line_and_key() {
        // A comment and a blank line: errors count the lines of the file.
        let pkg = "# head\n\n[package]\nname = \"p\"\n";
        let with = |from: &str, to: &str| {
            let item = BUILD.replace(from, to);
            assert_ne!(item, BUILD);
            parse_err(&format!("{pkg}{item}"))
        };
        for (from, to, expected) in [
            (
                "name = \"x\"\n",
                "",
                "line 5: [[native.build]] is missing required key 'name'",
            ),
            (
                "language = \"c\"\n",
                "",
                "line 5: [[native.build]] is missing required key 'language'",
            ),
            ("kind = \"shared\"\n", "", "missing required key 'kind'"),
            (
                "sources = [\"x.c\"]\n",
                "",
                "missing required key 'sources'",
            ),
            (
                "\"x\"",
                "\"1x\"",
                "line 6: [[native.build]] key 'name': invalid library name '1x'",
            ),
            ("\"x\"", "\"a/b\"", "invalid library name 'a/b'"),
            ("\"x\"", "\"\"", "invalid library name ''"),
            (
                "\"c\"",
                "\"rust\"",
                "line 7: [[native.build]] key 'language': unknown value \"rust\"",
            ),
            (
                "\"shared\"",
                "\"static\"",
                "line 8: [[native.build]] key 'kind': \"static\" is not supported yet",
            ),
            ("\"shared\"", "\"dylib\"", "unknown value \"dylib\""),
            ("[\"x.c\"]", "[]", "at least one source file"),
            ("[\"x.c\"]", "[\"src/*.c\"]", "looks like a pattern"),
            (
                "[\"x.c\"]",
                "[\"x.cpp\"]",
                "line 5: [[native.build]] item 'x' has the C++ source 'x.cpp'; set language = \"cpp\"",
            ),
            (
                "[\"x.c\"]",
                "[\"dir/.c\"]",
                "'dir/.c' is not a '.c', '.cpp', '.cc' or '.cxx' file",
            ),
            ("[\"x.c\"]", "[\"x.m\"]", "'x.m' is not a"),
            ("[\"x.c\"]", "[\"x.c\", \"x.c\"]", "listed twice"),
            ("[\"x.c\"]", "\"x.c\"", "expected array"),
        ] {
            let err = with(from, to);
            assert!(err.contains(expected), "{to}: {err}");
        }
        for (line, expected) in [
            (
                "flags = [\"-O3\"]",
                "line 10: unknown [[native.build]] key 'flags'",
            ),
            ("include_dirs = [\"i\"]", "did you mean 'include-dirs'?"),
            ("include-dirs = [\"\"]", "an entry is empty"),
            ("name = \"y\"", "key 'name' is set twice"),
            ("standard = \"c99\"", "unknown value \"c99\""),
            ("defines = [\"1A\"]", "invalid macro '1A'"),
            ("defines = [\"A B\"]", "invalid macro 'A B'"),
            ("defines = [\"=1\"]", "invalid macro '=1'"),
            ("libs = [\"lib/z\"]", "library name 'lib/z'"),
            ("libs = [\"-out:z\"]", "library name '-out:z'"),
            ("libs = [\"@z\"]", "library name '@z'"),
            ("platforms = [\"bsd\"]", "unknown platform \"bsd\""),
            ("platforms = []", "the list is empty"),
            ("platforms = [\"linux\", \"linux\"]", "listed twice"),
        ] {
            let err = parse_err(&format!("{pkg}{BUILD}{line}\n"));
            assert!(err.contains(expected), "{line}: {err}");
        }
        let err = parse_err(&format!("{pkg}{BUILD}{BUILD}"));
        assert!(
            err.starts_with("line 10: more than one [[native.build]] item named 'x'"),
            "{err}"
        );
        assert!(parse_err(&format!("{pkg}[native.build]\n")).contains("write '[[native.build]]'"));
        assert!(parse_err(&format!("{pkg}[[native]]\n")).contains("unsupported section"));
        assert!(
            parse_err(&format!("[workspace]\nmembers = []\n\n{BUILD}"))
                .contains("[[native.build]] describes a package and requires a `[package]`")
        );
    }

    #[test]
    fn native_builds_select_the_platform_and_check_paths() {
        let build = |name: &str, extra: &str| {
            format!(
                "{}{extra}\n",
                BUILD.replace("\"x\"", &format!("\"{name}\""))
            )
        };
        let tree = Tree::new("builds");
        let units = |os| {
            resolve_workspace_offline(&tree.0.join("app/Avocet.toml"))
                .unwrap()
                .native_builds(os)
        };
        let app = |native: &str| {
            tree.package("app", "app", "sys = { path = \"../sys\" }", native);
        };
        let sys = |native: &str| {
            tree.package("sys", "sys", "", native);
        };
        app(&build("app_c", "platforms = [\"windows\", \"linux\"]"));
        sys(&build("sys_c", "include-dirs = [\"inc\"]"));
        tree.file("app/x.c", "").file("sys/x.c", "");
        let err = units(Some(TargetOs::Linux)).unwrap_err();
        assert!(
            err.contains(
                "[[native.build]] 'sys_c' include-dirs entry 'inc' is not an existing directory"
            ),
            "{err}"
        );
        tree.file("sys/inc/x.h", "");
        let found = units(Some(TargetOs::Linux)).unwrap();
        let names: Vec<_> = found.iter().map(|u| u.spec.name.as_str()).collect();
        assert_eq!(names, ["app_c", "sys_c"]);
        assert!(!found[0].confined && found[1].confined);
        assert_eq!(found[1].sources, [found[1].package_root.join("x.c")]);
        assert_eq!(found[1].include_dirs, [found[1].package_root.join("inc")]);
        assert_eq!(
            found[1].source_id,
            NativeSourceId::Path {
                root: found[1].package_root.clone()
            }
        );
        assert_eq!(units(Some(TargetOs::Macos)).unwrap().len(), 1);
        assert_eq!(units(None).unwrap().len(), 1);

        // A dependency may not compile a file of another directory.
        sys(&build("sys_c", "").replace("x.c", "../app/x.c"));
        let err = units(Some(TargetOs::Linux)).unwrap_err();
        assert!(err.contains("points outside package 'sys'"), "{err}");

        // File names are compared as the platform does.
        sys(&build("APP_C", ""));
        assert_eq!(units(Some(TargetOs::Linux)).unwrap().len(), 2);
        let err = units(Some(TargetOs::Windows)).unwrap_err();
        assert!(err.starts_with("NATIVE_NAME_CONFLICT"), "{err}");
        assert!(err.contains("'app'") && err.contains("'sys'"), "{err}");

        // A prebuilt runtime file of the same name conflicts too.
        app("");
        sys(&format!(
            "[native]\nruntime-files = [\"bin/libsys_c.so\"]\n\n{}",
            build("sys_c", "")
        ));
        let err = units(Some(TargetOs::Linux)).unwrap_err();
        assert!(
            err.contains("'libsys_c.so': package 'sys' provides it twice"),
            "{err}"
        );
        assert_eq!(units(Some(TargetOs::Windows)).unwrap().len(), 1);
    }

    /// NAT-0: every `toml` example of the standard is a manifest the parser accepts.
    #[test]
    fn the_manifest_standard_examples_parse() {
        for (name, doc) in [
            (
                "package-manifest.md",
                include_str!("../../../docs/spec/package-manifest.md"),
            ),
            (
                "package-manifest.ko.md",
                include_str!("../../../docs/spec/package-manifest.ko.md"),
            ),
        ] {
            let doc = doc.replace("\r\n", "\n");
            let blocks: Vec<&str> = doc
                .split("```toml\n")
                .skip(1)
                .map(|rest| rest.split("```").next().unwrap())
                .collect();
            assert!(blocks.len() >= 6, "{name}: {} examples", blocks.len());
            for block in blocks {
                Manifest::parse(block).unwrap_or_else(|e| panic!("{name}: {e}\n{block}"));
            }
        }
    }

    /// Existing manifests keep parsing as before.
    #[test]
    fn every_manifest_in_the_repository_parses() {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name();
                // Links are not followed: one that leads back to the repository never ends.
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    if !matches!(
                        name.to_str(),
                        Some("target" | ".git" | ".avocet" | "node_modules")
                    ) {
                        walk(&path, out);
                    }
                } else if name == "Avocet.toml" {
                    out.push(path);
                }
            }
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut manifests = Vec::new();
        walk(&root, &mut manifests);
        assert!(!manifests.is_empty());
        for path in manifests {
            Manifest::load(&path).unwrap();
        }
    }
}
