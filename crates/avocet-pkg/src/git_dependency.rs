//! Chooses the tag and commit of each Git dependency and provides its source (RFC-0032).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::git::{is_full_commit_id, remote_release_tags, sanitize_git_url, validate_git_source};
use crate::snapshot::{SnapshotCache, SnapshotUse, SourceId, StagedSnapshot};
use crate::version_tag::{VersionTag, highest_stable, highest_tag_of_commit, validate_tag};
use crate::{
    DependencySpec, LOCKFILE_NAME, LOCKFILE_VERSION, LockedPackage, MANIFEST_FILE, PackageSource,
    Resolve, canonicalize_clean, is_valid_sha256_digest,
};

/// Resolves the Git dependencies of one workspace.
pub(crate) struct GitDependencies {
    cache: SnapshotCache,
    lock_path: PathBuf,
    mode: Resolve,
    lockfile_version: u32,
    locked: HashMap<String, LockedPackage>,
    /// The packages named in `pkg update <NAME>...`; `None` updates all of them.
    update_names: Option<BTreeSet<String>>,
    /// The release tags of each repository, read once so that every dependency on it sees the
    /// same state.
    remote_tags: HashMap<String, BTreeMap<String, String>>,
    resolved: HashMap<Request, Option<GitSource>>,
    /// The source in each snapshot folder, by folder name in lowercase. Declarations with and
    /// without a tag can select the same one.
    folders: HashMap<String, (SourceId, Option<GitSource>)>,
    pub(crate) staged: Vec<StagedSnapshot>,
    pub(crate) snapshots: SnapshotUse,
    pub(crate) warnings: Vec<String>,
}

/// One declaration: package name, repository address, and declared tag.
type Request = (String, String, Option<String>);

#[derive(Clone, Debug)]
pub(crate) struct GitSource {
    pub(crate) dir: PathBuf,
    pub(crate) source: PackageSource,
    /// Computed from the files. Empty when the mode does not verify them.
    pub(crate) checksum: String,
    /// The source was fetched just now.
    pub(crate) fetched: bool,
}

/// The commit to use.
struct Selection {
    tag: String,
    rev: String,
    /// The checksum that the source must have, unless the commit is new.
    checksum: Option<String>,
    /// The remote tag is known to name `rev`.
    tag_names_rev: bool,
}

/// What `Avocet.lock` records for a declaration that still matches it.
struct LockedCommit {
    /// Missing in lock v1 and v2 when the manifest declares no tag.
    tag: Option<String>,
    rev: String,
    checksum: Option<String>,
}

impl GitDependencies {
    pub(crate) fn offline_cause(
        &self,
        name: &str,
        spec: &DependencySpec,
        url: &str,
    ) -> crate::OfflineDependencyCause {
        if !self.lock_path.is_file() {
            crate::OfflineDependencyCause::MissingLock
        } else if self
            .select_locked(name, spec.tag.as_deref(), url)
            .ok()
            .flatten()
            .is_none()
        {
            crate::OfflineDependencyCause::StaleLock
        } else {
            crate::OfflineDependencyCause::MissingSnapshot
        }
    }

    pub(crate) fn new(
        workspace_root: &Path,
        mode: Resolve,
        lockfile_version: u32,
        locked: HashMap<String, LockedPackage>,
        update_names: Option<BTreeSet<String>>,
    ) -> Self {
        Self {
            cache: SnapshotCache::new(workspace_root),
            lock_path: workspace_root.join(LOCKFILE_NAME),
            mode,
            lockfile_version,
            locked,
            update_names,
            remote_tags: HashMap::new(),
            resolved: HashMap::new(),
            folders: HashMap::new(),
            staged: Vec::new(),
            snapshots: SnapshotUse::default(),
            warnings: Vec::new(),
        }
    }

    pub(crate) fn locked(&self, name: &str) -> Option<&LockedPackage> {
        self.locked.get(name)
    }

