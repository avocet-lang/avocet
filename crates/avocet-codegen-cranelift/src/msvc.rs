//! Finds the MSVC tools and the Windows SDK from any shell (DESIGN-TOOL-006).
//!
//! A developer command prompt is used as it is. Otherwise `vswhere` names the newest Visual
//! Studio with C++ tools and the registry names the SDK. No batch file is run, and `PATH` is not
//! searched: Git Bash, for one, puts another `link.exe` there.

use std::cmp::Ordering;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// Visual Studio 2019 16.8, the first with `/std:c11`.
const MIN_TOOLS_VERSION: [u64; 2] = [14, 28];
const WORKLOAD: &str = "install the \"Desktop development with C++\" workload of Visual Studio 2019 16.8 or newer, or of its Build Tools";
/// `VSCMD_ARG_TGT_ARCH` and the directory names of the host architecture.
const ARCH: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x64"
};
const HOST_DIR: &str = if cfg!(target_arch = "aarch64") {
    "Hostarm64"
} else {
    "Hostx64"
};
const TOOLS_COMPONENT: &str = if cfg!(target_arch = "aarch64") {
    "Microsoft.VisualStudio.Component.VC.Tools.ARM64"
} else {
    "Microsoft.VisualStudio.Component.VC.Tools.x86.x64"
};
/// One file of each SDK part a C build needs. An SDK without one of them is skipped.
const SDK_HEADERS: [(&str, &str); 3] = [
    ("ucrt", "stdio.h"),
    ("shared", "windef.h"),
    ("um", "Windows.h"),
];
const SDK_LIBS: [(&str, &str); 2] = [("ucrt", "ucrt.lib"), ("um", "kernel32.Lib")];

/// One version of the MSVC tools: `VC\Tools\MSVC\<version>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MsvcTools {
    pub dir: PathBuf,
    pub version: String,
}

impl MsvcTools {
    fn new(dir: PathBuf) -> Self {
        let version = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self { dir, version }
    }

    /// Whether the version is `least` or newer. One that is not a number is not.
    pub fn is_at_least(&self, least: &[u64]) -> bool {
        parse_version(&self.version).is_some_and(|v| compare_versions(&v, least).is_ge())
    }

    /// The path of a tool that runs on the host and targets it.
    pub fn tool(&self, exe: &str) -> PathBuf {
        self.dir.join("bin").join(HOST_DIR).join(ARCH).join(exe)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsSdk {
    pub root: PathBuf,
    pub version: String,
}

/// What compiling and linking a C library needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MsvcToolchain {
    pub tools: MsvcTools,
    /// `None` in a developer command prompt, whose `INCLUDE` and `LIB` already name the SDK.
    pub sdk: Option<WindowsSdk>,
    /// `INCLUDE` and `LIB` for the tools.
    pub include: OsString,
    pub lib: OsString,
}

impl MsvcToolchain {
    pub fn compiler(&self) -> PathBuf {
        self.tools.tool("cl.exe")
    }

    pub fn linker(&self) -> PathBuf {
        self.tools.tool("link.exe")
    }
}

/// Where the tools are looked up, so tests can describe a machine.
trait Machine {
    fn env(&self, name: &str) -> Option<OsString>;
    /// The newest Visual Studio with C++ tools; an error says where it was looked for.
    fn visual_studio(&self) -> Result<PathBuf, String>;
    /// The `KitsRoot10` directories of the registry.
    fn kits_roots(&self) -> Vec<PathBuf>;
}

struct ThisMachine;

impl Machine for ThisMachine {
    fn env(&self, name: &str) -> Option<OsString> {
        std::env::var_os(name).filter(|value| !value.is_empty())
    }

    fn visual_studio(&self) -> Result<PathBuf, String> {
        static FOUND: OnceLock<Result<PathBuf, String>> = OnceLock::new();
        FOUND.get_or_init(|| query_vswhere(self)).clone()
    }

