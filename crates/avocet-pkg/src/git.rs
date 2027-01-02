//! Access to Git repositories: the isolated `git` process, source URLs, remote tags, and the
//! files of one commit. Nothing here keeps a repository after the source has been read.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;

use crate::canonicalize_clean;
use crate::version_tag::VersionTag;

const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// Creates a Git process that works on no repository, with user/system config injection and
/// external credential helpers disabled. SSH still uses OpenSSH's normal host-key verification
/// and agent channel; HTTPS keeps Git's certificate validation enabled.
///
/// Git otherwise looks for a repository in the current folder and above it. The configuration
/// of that repository could turn off certificate checks, replace URLs and run commands.
fn git_command() -> Command {
    let mut command = Command::new("git");
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if name.starts_with("GIT_")
            || cfg!(windows) && name.to_ascii_uppercase().starts_with("GIT_")
        {
            command.env_remove(key);
        }
    }
    command.env_remove("SSH_ASKPASS");
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", NULL_DEVICE)
        .env("GIT_DIR", NULL_DEVICE)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c",
            "credential.helper=",
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.https.allow=always",
            "-c",
            "protocol.ssh.allow=always",
            "-c",
            "protocol.file.allow=always",
        ]);
    command
        .arg("-c")
        .arg(format!("core.hooksPath={NULL_DEVICE}"));
    command
}

/// Like `git_command`, for the repository whose `.git` is directly in `folder`.
pub(crate) fn git_in(folder: &Path) -> Command {
    let mut command = git_command();
    // Git reads this after it has changed to the folder.
    command.arg("-C").arg(folder).env("GIT_DIR", ".git");
    command
}

pub(crate) fn validate_git_source(url: &str) -> Result<(), String> {
    if Path::new(url).is_dir() {
        return Ok(());
    }
    if url.contains(['?', '#']) || url.chars().any(char::is_control) {
        return Err(
            "Git source URL may not contain a query, fragment, or control character".into(),
        );
    }
    if let Some(rest) = url.strip_prefix("https://") {
        let authority = rest.split('/').next().unwrap_or_default();
        if authority.is_empty() || authority.contains('@') {
            return Err("HTTPS Git source must have a host and no embedded credentials".into());
        }
        return Ok(());
    }
    if let Some(rest) = url.strip_prefix("ssh://") {
        let authority = rest.split('/').next().unwrap_or_default();
        let (user, host) = authority
            .rsplit_once('@')
            .map_or((None, authority), |(user, host)| (Some(user), host));
        if host.is_empty() || user.is_some_and(|name| name.contains(':')) {
            return Err("SSH Git source must have a host and may not embed a password".into());
        }
        return Ok(());
    }
    if let Some((user, rest)) = url.split_once('@')
        && !user.is_empty()
        && !user.contains(['/', ':'])
        && let Some((host, path)) = rest.split_once(':')
        && !host.is_empty()
        && !path.is_empty()
        && !host.contains('/')
    {
        return Ok(());
    }
    Err("Git source must use HTTPS, SSH, or an existing local repository path".into())
}

/// Removes SSH usernames from URLs before storing, hashing, or displaying a source identity.
pub(crate) fn sanitize_git_url(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("ssh://") {
        if let Some((_, host_path)) = rest.split_once('@') {
            return format!("ssh://{host_path}");
        }
        return url.replace('\\', "/");
    }
    if let Some((_, host_path)) = url.split_once('@')
        && !host_path.contains("//")
        && host_path.contains(':')
    {
        return host_path.replace('\\', "/");
    }
    url.replace('\\', "/")
}

fn validate_git_source_relative_path(rel: &str) -> Result<&Path, String> {
    let path = Path::new(rel);
    if rel.starts_with('/')
        || rel.contains('\0')
        || rel.as_bytes().get(1) == Some(&b':') && rel.as_bytes()[0].is_ascii_alphabetic()
        || cfg!(windows) && rel.contains(':')
        || rel.contains('\\')
        || rel.split('/').any(|part| part == "..")
    {
        return Err("Git source path escapes package root".into());
    }
    Ok(path)
}

/// The form of `url` that Git is given. Git reads a local repository itself, because another
/// Git process may add and remove files there at any time.
fn fetch_address(url: &str) -> Result<OsString, String> {
    let path = Path::new(url);
    if !path.is_dir() {
        return Ok(url.into());
    }
    let repository = canonicalize_clean(path)?;
    if !repository.join(".git").exists() && !repository.join("HEAD").is_file() {
        return Err(format!(
            "SOURCE_UNAVAILABLE: '{}' is not a git repository",
            repository.display()
        ));
    }
    Ok(repository.into_os_string())
}

