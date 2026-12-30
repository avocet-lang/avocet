//! Published results: `build-info.json`, checking a result before use, and publishing one.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use avocet_pkg::{BuiltLibrary, NativeBuildUnit};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{FORMAT, LibraryFiles, Stamp, short};

const INFO_FILE: &str = "build-info.json";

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

/// The contents of `build-info.json`.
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

/// What [`probe`] found under one build key.
pub(super) struct Probe {
    pub(super) hit: Option<BuiltLibrary>,
    /// Results that can never be used again.
    pub(super) damaged: Vec<PathBuf>,
}

enum State {
    Usable(BuiltLibrary),
    /// Intact, but made with headers that are not the current ones.
    OtherHeaders,
    Damaged,
}

/// Looks for a result of `key` that matches the current headers.
pub(super) fn probe(
    results: &Path,
    unit: &NativeBuildUnit,
    files: &LibraryFiles,
    key: &str,
) -> Probe {
    let mut probe = Probe {
        hit: None,
        damaged: Vec::new(),
    };
    let Ok(entries) = fs::read_dir(results) else {
        return probe;
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    dirs.sort();
    for dir in dirs {
        match inspect(&dir, unit, files, key) {
            State::Usable(library) => {
                probe.hit = Some(library);
                break;
            }
            State::OtherHeaders => {}
            State::Damaged => probe.damaged.push(dir),
        }
    }
    probe
}

fn inspect(dir: &Path, unit: &NativeBuildUnit, files: &LibraryFiles, key: &str) -> State {
    let info = fs::read(dir.join(INFO_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .and_then(|value| BuildInfo::from_json(&value));
    let Some(info) = info else {
        return State::Damaged;
    };
    let complete = files.roles().all(|(role, file)| {
        info.artifacts
            .iter()
            .any(|a| a.role == role && a.file == file)
    });
    if info.build_key != key || !complete || info.artifacts.len() != files.roles().count() {
        return State::Damaged;
    }
    let current = info.package_headers.iter().all(|(path, digest)| {
        file_digest(&unit.package_root.join(path)).is_ok_and(|now| now == *digest)
    }) && info
        .system_headers
        .iter()
        .all(|(path, stamp)| Stamp::of(Path::new(path)).is_ok_and(|now| now == *stamp));
    if !current {
        return State::OtherHeaders;
    }
    let intact = info
        .artifacts
        .iter()
        .all(|a| file_digest(&dir.join(&a.file)).is_ok_and(|now| now == a.digest));
    if intact {
        State::Usable(info.library(dir, files))
    } else {
        State::Damaged
    }
}

/// Moves a damaged result out of the way, so that a new one can take its name.
pub(super) fn set_aside(native_dir: &Path, damaged: &Path) -> Result<(), String> {
    let staging = Staging::create(native_dir)?;
    rename_dir(damaged, &staging.dir.join("damaged")).map_err(|e| {
        format!(
            "the native library in '{}' is damaged and cannot be replaced: {e}; close the programs that use it, delete that directory and run the command again",
            damaged.display()
        )
    })
}

/// A private directory for one build, removed when the build ends. A killed process leaves it
/// behind; nothing reads it again.
pub(super) struct Staging {
    dir: PathBuf,
    /// The working directory of the tools.
    pub(super) work: PathBuf,
    /// Becomes the result. It is not the working directory because Windows does not rename a
    /// directory while a helper process that a tool started still runs in it.
    pub(super) out: PathBuf,
}

impl Staging {
    pub(super) fn create(native_dir: &Path) -> Result<Self, String> {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let parent = native_dir.join("staging");
        let create = || -> io::Result<Self> {
            fs::create_dir_all(&parent)?;
            loop {
                let seq = SEQ.fetch_add(1, Ordering::Relaxed);
                let dir = parent.join(format!("{}-{seq}", std::process::id()));
                match fs::create_dir(&dir) {
                    // Left by a killed process that had the same ID.
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    other => other?,
                }
                let staging = Self {
                    work: dir.join("work"),
                    out: dir.join("out"),
                    dir,
                };
                fs::create_dir(&staging.work)?;
                fs::create_dir(&staging.out)?;
                return Ok(staging);
            }
        };
        create().map_err(|e| {
            format!(
                "cannot create a native build directory in '{}': {e}",
                parent.display()
            )
        })
    }

    /// Writes `info` and gives the finished directory its final name in one step.
    pub(super) fn publish(
        &self,
        native_dir: &Path,
        results: &Path,
        info: &BuildInfo,
        unit: &NativeBuildUnit,
        files: &LibraryFiles,
    ) -> Result<PathBuf, String> {
        let target = results.join(short(&info.result_key()));
        // The headers may have returned to a state that already has a result.
        if target.exists() {
            if let State::Usable(_) = inspect(&target, unit, files, &info.build_key) {
                return Ok(target);
            }
            set_aside(native_dir, &target)?;
        }
        let publish = || -> io::Result<()> {
            let path = self.out.join(INFO_FILE);
            let text = serde_json::to_string_pretty(&info.to_json())?;
            fs::write(&path, text + "\n")?;
            sync_file(&path)?;
            fs::create_dir_all(results)?;
            rename_dir(&self.out, &target)?;
            sync_dir(results)
        };
        publish().map_err(|e| {
            format!(
                "cannot save the native library in '{}': {e}",
                target.display()
            )
        })?;
        Ok(target)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Renames a directory. On Windows a virus scanner may hold a new file open for a moment.
fn rename_dir(from: &Path, to: &Path) -> io::Result<()> {
    let started = Instant::now();
    loop {
        match fs::rename(from, to) {
            Err(e)
                if cfg!(windows)
                    && e.kind() == io::ErrorKind::PermissionDenied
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