    fn kits_roots(&self) -> Vec<PathBuf> {
        registry_kits_roots()
    }
}

/// The MSVC compiler, linker, headers and libraries for the host architecture. The error names
/// what is missing, where it was looked for, and what to install.
pub fn find_msvc_toolchain() -> Result<MsvcToolchain, String> {
    find_toolchain(&ThisMachine)
}

/// `lib.exe` of the tools a C build would use.
pub(crate) fn find_msvc_lib_exe() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    find_lib_exe(&ThisMachine)
}

fn find_lib_exe(machine: &impl Machine) -> Option<PathBuf> {
    let developer = machine
        .env("VCToolsInstallDir")
        .map(|dir| MsvcTools::new(PathBuf::from(dir)).tool("lib.exe"))
        .filter(|lib| lib.is_file());
    developer.or_else(|| {
        let lib = installed_tools(machine).ok()?.tool("lib.exe");
        lib.is_file().then_some(lib)
    })
}

fn find_toolchain(machine: &impl Machine) -> Result<MsvcToolchain, String> {
    if let (Some(dir), Some(include), Some(lib)) = (
        machine.env("VCToolsInstallDir"),
        machine.env("INCLUDE"),
        machine.env("LIB"),
    ) {
        if let Some(arch) = machine.env("VSCMD_ARG_TGT_ARCH")
            && !arch.eq_ignore_ascii_case(ARCH)
        {
            return Err(format!(
                "this developer command prompt targets {}, but the host is {ARCH}; open the {ARCH} prompt or use a normal shell",
                arch.to_string_lossy()
            ));
        }
        let tools = MsvcTools::new(PathBuf::from(dir));
        check_tools(&tools)?;
        return Ok(MsvcToolchain {
            tools,
            sdk: None,
            include,
            lib,
        });
    }
    let tools = installed_tools(machine)?;
    check_tools(&tools)?;
    let sdk = find_sdk(&machine.kits_roots())?;
    let sdk_dir = |kind: &str, part: &str| sdk.root.join(kind).join(&sdk.version).join(part);
    let include = std::iter::once(tools.dir.join("include"))
        .chain(SDK_HEADERS.iter().map(|(part, _)| sdk_dir("Include", part)));
    let lib = std::iter::once(tools.dir.join("lib").join(ARCH)).chain(
        SDK_LIBS
            .iter()
            .map(|(part, _)| sdk_dir("Lib", part).join(ARCH)),
    );
    let join = |paths: Vec<PathBuf>| {
        std::env::join_paths(paths).map_err(|e| format!("cannot use the tools' directories: {e}"))
    };
    Ok(MsvcToolchain {
        include: join(include.collect())?,
        lib: join(lib.collect())?,
        tools,
        sdk: Some(sdk),
    })
}

/// The default MSVC version of the newest Visual Studio.
fn installed_tools(machine: &impl Machine) -> Result<MsvcTools, String> {
    let vc = machine.visual_studio()?.join("VC");
    let default = vc
        .join("Auxiliary")
        .join("Build")
        .join("Microsoft.VCToolsVersion.default.txt");
    let version = fs::read_to_string(&default).map_err(|e| {
        format!(
            "cannot read the default MSVC version from '{}': {e}; {WORKLOAD}",
            default.display()
        )
    })?;
    Ok(MsvcTools::new(
        vc.join("Tools").join("MSVC").join(version.trim()),
    ))
}

fn check_tools(tools: &MsvcTools) -> Result<(), String> {
    for exe in ["cl.exe", "link.exe"] {
        let path = tools.tool(exe);
        if !path.is_file() {
            return Err(format!("'{}' does not exist; {WORKLOAD}", path.display()));
        }
    }
    if !tools.is_at_least(&MIN_TOOLS_VERSION) {
        return Err(format!(
            "MSVC {} at '{}' is too old, 14.28 or newer is required; {WORKLOAD}",
            tools.version,
            tools.dir.display()
        ));
    }
    Ok(())
}

