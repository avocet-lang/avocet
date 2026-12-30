//! The headers a compilation read: dependency files, and which headers a package may include.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use avocet_pkg::{NativeBuildUnit, lexical_normalize};

use super::{Stamp, cache, failed};

/// The headers of one build by path, as `build-info.json` records them.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct UsedHeaders {
    pub(super) package: BTreeMap<String, String>,
    pub(super) system: BTreeMap<String, Stamp>,
}

/// Lists the files below `dir`, relative to it. Build outputs and version control are left out.
pub(super) fn list_files(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    // The real paths of the directories being listed: a link may lead back to one of them.
    fn walk(
        dir: &Path,
        below: &Path,
        open: &mut Vec<PathBuf>,
        out: &mut Vec<PathBuf>,
    ) -> io::Result<()> {
        let real = fs::canonicalize(dir)?;
        if open.contains(&real) {
            return Ok(());
        }
        open.push(real);
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() || (kind.is_symlink() && path.is_dir()) {
                if name != ".git" && name != ".avocet" && name != "target" {
                    walk(&path, &below.join(&name), open, out)?;
                }
            } else {
                out.push(below.join(&name));
            }
        }
        open.pop();
        Ok(())
    }
    walk(dir, Path::new(""), &mut Vec::new(), out)
}

/// A form of `path` that is equal for two spellings of one Windows path.
pub(super) fn path_id(path: &Path) -> OsString {
    if cfg!(windows) {
        let text = path.to_string_lossy().replace('/', "\\");
        text.to_lowercase().into()
    } else {
        path.as_os_str().to_os_string()
    }
}

/// `fs::canonicalize` without the `\\?\` prefix that C compilers do not write.
pub(super) fn real_path(path: &Path) -> io::Result<PathBuf> {
    let real = fs::canonicalize(path)?;
    if cfg!(windows)
        && let Some(plain) = real.to_str().and_then(|p| p.strip_prefix(r"\\?\"))
        && !plain.starts_with("UNC\\")
    {
        return Ok(PathBuf::from(plain));
    }
    Ok(real)
}

/// Sorts the `included` files into the package's headers and the toolchain's. A package that may
/// only use its own files fails on any other header.
pub(super) fn classify(
    unit: &NativeBuildUnit,
    system_dirs: &[PathBuf],
    work: &Path,
    included: &[PathBuf],
) -> Result<UsedHeaders, String> {
    let unreadable = |path: &Path, e: &dyn std::fmt::Display| {
        failed(
            unit,
            &format!("cannot record the header '{}': {e}", path.display()),
        )
    };
    let root = real_path(&unit.package_root).map_err(|e| unreadable(&unit.package_root, &e))?;
    let mut used = UsedHeaders::default();
    let mut seen = std::collections::HashSet::new();
    for path in included {
        let path = work.join(path);
        if !seen.insert(path_id(&path)) {
            continue;
        }
        let real = real_path(&path).map_err(|e| unreadable(&path, &e))?;
        // The path the compiler used, unless it only spells the real one differently. Going
        // through a link, it also notices when the link changes.
        let named = lexical_normalize(&path);
        let recorded =
            if path_id(&named) == path_id(&real) || real_path(&named).ok() != Some(real.clone()) {
                &real
            } else {
                &named
            };
        let text = |path: &Path| {
            path.to_str()
                .map(str::to_string)
                .ok_or_else(|| unreadable(path, &"its path is not valid Unicode"))
        };
        if !real.starts_with(&root) {
            if system_dirs.iter().any(|dir| real.starts_with(dir)) {
                let stamp = Stamp::of(&real).map_err(|e| unreadable(&real, &e))?;
                used.system.insert(text(recorded)?, stamp);
                continue;
            }
            if unit.confined {
                return Err(format!(
                    "NATIVE_INPUT_OUTSIDE_PACKAGE: library '{}' of package '{}' includes '{}', which is neither in the package nor a header of the C toolchain",
                    unit.spec.name,
                    unit.package,
                    real.display()
                ));
            }
        }
        let digest = cache::file_digest(&real).map_err(|e| unreadable(&real, &e))?;
        let name = match recorded.strip_prefix(&root) {
            Ok(inside) => text(inside)?.replace('\\', if cfg!(windows) { "/" } else { "\\" }),
            Err(_) => text(recorded)?,
        };
        used.package.insert(name, digest);
    }
    Ok(used)
}

/// The included files in the JSON that MSVC's `/sourceDependencies` writes.
pub(super) fn parse_source_dependencies(bytes: &[u8]) -> Result<Vec<PathBuf>, String> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    value["Data"]["Includes"]
        .as_array()
        .and_then(|list| {
            list.iter()
                .map(|p| Some(PathBuf::from(p.as_str()?)))
                .collect()
        })
        .ok_or_else(|| "the dependency file has no 'Data.Includes' list".to_string())
}

/// The included files in the Make rule that GCC's and Clang's `-MD` writes: the prerequisites
/// after the source itself.
#[cfg_attr(windows, allow(dead_code))]
pub(super) fn parse_make_rule(rule: &[u8]) -> Result<Vec<PathBuf>, String> {
    let start = rule
        .windows(2)
        .position(|pair| pair[0] == b':' && pair[1].is_ascii_whitespace())
        .ok_or("the dependency file has no rule")?;
    let rule = &rule[start + 1..];
    let mut files: Vec<Vec<u8>> = Vec::new();
    let mut word: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < rule.len() {
        let slashes = rule[i..].iter().take_while(|b| **b == b'\\').count();
        i += slashes;
        let next = rule.get(i).copied();
        match next {
            // Backslashes before a space are doubled, then one more escapes the space.
            Some(b' ' | b'\t') if slashes > 0 => {
                word.extend(std::iter::repeat_n(b'\\', slashes / 2));
                if slashes % 2 == 1 {
                    word.extend(next);
                    i += 1;
                }
                continue;
            }
            Some(b'#') if slashes > 0 => {
                word.extend(std::iter::repeat_n(b'\\', slashes - 1));
                word.push(b'#');
            }
            // A line continuation.
            Some(b'\n' | b'\r') if slashes > 0 => {
                word.extend(std::iter::repeat_n(b'\\', slashes - 1));
                files.push(std::mem::take(&mut word));
                if rule[i..].starts_with(b"\r\n") {
                    i += 1;
                }
            }
            Some(b'$') if rule.get(i + 1) == Some(&b'$') => {
                word.extend(std::iter::repeat_n(b'\\', slashes));
                word.push(b'$');
                i += 1;
            }
            Some(b'\n') => break,
            Some(b' ' | b'\t' | b'\r') => files.push(std::mem::take(&mut word)),
            Some(byte) => {
                word.extend(std::iter::repeat_n(b'\\', slashes));
                word.push(byte);
            }
            None => word.extend(std::iter::repeat_n(b'\\', slashes)),
        }
        i += 1;
    }
    files.push(word);
    files.retain(|file| !file.is_empty());
    if files.is_empty() {
        return Err("the dependency file names no source".to_string());
    }
    Ok(files.into_iter().skip(1).map(path_from_bytes).collect())
}

#[cfg(unix)]
fn path_from_bytes(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(OsString::from_vec(bytes))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: Vec<u8>) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
}
