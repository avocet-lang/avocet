//! Published libraries: the record beside each one, checking a library before use, and replacing
//! it. The caller holds the lock of the library's directory: a shared one to check and use the
//! library, the exclusive one to replace it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use avocet_pkg::{BuiltLibrary, NativeBuildUnit};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{FORMAT, LibraryFiles, Stamp, fault};

/// SHA-256 over fields that are each preceded by their length, so that no two different lists of
/// fields hash the same bytes.
pub(super) struct Fields(Sha256);

impl Fields {
    pub(super) fn new(domain: &str) -> Self {
        let mut fields = Self(Sha256::new());
        fields.add(domain).add(FORMAT.to_string());
        fields
    }

    pub(super) fn add(&mut self, field: impl AsRef<[u8]>) -> &mut Self {
        let bytes = field.as_ref();
        self.count(bytes.len());
        self.0.update(bytes);
        self
    }

    pub(super) fn path(&mut self, path: &Path) -> &mut Self {
        self.add(path.as_os_str().as_encoded_bytes())
    }

    /// The length of the list that follows.
    pub(super) fn count(&mut self, count: usize) -> &mut Self {
        self.0.update((count as u64).to_be_bytes());
        self
    }

    pub(super) fn finish(self) -> String {
        hex(self.0)
    }
}

fn hex(hasher: Sha256) -> String {
    let mut out = String::with_capacity(64);
    for byte in hasher.finalize() {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub(super) fn file_digest(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hex(hasher));
        }
        hasher.update(&buffer[..read]);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    Runtime,
    Import,
    Symbols,
}

impl Role {
    fn name(self) -> &'static str {
        match self {
            Self::Runtime => "runtime",
            Self::Import => "import",
            Self::Symbols => "symbols",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        [Self::Runtime, Self::Import, Self::Symbols]
            .into_iter()
            .find(|role| role.name() == name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Artifact {
    pub(super) role: Role,
    pub(super) file: String,
    pub(super) digest: String,
}

/// The contents of `<library>.build-info.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BuildInfo {
    pub(super) build_key: String,
    pub(super) package: String,
    pub(super) name: String,
    pub(super) source: String,
    /// The compiler and the linker, for people reading the file.
    pub(super) tools: Vec<String>,
    /// Headers of the package by path, relative to it when they are inside, with their digests.
    pub(super) package_headers: BTreeMap<String, String>,
    pub(super) system_headers: BTreeMap<String, Stamp>,
    pub(super) artifacts: Vec<Artifact>,
}

impl BuildInfo {
    fn result_key(&self) -> String {
        let mut hash = Fields::new("AVOCET-NATIVE-RESULT");
        hash.add(&self.build_key).count(self.package_headers.len());
        for (path, digest) in &self.package_headers {
            hash.add(path).add(digest);
        }
        hash.count(self.system_headers.len());
        for (path, stamp) in &self.system_headers {
            hash.add(path)
                .add(stamp.len.to_string())
                .add(&stamp.modified);
        }
        hash.finish()
    }

    pub(super) fn library(&self, dir: &Path, files: &LibraryFiles) -> BuiltLibrary {
        let mut hash = Fields::new("AVOCET-NATIVE-LIBRARY");
        for artifact in &self.artifacts {
            hash.add(artifact.role.name())
                .add(&artifact.file)
                .add(&artifact.digest);
        }
        BuiltLibrary {
            package: self.package.clone(),
            name: self.name.clone(),
            link_path: dir.join(files.link()),
            runtime_path: dir.join(&files.runtime),
            result_key: self.result_key(),
            digest: hash.finish(),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "format": FORMAT,
            "build_key": self.build_key,
            "result_key": self.result_key(),
            "package": self.package,
            "name": self.name,
            "source": self.source,
            "tools": self.tools,
            "package_headers": self.package_headers,
            "system_headers": self.system_headers.iter().map(|(path, stamp)| {
                json!({ "path": path, "len": stamp.len, "modified": stamp.modified })
            }).collect::<Vec<_>>(),
            "artifacts": self.artifacts.iter().map(|a| {
                json!({ "role": a.role.name(), "file": a.file, "sha256": a.digest })
            }).collect::<Vec<_>>(),
        })
    }

    /// `None` when the file is of another format, incomplete or inconsistent.
    fn from_json(value: &Value) -> Option<Self> {
        if value["format"].as_u64() != Some(FORMAT) {
            return None;
        }
        let text = |value: &Value| value.as_str().map(str::to_string);
        let info = Self {
            build_key: text(&value["build_key"])?,
            package: text(&value["package"])?,
            name: text(&value["name"])?,
            source: text(&value["source"])?,
            tools: value["tools"]
                .as_array()?
                .iter()
                .map(text)
                .collect::<Option<_>>()?,
            package_headers: value["package_headers"]
                .as_object()?
                .iter()
                .map(|(path, digest)| Some((path.clone(), text(digest)?)))
                .collect::<Option<_>>()?,
            system_headers: value["system_headers"]
                .as_array()?
                .iter()
                .map(|h| {
                    let stamp = Stamp {
                        len: h["len"].as_u64()?,
                        modified: text(&h["modified"])?,
                    };
                    Some((text(&h["path"])?, stamp))
                })
                .collect::<Option<_>>()?,
            artifacts: value["artifacts"]
                .as_array()?
                .iter()
                .map(|a| {
                    Some(Artifact {
                        role: Role::from_name(a["role"].as_str()?)?,
                        file: text(&a["file"])?,
                        digest: text(&a["sha256"])?,
                    })
                })
                .collect::<Option<_>>()?,
        };
        (value["result_key"].as_str() == Some(info.result_key().as_str())).then_some(info)
    }
}

/// The library in `dir`, if it was made for `key` with the current headers and is intact.
pub(super) fn probe(
    dir: &Path,
    unit: &NativeBuildUnit,
    files: &LibraryFiles,
    key: &str,
) -> Option<BuiltLibrary> {
    let bytes = fs::read(dir.join(&files.info)).ok()?;
    let info = BuildInfo::from_json(&serde_json::from_slice(&bytes).ok()?)?;
    let complete = info.artifacts.len() == files.roles().count()
        && files.roles().all(|(role, file)| {
            info.artifacts
                .iter()
                .any(|a| a.role == role && a.file == file)
        });
    let current = |path: &Path, digest: &str| file_digest(path).is_ok_and(|now| now == digest);
    let usable = info.build_key == key
        && complete
        && info
            .package_headers
            .iter()
            .all(|(path, digest)| current(&unit.package_root.join(path), digest))
        && info
            .system_headers
            .iter()
            .all(|(path, stamp)| Stamp::of(Path::new(path)).is_ok_and(|now| now == *stamp))
        && info
            .artifacts
            .iter()
            .all(|a| current(&dir.join(&a.file), &a.digest));
    usable.then(|| info.library(dir, files))
}

/// A directory for one build, removed when the build ends.
pub(super) struct Staging {
    dir: PathBuf,
    /// The working directory of the tools.
    pub(super) work: PathBuf,
    /// Where the files of the previous library go.
    old: PathBuf,
}

impl Staging {
    /// Creates a directory in `parent`, which only the holder of the exclusive lock uses. What
    /// earlier builds left there is removed first: a killed process leaves its directory, and
    /// Windows keeps a replaced library until the programs that loaded it end.
    pub(super) fn create(parent: &Path) -> Result<Self, String> {
        let create = || -> io::Result<Self> {
            fs::create_dir_all(parent)?;
            for left in fs::read_dir(parent)? {
                let _ = fs::remove_dir_all(left?.path());
            }
            let mut number = 1;
            let dir = loop {
                let dir = parent.join(number.to_string());
                match fs::create_dir(&dir) {
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => number += 1,
                    other => break other.map(|()| dir)?,
                }
            };
            let staging = Self {
                work: dir.join("work"),
                old: dir.join("old"),
                dir,
            };
            fs::create_dir(&staging.work)?;
            fs::create_dir(&staging.old)?;
            Ok(staging)
        };
        create().map_err(|e| {
            format!(
                "cannot create a native build directory in '{}': {e}",
                parent.display()
            )
        })
    }