    /// `None` when an editor asks for a dependency that is not locked or not in the cache.
    pub(crate) fn resolve(
        &mut self,
        name: &str,
        spec: &DependencySpec,
        url: &str,
    ) -> Result<Option<GitSource>, String> {
        validate_git_source(url)?;
        validate_package_folder(name)?;
        let request = (name.to_owned(), sanitize_git_url(url), spec.tag.clone());
        if let Some(known) = self.resolved.get(&request) {
            return Ok(known.clone());
        }
        let selection = if self.mode.is_online() {
            Some(self.select(name, spec.tag.as_deref(), url)?)
        } else {
            self.select_locked(name, spec.tag.as_deref(), url)?
        };
        let source = match selection {
            Some(selection) => self.provide(name, url, selection)?,
            None => None,
        };
        self.resolved.insert(request, source.clone());
        Ok(source)
    }

    fn tags(&mut self, url: &str) -> Result<&BTreeMap<String, String>, String> {
        let key = sanitize_git_url(url);
        if !self.remote_tags.contains_key(&key) {
            self.remote_tags
                .insert(key.clone(), remote_release_tags(url)?);
        }
        Ok(&self.remote_tags[&key])
    }

    /// The locked commit of a dependency if its declaration still selects it. `Avocet.lock` can
    /// be edited, so nothing from it reaches Git or a path before it is checked.
    fn locked_commit(
        &self,
        name: &str,
        declared: Option<&str>,
        url: &str,
    ) -> Result<Option<LockedCommit>, String> {
        let Some(entry) = self.locked.get(name) else {
            return Ok(None);
        };
        let source = lock_source(url);
        let current = self.lockfile_version == LOCKFILE_VERSION;
        let recorded = match declared {
            Some(tag) if !current => format!("{source}#{tag}"),
            _ => source,
        };
        if entry.source != recorded {
            return Ok(None);
        }
        let invalid = |field: &str| {
            format!(
                "LOCK_INVALID: '{}' has no valid {field} for Git dependency '{name}'; restore the file or run `avocet pkg update {name}`",
                self.lock_path.display()
            )
        };
        let rev = entry.rev.clone().filter(|rev| is_full_commit_id(rev));
        let named = self.is_named_update(name);
        let tag = if current {
            match entry.tag.clone().filter(|tag| validate_tag(tag).is_ok()) {
                Some(tag) => Some(tag),
                None if named => return Ok(None),
                None => return Err(invalid("tag")),
            }
        } else {
            declared.map(ToOwned::to_owned)
        };
        if declared.is_some() && tag.as_deref() != declared {
            return Ok(None);
        }
        let Some(rev) = rev else {
            if named || self.lockfile_version == 1 && self.is_updated(name) && declared.is_none() {
                return Ok(None);
            }
            return Err(if self.lockfile_version == 1 {
                lock_v1_recovery_diagnostic(name, None)
            } else {
                invalid("rev")
            });
        };
        // Lock v1 used another digest. An invalid checksum is computed again while online.
        let checksum = (self.lockfile_version >= 2 && is_valid_sha256_digest(&entry.checksum))
            .then(|| entry.checksum.clone());
        Ok(Some(LockedCommit { tag, rev, checksum }))
    }

    fn is_updated(&self, name: &str) -> bool {
        self.mode.is_update()
            && self
                .update_names
                .as_ref()
                .is_none_or(|names| names.contains(name))
    }

    fn is_named_update(&self, name: &str) -> bool {
        self.mode.is_update()
            && self
                .update_names
                .as_ref()
                .is_some_and(|names| names.contains(name))
    }