/// The highest SDK version that has every part.
fn find_sdk(roots: &[PathBuf]) -> Result<WindowsSdk, String> {
    let mut found: Vec<(Vec<u64>, WindowsSdk)> = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(root.join("Include")) else {
            continue;
        };
        for entry in entries.flatten() {
            let version = entry.file_name().to_string_lossy().into_owned();
            if let Some(number) = parse_version(&version) {
                let root = root.clone();
                found.push((number, WindowsSdk { root, version }));
            }
        }
    }
    found.sort_by(|a, b| compare_versions(&b.0, &a.0));
    let mut skipped = Vec::new();
    for (_, sdk) in found {
        match missing_sdk_file(&sdk) {
            None => return Ok(sdk),
            Some(file) => skipped.push(format!("{} has no '{}'", sdk.version, file.display())),
        }
    }
    let looked = if roots.is_empty() {
        "the registry has no 'Windows Kits\\Installed Roots\\KitsRoot10' value".to_string()
    } else {
        let roots: Vec<String> = roots.iter().map(|r| format!("'{}'", r.display())).collect();
        format!("looked in {}", roots.join(", "))
    };
    let skipped: String = skipped.iter().map(|s| format!("; {s}")).collect();
    Err(format!(
        "no complete Windows 10 or 11 SDK: {looked}{skipped}; {WORKLOAD}"
    ))
}

fn missing_sdk_file(sdk: &WindowsSdk) -> Option<PathBuf> {
    let part = |kind: &str, part: &str| sdk.root.join(kind).join(&sdk.version).join(part);
    let headers = SDK_HEADERS
        .iter()
        .map(|(dir, file)| part("Include", dir).join(file));
    let libs = SDK_LIBS
        .iter()
        .map(|(dir, file)| part("Lib", dir).join(ARCH).join(file));
    headers.chain(libs).find(|file| !file.is_file())
}

/// `10.0.26100.0` as numbers, so `10.0.9000.0` is older than `10.0.10240.0`.
fn parse_version(text: &str) -> Option<Vec<u64>> {
    text.split('.').map(|part| part.parse().ok()).collect()
}

fn compare_versions(a: &[u64], b: &[u64]) -> Ordering {
    let at = |v: &[u64], i: usize| v.get(i).copied().unwrap_or(0);
    (0..a.len().max(b.len()))
        .map(|i| at(a, i).cmp(&at(b, i)))
        .find(|order| order.is_ne())
        .unwrap_or(Ordering::Equal)
}

/// Asks the Visual Studio installer. Build Tools count, preview releases do not.
fn query_vswhere(machine: &impl Machine) -> Result<PathBuf, String> {
    let mut looked = Vec::new();
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        let Some(root) = machine.env(var) else {
            continue;
        };
        let vswhere = Path::new(&root)
            .join("Microsoft Visual Studio")
            .join("Installer")
            .join("vswhere.exe");
        if !vswhere.is_file() {
            looked.push(format!("'{}'", vswhere.display()));
            continue;
        }
        let output = Command::new(&vswhere)
            .args(["-latest", "-products", "*", "-requires", TOOLS_COMPONENT])
            .args(["-property", "installationPath", "-utf8"])
            .output()
            .map_err(|e| format!("cannot run '{}': {e}", vswhere.display()))?;
        let text = String::from_utf8_lossy(&output.stdout);
        return match text.lines().map(str::trim).find(|line| !line.is_empty()) {
            Some(path) => Ok(PathBuf::from(path)),
            None => Err(format!(
                "'{}' found no Visual Studio with the C++ tools for {ARCH} ({TOOLS_COMPONENT}); {WORKLOAD}",
                vswhere.display()
            )),
        };
    }
    Err(format!(
        "Visual Studio is not installed (looked for {}); {WORKLOAD}",
        if looked.is_empty() {
            "vswhere.exe in 'ProgramFiles(x86)'".to_string()
        } else {
            looked.join(", ")
        }
    ))
}