/// The release tags of a repository and the commit each one names. Annotated tags are peeled.
pub(crate) fn remote_release_tags(url: &str) -> Result<BTreeMap<String, String>, String> {
    let output = git_command()
        .args(["ls-remote", "--quiet", "--tags", "--"])
        .arg(fetch_address(url)?)
        .output()
        .map_err(|error| format!("SOURCE_UNAVAILABLE: failed to invoke `git`: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "SOURCE_UNAVAILABLE: cannot read the tags of '{}'; the repository must be reachable and readable (Git diagnostics omitted to protect credentials)",
            sanitize_git_url(url)
        ));
    }
    let mut tags = BTreeMap::new();
    let mut peeled = BTreeMap::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Some((rev, name)) = line.split_once('\t') else {
            continue;
        };
        let Some(name) = name.strip_prefix("refs/tags/") else {
            continue;
        };
        let (tag, target) = match name.strip_suffix("^{}") {
            Some(tag) => (tag, &mut peeled),
            None => (name, &mut tags),
        };
        if VersionTag::parse(tag).is_some() && is_full_commit_id(rev) {
            target.insert(tag.to_owned(), rev.to_owned());
        }
    }
    tags.extend(peeled);
    Ok(tags)
}

/// Fetches commit `rev` alone into a new repository at `repository`. A server may refuse a
/// request by commit ID; the commit is then looked for behind `tag` when `tag_names_rev`, and
/// behind every ref. Whatever was fetched, only `rev` itself is accepted. `config` holds
/// extra `git -c` settings.
pub(crate) fn fetch_commit(
    repository: &Path,
    url: &str,
    rev: &str,
    tag: &str,
    tag_names_rev: bool,
    config: &[&str],
) -> Result<(), String> {
    let address = fetch_address(url)?;
    fs::create_dir_all(repository).map_err(|error| {
        format!(
            "failed to create a temporary Git repository at '{}': {error}",
            repository.display()
        )
    })?;
    let mut init = git_in(repository);
    init.args(["init", "--quiet", "--template="]);
    if rev.len() == 64 {
        init.arg("--object-format=sha256");
    }
    let created = init
        .output()
        .map_err(|error| format!("SOURCE_UNAVAILABLE: failed to invoke `git`: {error}"))?;
    if !created.status.success() {
        return Err(format!(
            "failed to create a temporary Git repository at '{}'",
            repository.display()
        ));
    }
    let fetch = |options: &[&str], refspec: &str| -> Result<bool, String> {
        let mut command = git_in(repository);
        for setting in config {
            command.args(["-c", setting]);
        }
        command
            // Background maintenance would still use the directory when it is removed.
            .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
            .args(["fetch", "--quiet", "--no-tags", "--no-recurse-submodules"])
            .args(options)
            .arg("--")
            .arg(&address)
            .arg(refspec)
            .output()
            .map_err(|error| format!("SOURCE_UNAVAILABLE: failed to invoke `git`: {error}"))?;
        Ok(git_commit_id(repository, rev).as_deref() == Some(rev))
    };
    let shallow = ["--depth=1", "--update-shallow"];
    if fetch(&shallow, rev)?
        || tag_names_rev && fetch(&shallow, &format!("+refs/tags/{tag}:refs/avocet/tag"))?
        || fetch(&["--update-shallow"], "+refs/*:refs/avocet/all/*")?
    {
        return Ok(());
    }
    Err(format!(
        "SOURCE_UNAVAILABLE: commit {rev} is not available from '{}' (Git diagnostics omitted to protect credentials)",
        sanitize_git_url(url)
    ))
}