    /// Selects a commit while online. A locked commit is used without asking the repository.
    fn select(
        &mut self,
        name: &str,
        declared: Option<&str>,
        url: &str,
    ) -> Result<Selection, String> {
        let Some(locked) = self.locked_commit(name, declared, url)? else {
            let tags = self.tags(url)?;
            let tag = match declared {
                Some(tag) => tag.to_owned(),
                None => sole_highest_stable(name, url, tags)?,
            };
            return new_selection(name, url, tags, tag);
        };
        if self.is_updated(name) {
            return self.select_update(name, declared, url, locked);
        }
        let tag = match locked.tag {
            Some(tag) => tag,
            None => {
                let migrated =
                    highest_tag_of_commit(self.tags(url)?, &locked.rev).map(ToOwned::to_owned);
                migrated.ok_or_else(|| {
                    format!(
                        "LOCK_OUT_OF_DATE: '{}' locks '{name}' to commit {}, which has no release tag in '{}'; run `avocet pkg update {name}` to select a tagged release",
                        self.lock_path.display(),
                        short_rev(&locked.rev),
                        sanitize_git_url(url)
                    )
                })?
            }
        };
        Ok(Selection {
            tag,
            rev: locked.rev,
            checksum: locked.checksum,
            tag_names_rev: false,
        })
    }

    fn select_update(
        &mut self,
        name: &str,
        declared: Option<&str>,
        url: &str,
        locked: LockedCommit,
    ) -> Result<Selection, String> {
        let named = self.is_named_update(name);
        let mut warnings = Vec::new();
        let tags = self.tags(url)?;
        let current = locked
            .tag
            .clone()
            .or_else(|| highest_tag_of_commit(tags, &locked.rev).map(ToOwned::to_owned));
        let Some(current) = current else {
            let tag = sole_highest_stable(name, url, tags)?;
            return new_selection(name, url, tags, tag);
        };
        if declared.is_none() && !highest_stable(tags).contains(&current.as_str()) {
            match sole_highest_stable(name, url, tags) {
                Ok(highest)
                    if named || VersionTag::parse(&highest) > VersionTag::parse(&current) =>
                {
                    return new_selection(name, url, tags, highest);
                }
                Ok(highest) => warnings.push(format!(
                    "the highest stable tag of '{name}' is '{highest}'; keeping the locked tag '{current}'"
                )),
                Err(error) if named => return Err(error),
                Err(error) => {
                    warnings.push(format!("keeping the locked tag '{current}' ({error})"));
                }
            }
        }
        let moved = tags
            .get(&current)
            .filter(|rev| **rev != locked.rev)
            .cloned();
        let known = tags.contains_key(&current);
        if !known && named {
            return Err(unavailable_tag(name, url, tags, &current));
        }
        if !known {
            warnings.push(format!(
                "tag '{current}' of '{name}' no longer exists; keeping the locked commit {}",
                short_rev(&locked.rev)
            ));
        }
        let mut selection = Selection {
            tag: current,
            rev: locked.rev,
            checksum: locked.checksum,
            tag_names_rev: false,
        };
        if let Some(rev) = moved {
            let change = format!(
                "tag '{}' of '{name}' moved\n  {} -> {}",
                selection.tag,
                short_rev(&selection.rev),
                short_rev(&rev)
            );
            if named {
                warnings.push(change);
                selection.rev = rev;
                selection.checksum = None;
                selection.tag_names_rev = true;
            } else {
                warnings.push(format!(
                    "{change}\n  keeping the locked commit; run `avocet pkg update {name}` to accept the new one"
                ));
            }
        }
        self.warnings.extend(warnings);
        Ok(selection)
    }