/// Reads `KitsRoot10` from the 32-bit view of the registry, where the SDK installer writes it,
/// then from the 64-bit view.
#[cfg(windows)]
#[allow(unsafe_code)]
fn registry_kits_roots() -> Vec<PathBuf> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStringExt;

    const HKEY_LOCAL_MACHINE: isize = 0x8000_0002_u32 as i32 as isize;
    const RRF_RT_REG_SZ: u32 = 0x2;
    const RRF_SUBKEY_WOW6464KEY: u32 = 0x0001_0000;
    const RRF_SUBKEY_WOW6432KEY: u32 = 0x0002_0000;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            key: isize,
            subkey: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            size: *mut u32,
        ) -> i32;
    }

    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
    let subkey = wide("SOFTWARE\\Microsoft\\Windows Kits\\Installed Roots");
    let value = wide("KitsRoot10");
    let mut roots = Vec::new();
    for view in [RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY] {
        let mut data = [0u16; 1024];
        let mut size = size_of_val(&data) as u32;
        // SAFETY: both names end with a NUL, and `size` is the length of `data` in bytes, which
        // the call does not exceed. It returns a NUL-terminated string.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ | view,
                std::ptr::null_mut(),
                data.as_mut_ptr().cast(),
                &raw mut size,
            )
        };
        if status != 0 {
            continue;
        }
        let len = data.iter().position(|c| *c == 0).unwrap_or(data.len());
        let root = PathBuf::from(OsString::from_wide(&data[..len]));
        if len > 0 && !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