/// Whether `rev` is a complete SHA-1 or SHA-256 commit ID rather than a name or a prefix.
pub(crate) fn is_full_commit_id(rev: &str) -> bool {
    matches!(rev.len(), 40 | 64) && rev.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The full ID of the commit that `reference` names in the repository.
fn git_commit_id(repository: &Path, reference: &str) -> Option<String> {
    let out = git_in(repository)
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("{reference}^{{commit}}"))
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The paths of a materialized source tree.
#[derive(Debug, Default)]
pub(crate) struct SourceTree {
    pub(crate) files: BTreeSet<String>,
    /// The files that Git marks executable. Windows file systems do not keep this.
    pub(crate) executables: BTreeSet<String>,
}

struct TreeEntry {
    path: String,
    oid: String,
    executable: bool,
}

/// Writes the files of `commit` below `destination` from Git object bytes, without a checkout
/// and without its filters. The package security policy rejects symlinks and submodules.
pub(crate) fn materialize_commit(
    repository: &Path,
    commit: &str,
    destination: &Path,
) -> Result<SourceTree, String> {
    let entries = list_tree(repository, commit)?;
    fs::create_dir_all(destination)
        .map_err(|e| format!("failed to create snapshot staging directory: {e}"))?;
    read_blobs(repository, &entries, |entry, content| {
        if content.starts_with(b"version https://git-lfs.github.com/spec/v1\n") {
            return Err("Git LFS sources are not supported".into());
        }
        let file = destination.join(&entry.path);
        let parent = file.parent().expect("Git file path has parent");
        fs::create_dir_all(parent).map_err(|e| format!("failed to create snapshot path: {e}"))?;
        fs::write(&file, content)
            .map_err(|e| format!("failed to write snapshot file '{}': {e}", file.display()))?;
        #[cfg(unix)]
        if entry.executable {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("failed to preserve executable mode: {e}"))?;
        }
        Ok(())
    })?;
    let mut tree = SourceTree::default();
    for entry in entries {
        if entry.executable {
            tree.executables.insert(entry.path.clone());
        }
        tree.files.insert(entry.path);
    }
    Ok(tree)
}

/// Lists the files of `commit`, after rejecting anything that is not a plain file in the package.
fn list_tree(repository: &Path, commit: &str) -> Result<Vec<TreeEntry>, String> {
    let tree = git_in(repository)
        .args(["ls-tree", "-rz", "--full-tree", commit])
        .output()
        .map_err(|e| format!("failed to inspect Git source tree: {e}"))?;
    if !tree.status.success() {
        return Err("failed to inspect Git source tree".into());
    }
    let mut entries = Vec::new();
    for record in tree.stdout.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let Some(tab) = record.iter().position(|b| *b == b'\t') else {
            return Err("malformed git ls-tree record".into());
        };
        let header =
            std::str::from_utf8(&record[..tab]).map_err(|_| "invalid Git tree metadata")?;
        let mut fields = header.split(' ');
        let mode = fields.next().unwrap_or("");
        let kind = fields.next().unwrap_or("");
        let oid = fields.next().unwrap_or("");
        if kind == "commit" {
            return Err("Git submodules are not supported".into());
        }
        if mode == "120000" {
            return Err("Git source symlinks are not supported".into());
        }
        if !matches!(mode, "100644" | "100755") || kind != "blob" {
            return Err("unsupported Git source file type".into());
        }
        let path = std::str::from_utf8(&record[tab + 1..])
            .map_err(|_| "non-UTF-8 Git paths are not supported")?;
        validate_git_source_relative_path(path)?;
        entries.push(TreeEntry {
            path: path.to_owned(),
            oid: oid.to_owned(),
            executable: mode == "100755",
        });
    }
    Ok(entries)
}

/// Reads the blobs of `entries` in order through one Git process.
fn read_blobs(
    repository: &Path,
    entries: &[TreeEntry],
    mut visit: impl FnMut(&TreeEntry, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let read_error = |error: std::io::Error| format!("failed to read Git blob: {error}");
    let mut child = git_in(repository)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(read_error)?;
    let mut requests = child.stdin.take().expect("stdin is piped");
    let mut replies = BufReader::new(child.stdout.take().expect("stdout is piped"));
    let oids: String = entries
        .iter()
        .map(|entry| format!("{}\n", entry.oid))
        .collect();
    // Git answers while it reads, so a single thread could fill both pipes and stop.
    let writer = thread::spawn(move || {
        let _ = requests.write_all(oids.as_bytes());
    });
    let result = (|| {
        let mut content = Vec::new();
        for entry in entries {
            let mut header = String::new();
            replies.read_line(&mut header).map_err(read_error)?;
            let mut fields = header.trim_end().split(' ');
            let size = match (fields.next(), fields.next(), fields.next()) {
                (Some(oid), Some("blob"), Some(size)) if oid == entry.oid => {
                    size.parse::<usize>().ok()
                }
                _ => None,
            }
            .ok_or("failed to read Git blob")?;
            // Each blob is followed by a line feed that is not part of it.
            content.resize(size + 1, 0);
            replies.read_exact(&mut content).map_err(read_error)?;
            visit(entry, &content[..size])?;
        }
        Ok(())
    })();
    drop(replies);
    if result.is_err() {
        let _ = child.kill();
    }
    let _ = writer.join();
    let _ = child.wait();
    result
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod transport_tests;