    /// Selects the locked commit without network access.
    fn select_locked(
        &self,
        name: &str,
        declared: Option<&str>,
        url: &str,
    ) -> Result<Option<Selection>, String> {
        let editor = self.mode == Resolve::Offline;
        let lock = self.lock_path.display();
        if self.lockfile_version != LOCKFILE_VERSION {
            if editor {
                return Ok(None);
            }
            return Err(format!(
                "LOCK_OUT_OF_DATE: '{lock}' uses lockfile version {}; run `avocet pkg lock` online to migrate Git dependency '{name}'",
                self.lockfile_version
            ));
        }
        let locked = match self.locked_commit(name, declared, url) {
            Err(_) if editor => return Ok(None),
            result => result?,
        };
        match locked {
            None if editor => Ok(None),
            None if self.mode == Resolve::Frozen => Err(format!(
                "LOCK_OUT_OF_DATE: '{lock}' has no locked commit for the declared source of '{name}'; remove --locked or run `avocet pkg lock`"
            )),
            None => Err(format!(
                "SOURCE_UNAVAILABLE: '{lock}' has no locked commit for the declared source of '{name}'; run `avocet pkg lock` online"
            )),
            Some(LockedCommit { checksum: None, .. }) if editor => Ok(None),
            Some(LockedCommit { checksum: None, .. }) => Err(format!(
                "LOCK_OUT_OF_DATE: '{lock}' is missing a valid checksum for Git dependency '{name}'; run `avocet pkg lock` online"
            )),
            Some(LockedCommit { tag, rev, checksum }) => Ok(tag.map(|tag| Selection {
                tag,
                rev,
                checksum,
                tag_names_rev: false,
            })),
        }
    }

    /// Provides the selected commit once for all declarations that select it.
    fn provide(
        &mut self,
        name: &str,
        url: &str,
        selection: Selection,
    ) -> Result<Option<GitSource>, String> {
        let id = SourceId {
            name: name.to_owned(),
            source: lock_source(url),
            tag: selection.tag,
            rev: selection.rev,
        };
        // Two sources in one folder would replace each other. Package names that differ only in
        // case share a folder on some file systems.
        let folder = id.folder().to_lowercase();
        match self.folders.get(&folder) {
            Some((other, _)) if *other != id => {
                return Err(format!(
                    "conflicting package '{name}': '{}' at {} and '{}' at {} need the same cache folder",
                    other.source,
                    short_rev(&other.rev),
                    id.source,
                    short_rev(&id.rev)
                ));
            }
            Some((_, provided)) => return Ok(provided.clone()),
            None => {}
        }
        let provided = self.find_or_fetch(
            &id,
            url,
            selection.checksum.as_deref(),
            selection.tag_names_rev,
        )?;
        self.folders.insert(folder, (id, provided.clone()));
        Ok(provided)
    }

    /// Finds a source in the cache, or fetches it while online.
    fn find_or_fetch(
        &mut self,
        id: &SourceId,
        url: &str,
        checksum: Option<&str>,
        tag_names_rev: bool,
    ) -> Result<Option<GitSource>, String> {
        let source = PackageSource::Git {
            url: sanitize_git_url(url),
            tag: id.tag.clone(),
            rev: id.rev.clone(),
        };
        let guard = match self.cache.lock_shared(id, self.mode.may_write()) {
            Err(_) if self.mode == Resolve::Offline => {
                self.snapshots.observe(self.cache.metadata_file(id));
                return Ok(None);
            }
            guard => guard?,
        };
        self.snapshots.observe(self.cache.metadata_file(id));
        if let Some(metadata) = self.cache.find(id, checksum) {
            let mut verified = String::new();
            if self.mode.verifies_sources() {
                self.cache.verify(&metadata)?;
                verified = metadata.checksum;
            }
            let snapshot = self.cache.snapshot(id);
            if verified.is_empty() && !snapshot.join(MANIFEST_FILE).is_file() {
                return match self.mode {
                    Resolve::Offline => Ok(None),
                    _ => Err(missing_source(id)),
                };
            }
            if let Some(guard) = guard {
                self.snapshots.hold(guard);
            }
            return Ok(Some(GitSource {
                dir: canonicalize_clean(&snapshot)?,
                source,
                checksum: verified,
                fetched: false,
            }));
        }
        // Publishing needs the exclusive lock.
        drop(guard);
        if self.mode == Resolve::Offline {
            return Ok(None);
        }
        if !self.mode.is_online() {
            return Err(missing_source(id));
        }
        let staged = self
            .cache
            .stage(id, url, tag_names_rev, checksum)
            .map_err(|error| {
                if self.lockfile_version == 1 && error.starts_with("SOURCE_UNAVAILABLE: commit") {
                    lock_v1_recovery_diagnostic(&id.name, Some(&id.rev))
                } else {
                    error
                }
            })?;
        let resolved = GitSource {
            dir: staged.source.clone(),
            source,
            checksum: staged.metadata.checksum.clone(),
            fetched: true,
        };
        self.staged.push(staged);
        Ok(Some(resolved))
    }
}