#[cfg(not(windows))]
fn registry_kits_roots() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Fake {
        dir: PathBuf,
        env: HashMap<&'static str, OsString>,
        studio: Option<PathBuf>,
    }

    impl Fake {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("avocet_msvc_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self {
                dir,
                env: HashMap::new(),
                studio: None,
            }
        }

        fn file(&self, path: &Path, text: &str) {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        /// Installs the tools of `version` in Visual Studio `studio`.
        fn tools(&self, studio: &str, version: &str) -> MsvcTools {
            let dir = self.dir.join(studio).join("VC/Tools/MSVC").join(version);
            let tools = MsvcTools::new(dir);
            for exe in ["cl.exe", "link.exe", "lib.exe"] {
                self.file(&tools.tool(exe), "");
            }
            tools
        }

        /// Makes `studio` the newest Visual Studio, with `version` as its default tools.
        fn newest(&mut self, studio: &str, version: &str) {
            let studio = self.dir.join(studio);
            self.file(
                &studio.join("VC/Auxiliary/Build/Microsoft.VCToolsVersion.default.txt"),
                &format!("{version}\r\n"),
            );
            self.studio = Some(studio);
        }

        fn sdk(&self, version: &str) -> WindowsSdk {
            let sdk = WindowsSdk {
                root: self.dir.join("kits"),
                version: version.to_string(),
            };
            while let Some(file) = missing_sdk_file(&sdk) {
                self.file(&file, "");
            }
            sdk
        }
    }

    impl Machine for Fake {
        fn env(&self, name: &str) -> Option<OsString> {
            self.env.get(name).cloned()
        }

        fn visual_studio(&self) -> Result<PathBuf, String> {
            self.studio.clone().ok_or_else(|| "no studio".to_string())
        }

        fn kits_roots(&self) -> Vec<PathBuf> {
            vec![self.dir.join("kits")]
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn a_normal_shell_uses_the_default_tools_and_the_highest_complete_sdk() {
        let mut machine = Fake::new("installed");
        // The default version wins over a higher one that is also installed.
        machine.tools("vs", "14.51.1");
        let tools = machine.tools("vs", "14.44.35207");
        machine.newest("vs", "14.44.35207");
        machine.sdk("10.0.9000.0");
        let complete = machine.sdk("10.0.22621.0");
        // The highest SDK has only the C runtime, as some installers leave it.
        machine.file(
            &machine.dir.join("kits/Include/10.0.26100.0/ucrt/stdio.h"),
            "",
        );
        // Part of a developer environment does not count and is not mixed in.
        machine.env.insert("INCLUDE", "C:\\elsewhere".into());
        let found = find_toolchain(&machine).unwrap();
        assert_eq!(found.tools, tools);
        assert_eq!(found.sdk, Some(complete));
        let include: Vec<PathBuf> = std::env::split_paths(&found.include).collect();
        assert_eq!(include.len(), 4);
        assert_eq!(include[0], tools.dir.join("include"));
        assert!(include[1].ends_with("Include/10.0.22621.0/ucrt"));
        let lib: Vec<PathBuf> = std::env::split_paths(&found.lib).collect();
        assert_eq!(lib[0], tools.dir.join("lib").join(ARCH));
        assert!(lib[2].ends_with(Path::new("Lib/10.0.22621.0/um").join(ARCH)));
        assert_eq!(find_lib_exe(&machine), Some(tools.tool("lib.exe")));
    }

    #[test]
    fn a_developer_prompt_is_used_as_it_is() {
        let mut machine = Fake::new("developer");
        let tools = machine.tools("prompt", "14.40.1");
        machine.tools("vs", "14.44.1");
        machine.newest("vs", "14.44.1");
        machine
            .env
            .insert("VCToolsInstallDir", tools.dir.clone().into());
        machine.env.insert("INCLUDE", "i".into());
        machine.env.insert("LIB", "l".into());
        machine.env.insert("VSCMD_ARG_TGT_ARCH", ARCH.into());
        let found = find_toolchain(&machine).unwrap();
        assert_eq!((&found.tools, &found.sdk), (&tools, &None));
        assert_eq!((found.include, found.lib), ("i".into(), "l".into()));
        assert_eq!(find_lib_exe(&machine), Some(tools.tool("lib.exe")));

        machine.env.insert("VSCMD_ARG_TGT_ARCH", "x86".into());
        let err = find_toolchain(&machine).unwrap_err();
        assert!(err.contains("targets x86"), "{err}");
    }

    #[test]
    fn missing_and_old_tools_are_reported_with_what_to_install() {
        let mut machine = Fake::new("missing");
        assert_eq!(find_toolchain(&machine).unwrap_err(), "no studio");
        assert_eq!(find_lib_exe(&machine), None);

        machine.tools("vs", "14.16.27023");
        machine.newest("vs", "14.16.27023");
        let err = find_toolchain(&machine).unwrap_err();
        assert!(
            err.contains("14.16.27023") && err.contains("too old"),
            "{err}"
        );
        // Archiving a library has no minimum version.
        assert!(find_lib_exe(&machine).is_some());

        machine.newest("vs", "14.44.1");
        let err = find_toolchain(&machine).unwrap_err();
        assert!(err.contains("cl.exe' does not exist"), "{err}");
        assert!(err.contains("Desktop development with C++"), "{err}");

        machine.tools("vs", "14.44.1");
        machine.file(&machine.dir.join("kits/Include/10.0.1.0/ucrt/stdio.h"), "");
        let err = find_toolchain(&machine).unwrap_err();
        assert!(err.contains("no complete Windows 10 or 11 SDK"), "{err}");
        assert!(
            err.contains("10.0.1.0 has no") && err.contains("windef.h"),
            "{err}"
        );
    }

    #[test]
    fn versions_compare_as_numbers() {
        let compare = |a: &str, b: &str| {
            compare_versions(&parse_version(a).unwrap(), &parse_version(b).unwrap())
        };
        assert!(compare("10.0.9000.0", "10.0.10240.0").is_lt());
        assert!(compare("14.28", "14.28.0").is_eq());
        assert!(compare("14.3", "14.28").is_lt());
        // 16.10 and 16.11 differ only in the last number; the latter has `/std:c++20`.
        let tools = |version: &str| MsvcTools::new(PathBuf::from(version));
        assert!(!tools("14.29.30037").is_at_least(&[14, 29, 30133]));
        assert!(tools("14.29.30133").is_at_least(&[14, 29, 30133]));
        assert!(!tools("preview").is_at_least(&[14]));
        assert_eq!(parse_version("wdf"), None);
    }
}