    /// Replaces the library in `dir` with the one in the working directory. The record is taken
    /// away first and written last, so that a library whose replacement was cut short has none.
    /// The old files are moved, not overwritten: a program that loaded them keeps them.
    pub(super) fn publish(
        &self,
        dir: &Path,
        info: &BuildInfo,
        files: &LibraryFiles,
    ) -> Result<(), String> {
        let names = || files.roles().map(|(_, file)| file);
        let publish = || -> io::Result<()> {
            let record = self.work.join(&files.info);
            let text = serde_json::to_string_pretty(&info.to_json())?;
            fs::write(&record, text + "\n")?;
            sync_file(&record)?;
            fs::create_dir_all(dir)?;
            for name in [files.info.as_str()].into_iter().chain(names()) {
                match rename(&dir.join(name), &self.old.join(name)) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    other => other?,
                }
            }
            for name in names() {
                fault("replace");
                rename(&self.work.join(name), &dir.join(name))?;
            }
            rename(&record, &dir.join(&files.info))?;
            sync_dir(dir)
        };
        publish().map_err(|e| {
            format!(
                "cannot save the native library in '{}': {e}; close the programs that use its files and run the command again",
                dir.display()
            )
        })
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Renames a file. On Windows a virus scanner may hold a new file open for a moment.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    let started = Instant::now();
    loop {
        match fs::rename(from, to) {
            Err(e)
                if cfg!(windows)
                    && (e.kind() == io::ErrorKind::PermissionDenied
                        || e.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
                    && started.elapsed() < Duration::from_secs(2) =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => return other,
        }
    }
}

pub(super) fn sync_file(path: &Path) -> io::Result<()> {
    fs::OpenOptions::new().write(true).open(path)?.sync_all()
}

/// Makes a rename in `dir` durable. Windows has no equivalent for a directory.
fn sync_dir(dir: &Path) -> io::Result<()> {
    if cfg!(unix) {
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}