/// The `source` value of a Git package in `Avocet.lock` and in the snapshot metadata.
pub(crate) fn lock_source(url: &str) -> String {
    format!("git:{}", sanitize_git_url(url))
}

pub(crate) fn short_rev(rev: &str) -> &str {
    rev.get(..12).unwrap_or(rev)
}

fn new_selection(
    name: &str,
    url: &str,
    tags: &BTreeMap<String, String>,
    tag: String,
) -> Result<Selection, String> {
    let Some(rev) = tags.get(&tag).cloned() else {
        return Err(unavailable_tag(name, url, tags, &tag));
    };
    Ok(Selection {
        tag,
        rev,
        checksum: None,
        tag_names_rev: true,
    })
}

fn sole_highest_stable(
    name: &str,
    url: &str,
    tags: &BTreeMap<String, String>,
) -> Result<String, String> {
    match highest_stable(tags)[..] {
        [tag] => Ok(tag.to_owned()),
        [] => {
            let advice = if tags.is_empty() {
                "add a release tag such as 'v0.1.0' to the repository, or use a `path` dependency"
                    .to_owned()
            } else {
                format!(
                    "declare one of its pre-release tags with `tag`: {}",
                    list_tags(tags)
                )
            };
            Err(format!(
                "TAG_UNAVAILABLE: '{name}' at '{}' has no stable release tag; {advice}",
                sanitize_git_url(url)
            ))
        }
        ref both => Err(format!(
            "TAG_UNAVAILABLE: the highest version of '{name}' at '{}' has several tags ({}); declare one of them with `tag`",
            sanitize_git_url(url),
            both.join(", ")
        )),
    }
}

fn unavailable_tag(name: &str, url: &str, tags: &BTreeMap<String, String>, tag: &str) -> String {
    let available = if tags.is_empty() {
        "the repository has no release tags".to_owned()
    } else {
        format!("available tags: {}", list_tags(tags))
    };
    format!(
        "TAG_UNAVAILABLE: '{name}' at '{}' has no tag '{tag}'; {available}",
        sanitize_git_url(url)
    )
}

/// The highest tags, newest first.
fn list_tags(tags: &BTreeMap<String, String>) -> String {
    const SHOWN: usize = 8;
    let mut names: Vec<&str> = tags.keys().map(String::as_str).collect();
    names.sort_by_key(|tag| std::cmp::Reverse(VersionTag::parse(tag)));
    let more = names.len().saturating_sub(SHOWN);
    names.truncate(SHOWN);
    let mut text = names.join(", ");
    if more > 0 {
        text.push_str(&format!(" and {more} more"));
    }
    text
}

fn missing_source(id: &SourceId) -> String {
    format!(
        "SOURCE_UNAVAILABLE: the cache has no source of '{}' at the locked commit {}; run the command without --offline to fetch it",
        id.folder(),
        short_rev(&id.rev)
    )
}

fn lock_v1_recovery_diagnostic(name: &str, rev: Option<&str>) -> String {
    let rev = rev.unwrap_or("<missing from lock v1>");
    format!(
        "LOCK_V1_RECOVERY_REQUIRED: cannot recover the commit '{rev}' that lock v1 records for dependency '{name}'. Restore that commit in the repository, or run `avocet pkg update {name}` to select a tagged release. Other commands do not replace the recorded commit."
    )
}

/// A package name becomes part of a directory name in the cache.
fn validate_package_folder(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
    {
        return Err(format!(
            "invalid package name '{name}' for dependency cache directory"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
