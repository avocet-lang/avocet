//! RFC-0032 through the public functions of the crate, with local repositories as remotes.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::*;
use crate::git::tests::{git_fixture, git_fixture_run};
use crate::snapshot::remove_dir_all_force;
use crate::{
    Lockfile, ResolvedWorkspace, add_dependency, resolve_workspace, resolve_workspace_lock_check,
    resolve_workspace_offline, resolve_workspace_verify_sources, resolve_workspace_with_policy,
    update_dependencies,
};

/// A repository of package `dep` and an application that depends on it.
struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("avocet_gitdep_{name}_{}", std::process::id()));
        remove_dir_all_force(&root);
        let fixture = Self { root };
        git_fixture(&fixture.repo());
        fs::create_dir_all(fixture.repo().join("src")).unwrap();
        fs::create_dir_all(fixture.app().join("src")).unwrap();
        fs::write(fixture.app().join("src/main.avo"), "fn main() {}\n").unwrap();
        fixture.declare("");
        fixture
    }

    fn repo(&self) -> PathBuf {
        self.root.join("repo")
    }

    fn app(&self) -> PathBuf {
        self.root.join("app")
    }

    fn manifest(&self) -> PathBuf {
        self.app().join(MANIFEST_FILE)
    }

    fn lock_path(&self) -> PathBuf {
        self.app().join(LOCKFILE_NAME)
    }

    fn url(&self) -> String {
        self.repo().to_string_lossy().replace('\\', "/")
    }

    fn deps(&self, path: &str) -> PathBuf {
        self.app().join(".avocet/deps").join(path)
    }

    /// Declares `dep` in the application, with `extra` after its `git` key.
    fn declare(&self, extra: &str) {
        fs::write(
            self.manifest(),
            format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep = {{ git = \"{}\"{extra} }}\n",
                self.url()
            ),
        )
        .unwrap();
    }

    /// Commits version `version` of `dep`, whose source is `body`, and returns the commit.
    fn commit(&self, version: &str, body: &str) -> String {
        let repo = self.repo();
        fs::write(
            repo.join(MANIFEST_FILE),
            format!("[package]\nname = \"dep\"\nversion = \"{version}\"\n"),
        )
        .unwrap();
        fs::write(repo.join("src/lib.avo"), body).unwrap();
        git_fixture_run(&repo, &["add", "."]);
        git_fixture_run(&repo, &["commit", "--quiet", "-m", version]);
        git_fixture_run(&repo, &["rev-parse", "HEAD"])
    }

    fn release(&self, version: &str) -> String {
        let rev = self.commit(version, &format!("// {version}\n"));
        self.tag(&format!("v{version}"));
        rev
    }

    fn tag(&self, tag: &str) {
        git_fixture_run(&self.repo(), &["tag", "--force", tag]);
    }

    fn resolve(&self) -> Result<ResolvedWorkspace, String> {
        resolve_workspace(&self.manifest())
    }

    /// `(tag, rev)` of `dep` in `Avocet.lock`.
    fn locked(&self) -> (String, String) {
        let entry = self.locked_entry();
        (entry.tag.unwrap(), entry.rev.unwrap())
    }

    fn locked_entry(&self) -> LockedPackage {
        Lockfile::parse(&self.lock_text())
            .unwrap()
            .packages
            .into_iter()
            .find(|package| package.name == "dep")
            .unwrap()
    }

    fn lock_text(&self) -> String {
        fs::read_to_string(self.lock_path()).unwrap()
    }

    /// Replaces the lock by the older format of the same entry.
    fn write_old_lock(&self, version: u32, reference: &str, rev: Option<&str>, checksum: &str) {
        let rev = rev.map_or(String::new(), |rev| format!("rev = \"{rev}\"\n"));
        fs::write(
            self.lock_path(),
            format!(
                "lockfile_version = {version}\n\n[[package]]\nname = \"dep\"\nversion = \"0.1.0\"\nsource = \"git:{}{reference}\"\n{rev}checksum = \"{checksum}\"\ndependencies = []\n",
                self.url()
            ),
        )
        .unwrap();
    }

    fn update(&self, names: &[&str]) -> Result<Vec<String>, String> {
        let names: Vec<_> = names.iter().map(|name| (*name).to_owned()).collect();
        update_dependencies(&self.manifest(), &names, false)
            .map(|(workspace, _)| workspace.warnings)
    }

    fn source(&self, tag: &str) -> String {
        fs::read_to_string(self.deps(&format!("snapshots/dep@{tag}/src/lib.avo"))).unwrap()
    }

    /// Runs `tests::command_child` in a new process.
    fn child(&self, action: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "git_dependency::tests::command_child"])
            .env("AVOCET_TEST_GITDEP_ACTION", action)
            .env("AVOCET_TEST_GITDEP_MANIFEST", self.manifest())
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        remove_dir_all_force(&self.root);
    }
}

#[test]
fn command_child() {
    let Ok(action) = std::env::var("AVOCET_TEST_GITDEP_ACTION") else {
        return;
    };
    let manifest = PathBuf::from(std::env::var("AVOCET_TEST_GITDEP_MANIFEST").unwrap());
    match action.as_str() {
        "resolve" => {
            resolve_workspace(&manifest).unwrap();
        }
        "accept" => {
            update_dependencies(&manifest, &["dep".to_owned()], false).unwrap();
        }
        "hold" => {
            let _workspace = resolve_workspace(&manifest).unwrap();
            fs::write(manifest.with_file_name("held"), "").unwrap();
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
        other => panic!("unknown action {other}"),
    }
}

fn dep(workspace: &ResolvedWorkspace) -> &crate::ResolvedPackage {
    workspace.package_by_name("dep").unwrap()
}

#[test]
fn an_undeclared_tag_selects_the_highest_release_and_stays_locked() {
    let fixture = Fixture::new("highest");
    fixture.release("0.9.0");
    let second = fixture.release("0.10.0");
    fixture.release("0.11.0-rc.1");
    let workspace = fixture.resolve().unwrap();
    assert!(workspace.warnings.is_empty(), "{:?}", workspace.warnings);
    let lock = fixture.lock_text();
    assert!(lock.contains("lockfile_version = 3"), "{lock}");
    assert!(
        lock.contains(&format!(
            "source = \"git:{}\"\ntag = \"v0.10.0\"\nrev = \"{second}\"\n",
            fixture.url()
        )),
        "{lock}"
    );
    // The paths are those after publishing, and nothing stays in staging.
    let snapshot = canonicalize_clean(&fixture.deps("snapshots/dep@v0.10.0")).unwrap();
    assert_eq!(dep(&workspace).manifest_path, snapshot.join(MANIFEST_FILE));
    assert_eq!(dep(&workspace).entry_file, snapshot.join("src/lib.avo"));
    assert_eq!(dep(&workspace).checksum, fixture.locked_entry().checksum);
    assert_eq!(fs::read_dir(fixture.deps("staging")).unwrap().count(), 0);
    assert!(!fixture.deps("repositories").exists());

    let third = fixture.release("0.11.0");
    drop(workspace);
    // No command but `pkg update` looks for a new release, and no command needs the remote.
    fixture.resolve().unwrap();
    resolve_workspace_with_policy(&fixture.manifest(), true, false).unwrap();
    assert_eq!(fixture.lock_text(), lock);
    let (_, changes) = update_dependencies(&fixture.manifest(), &[], true).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].old_tag.as_deref(), Some("v0.10.0"));
    assert_eq!(changes[0].new_tag.as_deref(), Some("v0.11.0"));
    assert_eq!(fixture.lock_text(), lock);
    assert!(!fixture.deps("snapshots/dep@v0.11.0").exists());
    assert!(fixture.update(&[]).unwrap().is_empty());
    assert_eq!(fixture.locked(), ("v0.11.0".to_owned(), third));
    assert!(fixture.deps("snapshots/dep@v0.10.0").is_dir());
    let (_, changes) = update_dependencies(&fixture.manifest(), &[], false).unwrap();
    assert!(changes.is_empty(), "{changes:?}");
}

#[test]
fn an_unchanged_lock_keeps_its_line_endings() {
    let fixture = Fixture::new("crlf_lock");
    fixture.release("1.0.0");
    fixture.resolve().unwrap();
    let crlf = fixture.lock_text().replace('\n', "\r\n");
    fs::write(fixture.lock_path(), &crlf).unwrap();
    fixture.resolve().unwrap();
    assert_eq!(fixture.lock_text(), crlf);

    let rev = fixture.release("1.1.0");
    fixture.update(&["dep"]).unwrap();
    assert_eq!(fixture.locked(), ("v1.1.0".into(), rev));
    assert!(!fixture.lock_text().contains('\r'));
}

#[test]
fn a_declared_tag_is_selected_and_not_updated() {
    let fixture = Fixture::new("declared");
    let first = fixture.commit("0.1.0", "// first\n");
    git_fixture_run(&fixture.repo(), &["tag", "-a", "v0.1.0", "-m", "annotated"]);
    fixture.release("0.2.0");
    fixture.declare(", tag = \"v0.1.0\"");
    fixture.resolve().unwrap();
    // The commit, not the tag object.
    assert_eq!(fixture.locked(), ("v0.1.0".to_owned(), first.clone()));
    for names in [&[][..], &["dep"]] {
        assert!(fixture.update(names).unwrap().is_empty());
        assert_eq!(fixture.locked(), ("v0.1.0".to_owned(), first.clone()));
    }
    // Removing the declaration does not change the locked release.
    fixture.declare("");
    fixture.resolve().unwrap();
    assert_eq!(fixture.locked().0, "v0.1.0");
    fixture.declare(", tag = \"v0.3.0\"");
    let error = fixture.resolve().unwrap_err();
    assert!(error.starts_with("TAG_UNAVAILABLE"), "{error}");
    assert!(error.contains("v0.2.0, v0.1.0"), "{error}");
    assert_eq!(fixture.locked().0, "v0.1.0");
}

#[test]
fn repositories_without_one_usable_release_are_reported() {
    let fixture = Fixture::new("unusable");
    fixture.commit("0.1.0", "// none\n");
    fixture.tag("latest");
    let error = fixture.resolve().unwrap_err();
    assert!(error.starts_with("TAG_UNAVAILABLE"), "{error}");
    assert!(error.contains("add a release tag"), "{error}");
    fixture.release("0.2.0-rc.1");
    let error = fixture.resolve().unwrap_err();
    assert!(error.contains("v0.2.0-rc.1"), "{error}");
    fixture.release("0.2.0");
    fixture.tag("0.2.0");
    let error = fixture.resolve().unwrap_err();
    assert!(error.contains("0.2.0, v0.2.0"), "{error}");
    assert!(!fixture.lock_path().exists());
    fixture.declare(", tag = \"0.2.0\"");
    fixture.resolve().unwrap();
    // The locked one of two equal tags is kept.
    fixture.declare("");
    assert!(fixture.update(&["dep"]).unwrap().is_empty());
    assert_eq!(fixture.locked().0, "0.2.0");
    // A pre-release that is higher than every stable tag is kept unless the package is named.
    fixture.release("0.3.0-rc.1");
    fixture.declare(", tag = \"v0.3.0-rc.1\"");
    fixture.resolve().unwrap();
    fixture.declare("");
    git_fixture_run(&fixture.repo(), &["tag", "--delete", "0.2.0"]);
    let warnings = fixture.update(&[]).unwrap();
    assert!(
        warnings[0].contains("keeping the locked tag"),
        "{warnings:?}"
    );
    assert_eq!(fixture.locked().0, "v0.3.0-rc.1");
    fixture.update(&["dep"]).unwrap();
    assert_eq!(fixture.locked().0, "v0.2.0");
}

#[test]
fn branches_commits_and_other_tags_are_rejected() {
    let fixture = Fixture::new("rejected");
    fixture.release("0.1.0");
    for (extra, code) in [
        (", branch = \"main\"", "GIT_REF_UNSUPPORTED"),
        (", rev = \"0123456\"", "GIT_REF_UNSUPPORTED"),
        (", tag = \"latest\"", "TAG_INVALID"),
        (", tag = \"v1.0.0+build\"", "TAG_INVALID"),
    ] {
        fixture.declare(extra);
        let error = fixture.resolve().unwrap_err();
        assert!(error.contains(code), "{extra}: {error}");
        assert!(error.contains("dependency 'dep'"), "{extra}: {error}");
    }
    let manifest = fs::read(fixture.manifest()).unwrap();
    let spec = DependencySpec {
        git: Some(fixture.url()),
        tag: Some("../escape".to_owned()),
        ..DependencySpec::default()
    };
    let error = add_dependency(&fixture.manifest(), "dep", spec).unwrap_err();
    assert!(error.contains("TAG_INVALID"), "{error}");
    assert_eq!(fs::read(fixture.manifest()).unwrap(), manifest);
}

#[test]
fn a_version_that_differs_from_the_tag_warns_once() {
    let fixture = Fixture::new("version");
    fixture.commit("0.1.0", "// old version\n");
    fixture.tag("v0.1.1");
    let warnings = fixture.resolve().unwrap().warnings;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("'v0.1.1'") && warnings[0].contains("'0.1.0'"));
    assert!(fixture.resolve().unwrap().warnings.is_empty());
}

#[test]
fn a_moved_tag_is_accepted_only_by_a_named_update() {
    let fixture = Fixture::new("moved");
    let first = fixture.release("0.1.0");
    fixture.resolve().unwrap();
    let lock = fixture.lock_text();
    let second = fixture.commit("0.1.0", "// moved\n");
    fixture.tag("v0.1.0");

    fixture.resolve().unwrap();
    let warnings = fixture.update(&[]).unwrap();
    assert!(warnings[0].contains("moved"), "{warnings:?}");
    assert!(
        warnings[0].contains("avocet pkg update dep"),
        "{warnings:?}"
    );
    assert_eq!(fixture.lock_text(), lock);
    // A new checkout still gets the locked commit.
    remove_dir_all_force(&fixture.app().join(".avocet"));
    fixture.resolve().unwrap();
    assert_eq!(fixture.lock_text(), lock);
    assert_eq!(fixture.source("v0.1.0"), "// 0.1.0\n");

    let names = ["dep".to_owned()];
    let (dry, changes) = update_dependencies(&fixture.manifest(), &names, true).unwrap();
    assert_eq!(changes[0].old_rev.as_deref(), Some(&first[..]));
    assert_eq!(changes[0].new_rev.as_deref(), Some(&second[..]));
    assert_eq!(fixture.lock_text(), lock);
    assert_eq!(fixture.source("v0.1.0"), "// 0.1.0\n");
    drop(dry);
    let warnings = fixture.update(&["dep"]).unwrap();
    let change = format!("{} -> {}", &first[..12], &second[..12]);
    assert!(warnings[0].contains(&change), "{warnings:?}");
    assert_eq!(fixture.locked(), ("v0.1.0".to_owned(), second));
    assert_eq!(fixture.source("v0.1.0"), "// moved\n");
    assert_eq!(fs::read_dir(fixture.deps("staging")).unwrap().count(), 0);

    // A teammate's or an older lock selects its own commit from the same folder.
    fs::write(fixture.lock_path(), &lock).unwrap();
    let error = resolve_workspace_with_policy(&fixture.manifest(), false, true).unwrap_err();
    assert!(error.starts_with("SOURCE_UNAVAILABLE"), "{error}");
    assert_eq!(fixture.source("v0.1.0"), "// moved\n");
    fixture.resolve().unwrap();
    assert_eq!(fixture.lock_text(), lock);
    assert_eq!(fixture.source("v0.1.0"), "// 0.1.0\n");
}

#[test]
fn a_deleted_tag_or_commit_is_not_replaced_by_another() {
    let fixture = Fixture::new("deleted");
    fixture.release("0.1.0");
    fixture.resolve().unwrap();
    let lock = fixture.lock_text();
    git_fixture_run(&fixture.repo(), &["tag", "--delete", "v0.1.0"]);
    let warnings = fixture.update(&[]).unwrap();
    assert!(
        warnings.iter().any(|w| w.contains("no longer exists")),
        "{warnings:?}"
    );
    assert!(fixture.update(&["dep"]).is_err());
    assert_eq!(fixture.lock_text(), lock);
    // The history is replaced, and with it the commit.
    remove_dir_all_force(&fixture.repo().join(".git"));
    git_fixture(&fixture.repo());
    // The same files committed within one second would have the same commit ID.
    fixture.commit("0.1.0", "// other history\n");
    fixture.tag("v0.1.0");
    fixture.resolve().unwrap();
    remove_dir_all_force(&fixture.app().join(".avocet"));
    let error = fixture.resolve().unwrap_err();
    assert!(error.starts_with("SOURCE_UNAVAILABLE"), "{error}");
    assert_eq!(fixture.lock_text(), lock);
}

#[test]
fn changed_snapshots_are_reported_online_and_offline() {
    let fixture = Fixture::new("integrity");
    fixture.release("0.1.0");
    fixture.resolve().unwrap();
    let lock = fixture.lock_text();
    let snapshot = fixture.deps("snapshots/dep@v0.1.0");
    let original = fs::read(snapshot.join("src/lib.avo")).unwrap();
    make_writable_for_test(&snapshot);
    fs::write(snapshot.join("native.dll"), "built here").unwrap();
    fs::write(snapshot.join("src/lib.avo"), "// changed\n").unwrap();
    for (locked, offline) in [(false, false), (true, false), (false, true), (true, true)] {
        let error =
            resolve_workspace_with_policy(&fixture.manifest(), locked, offline).unwrap_err();
        assert!(error.starts_with("SOURCE_INTEGRITY"), "{error}");
        assert!(error.contains("added: native.dll"), "{error}");
        assert!(error.contains("changed: src/lib.avo"), "{error}");
        assert!(!error.contains("deleted:"), "{error}");
        assert!(error.contains("dep@v0.1.0"), "{error}");
    }
    assert!(resolve_workspace_verify_sources(&fixture.manifest()).is_err());
    assert!(resolve_workspace_lock_check(&fixture.manifest()).is_ok());
    // Nothing was repaired or deleted.
    assert!(snapshot.join("native.dll").is_file());
    assert_eq!(fixture.lock_text(), lock);
    fs::remove_file(snapshot.join("native.dll")).unwrap();
    fs::remove_file(snapshot.join("src/lib.avo")).unwrap();
    let error = fixture.resolve().unwrap_err();
    assert!(error.contains("deleted: src/lib.avo"), "{error}");
    fs::write(snapshot.join("src/lib.avo"), original).unwrap();
    fixture.resolve().unwrap();
    resolve_workspace_verify_sources(&fixture.manifest()).unwrap();
    // Following the advice repairs it.
    remove_dir_all_force(&snapshot);
    let error = resolve_workspace_with_policy(&fixture.manifest(), false, true).unwrap_err();
    assert!(error.starts_with("SOURCE_UNAVAILABLE"), "{error}");
    fixture.resolve().unwrap();
    assert!(snapshot.join("src/lib.avo").is_file());
}

fn make_writable_for_test(dir: &Path) {
    #[cfg(unix)]
    {
        let status = Command::new("chmod")
            .args(["-R", "u+w"])
            .arg(dir)
            .status()
            .unwrap();
        assert!(status.success());
    }
    #[cfg(windows)]
    {
        let status = Command::new("attrib")
            .args(["-R", "/S", "/D"])
            .arg(dir.join("*"))
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }
}

/// Any field that differs from `Avocet.lock` makes the snapshot unusable, not trusted.
#[test]
fn metadata_that_does_not_match_the_lock_is_replaced_online_only() {
    let fixture = Fixture::new("metadata");
    fixture.release("0.1.0");
    fixture.resolve().unwrap();
    let lock = fixture.lock_text();
    let path = fixture.deps("metadata/dep@v0.1.0.toml");
    let good = fs::read_to_string(&path).unwrap();
    let entry = fixture.locked_entry();
    let damaged = [
        good.replace("name = \"dep\"", "name = \"other\""),
        good.replace("source = \"git:", "source = \"git:https://example.test/"),
        good.replace("tag = \"v0.1.0\"", "tag = \"v0.2.0\""),
        good.replace(&entry.rev.unwrap(), &"0".repeat(40)),
        good.replace(&entry.checksum, &format!("sha256:{}", "0".repeat(64))),
        good.replace("metadata_version = 1", "metadata_version = 2"),
        good[..good.len() / 2].to_owned(),
        String::new(),
    ];
    for text in damaged {
        assert_ne!(text, good);
        fs::write(&path, &text).unwrap();
        for locked in [false, true] {
            let error =
                resolve_workspace_with_policy(&fixture.manifest(), locked, true).unwrap_err();
            assert!(error.starts_with("SOURCE_UNAVAILABLE"), "{error}");
        }
        assert!(resolve_workspace_lock_check(&fixture.manifest()).is_err());
        let editor = resolve_workspace_offline(&fixture.manifest()).unwrap();
        assert!(editor.package_by_name("dep").is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        fixture.resolve().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), good);
        assert_eq!(fixture.lock_text(), lock);
    }
    fs::remove_file(&path).unwrap();
    fixture.resolve().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), good);
}

/// The digest of a known tree, so that every platform and version computes the same value. It
/// equals the lock v2 checksum of the same commit.
#[test]
fn the_checksum_is_the_same_on_every_platform() {
    let fixture = Fixture::new("digest");
    let repo = fixture.repo();
    fs::write(
        repo.join(MANIFEST_FILE),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(repo.join("src/lib.avo"), "pub fn value() -> i64 { 1 }\n").unwrap();
    fs::write(repo.join("build.sh"), "#!/bin/sh\n").unwrap();
    fs::write(repo.join("src.txt"), "sorts before src/\r\n").unwrap();
    git_fixture_run(&repo, &["-c", "core.autocrlf=false", "add", "."]);
    git_fixture_run(&repo, &["update-index", "--chmod=+x", "build.sh"]);
    git_fixture_run(&repo, &["commit", "--quiet", "-m", "digest"]);
    fixture.tag("v0.1.0");
    let workspace = fixture.resolve().unwrap();
    let mut expected = crate::Sha256::new();
    expected.update(b"AVOCET-GIT-SOURCE\0v2\0");
    for (path, executable, content) in [
        (
            "Avocet.toml",
            0,
            "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
        ),
        ("build.sh", 1, "#!/bin/sh\n"),
        ("src.txt", 0, "sorts before src/\r\n"),
        ("src/lib.avo", 0, "pub fn value() -> i64 { 1 }\n"),
    ] {
        crate::hash_source_entry(
            &mut expected,
            path.as_bytes(),
            executable,
            content.as_bytes(),
        );
    }
    assert_eq!(
        dep(&workspace).checksum,
        format!("sha256:{}", expected.finalize_hex())
    );
    drop(workspace);
    let offline = resolve_workspace_with_policy(&fixture.manifest(), true, true).unwrap();
    assert_eq!(dep(&offline).checksum, fixture.locked_entry().checksum);
}

#[test]
fn edited_lock_entries_are_not_trusted() {
    let fixture = Fixture::new("edited");
    let rev = fixture.release("0.1.0");
    fixture.resolve().unwrap();
    let good = fixture.lock_text();
    let checksum = fixture.locked_entry().checksum;
    let expect = |text: &str, policy: (bool, bool), code: &str| {
        fs::write(fixture.lock_path(), text).unwrap();
        let error =
            resolve_workspace_with_policy(&fixture.manifest(), policy.0, policy.1).unwrap_err();
        assert!(error.contains(code), "{policy:?} {code}: {error}");
        assert_eq!(fixture.lock_text(), text);
    };
    let all = [(false, false), (true, false), (false, true), (true, true)];
    for (from, to) in [
        ("tag = \"v0.1.0\"\n", ""),
        ("tag = \"v0.1.0\"", "tag = \"../../v0.1.0\""),
        (&*format!("rev = \"{rev}\"\n"), ""),
        (&*format!("rev = \"{rev}\""), "rev = \"--upload-pack=x\""),
    ] {
        for policy in all {
            expect(&good.replace(from, to), policy, "LOCK_INVALID");
        }
    }
    for bad in ["", "sha256:not-valid"] {
        let text = good.replace(&checksum, bad);
        for policy in &all[1..] {
            expect(&text, *policy, "LOCK_OUT_OF_DATE");
        }
        // Online resolution computes it again for the same commit.
        fixture.resolve().unwrap();
        assert_eq!(fixture.lock_text(), good);
    }
    let other = good.replace(&checksum, &format!("sha256:{}", "0".repeat(64)));
    expect(&other, (false, false), "SOURCE_INTEGRITY");
    expect(&other, (false, true), "SOURCE_UNAVAILABLE");
    let version = good.replacen("version = \"0.1.0\"", "version = \"0.9.0\"", 2);
    for policy in &all[1..] {
        expect(&version, *policy, "LOCK_OUT_OF_DATE");
    }
    fs::remove_file(fixture.lock_path()).unwrap();
    for policy in [(true, false), (true, true)] {
        let error =
            resolve_workspace_with_policy(&fixture.manifest(), policy.0, policy.1).unwrap_err();
        assert!(error.contains("LOCK_OUT_OF_DATE"), "{error}");
    }
    assert!(!fixture.lock_path().exists());
}

#[test]
fn a_changed_declaration_needs_the_network() {
    let fixture = Fixture::new("redeclared");
    fixture.release("0.1.0");
    fixture.release("0.2.0");
    fixture.resolve().unwrap();
    let lock = fixture.lock_text();
    fixture.declare(", tag = \"v0.1.0\"");
    for (locked, offline, code) in [
        (true, false, "LOCK_OUT_OF_DATE"),
        (false, true, "SOURCE_UNAVAILABLE"),
        (true, true, "LOCK_OUT_OF_DATE"),
    ] {
        let error =
            resolve_workspace_with_policy(&fixture.manifest(), locked, offline).unwrap_err();
        assert!(error.starts_with(code), "{error}");
        assert_eq!(fixture.lock_text(), lock);
    }
    fixture.resolve().unwrap();
    assert_eq!(fixture.locked().0, "v0.1.0");
    // The same tag of a fork replaces the source in the same folder.
    let fork = fixture.root.join("fork");
    git_fixture_run(&fixture.root, &["clone", "--quiet", &fixture.url(), "fork"]);
    let manifest = fs::read_to_string(fixture.manifest())
        .unwrap()
        .replace(&fixture.url(), &fork.to_string_lossy().replace('\\', "/"));
    fs::write(fixture.manifest(), manifest).unwrap();
    fixture.resolve().unwrap();
    assert!(fixture.locked_entry().source.ends_with("/fork"));
    let metadata = fs::read_to_string(fixture.deps("metadata/dep@v0.1.0.toml")).unwrap();
    assert!(metadata.contains("/fork\""), "{metadata}");
}

#[test]
fn lock_v2_is_migrated_without_changing_the_commit() {
    let fixture = Fixture::new("v2");
    let first = fixture.release("0.1.0");
    fixture.release("0.2.0");
    fixture.declare(", tag = \"v0.1.0\"");
    fixture.resolve().unwrap();
    let current = fixture.lock_text();
    let checksum = fixture.locked_entry().checksum;
    for (extra, reference) in [(", tag = \"v0.1.0\"", "#v0.1.0"), ("", "")] {
        fixture.declare(extra);
        fixture.write_old_lock(2, reference, Some(&first), &checksum);
        let old = fixture.lock_text();
        for (locked, offline) in [(true, false), (false, true), (true, true)] {
            let error =
                resolve_workspace_with_policy(&fixture.manifest(), locked, offline).unwrap_err();
            assert!(error.starts_with("LOCK_OUT_OF_DATE"), "{error}");
            assert_eq!(fixture.lock_text(), old);
        }
        fixture.resolve().unwrap();
        assert_eq!(fixture.locked(), ("v0.1.0".to_owned(), first.clone()));
        assert_eq!(fixture.locked_entry().checksum, checksum);
    }
    assert!(current.contains(&checksum));
    // The format alone is not a change of the package.
    fixture.declare(", tag = \"v0.1.0\"");
    fixture.write_old_lock(2, "#v0.1.0", Some(&first), &checksum);
    let (_, changes) = update_dependencies(&fixture.manifest(), &[], false).unwrap();
    assert!(changes.iter().all(|c| c.name != "dep"), "{changes:?}");

    // A commit between releases has no tag to record.
    let untagged = fixture.commit("0.2.0", "// untagged\n");
    fixture.release("0.3.0");
    fixture.declare("");
    fixture.write_old_lock(2, "", Some(&untagged), &checksum);
    let old = fixture.lock_text();
    let error = fixture.resolve().unwrap_err();
    assert!(error.starts_with("LOCK_OUT_OF_DATE"), "{error}");
    assert!(error.contains("avocet pkg update dep"), "{error}");
    assert_eq!(fixture.lock_text(), old);
    fixture.update(&["dep"]).unwrap();
    assert_eq!(fixture.locked().0, "v0.3.0");
}

#[test]
fn lock_v1_recovers_its_commit_or_asks_for_an_update() {
    let fixture = Fixture::new("v1");
    let first = fixture.release("0.1.0");
    let second = fixture.release("0.2.0");
    for (extra, reference) in [("", ""), (", tag = \"v0.1.0\"", "#v0.1.0")] {
        fixture.declare(extra);
        fixture.write_old_lock(1, reference, Some(&first), "sha256:legacy");
        let old = fixture.lock_text();
        let offline = resolve_workspace_with_policy(&fixture.manifest(), false, true);
        assert!(offline.unwrap_err().starts_with("LOCK_OUT_OF_DATE"));
        assert_eq!(fixture.lock_text(), old);
        fixture.resolve().unwrap();
        assert_eq!(fixture.locked(), ("v0.1.0".to_owned(), first.clone()));
        assert!(is_valid_sha256_digest(&fixture.locked_entry().checksum));
        fs::remove_file(fixture.lock_path()).unwrap();
        remove_dir_all_force(&fixture.app().join(".avocet"));

        fixture.write_old_lock(1, reference, None, "sha256:legacy");
        let old = fixture.lock_text();
        let error = fixture.resolve().unwrap_err();
        assert!(error.starts_with("LOCK_V1_RECOVERY_REQUIRED"), "{error}");
        assert!(error.contains("avocet pkg update dep"), "{error}");
        assert_eq!(fixture.lock_text(), old);
    }
    // The commit is gone.
    fixture.write_old_lock(1, "#v0.1.0", Some(&"f".repeat(40)), "sha256:legacy");
    let error = fixture.resolve().unwrap_err();
    assert!(error.starts_with("LOCK_V1_RECOVERY_REQUIRED"), "{error}");
    fixture.update(&["dep"]).unwrap();
    assert_eq!(fixture.locked(), ("v0.1.0".to_owned(), first));
    fixture.declare("");
    fixture.write_old_lock(1, "", None, "sha256:legacy");
    fixture.update(&[]).unwrap();
    assert_eq!(fixture.locked(), ("v0.2.0".to_owned(), second));
}

#[test]
fn a_snapshot_in_use_is_not_replaced() {
    let fixture = Fixture::new("in_use");
    fixture.release("0.1.0");
    fixture.resolve().unwrap();
    let lock = fixture.lock_text();
    let mut holder = fixture.child("hold").spawn().unwrap();
    while !fixture.app().join("held").exists() {
        assert!(holder.try_wait().unwrap().is_none(), "holder ended early");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    fixture.commit("0.1.0", "// moved\n");
    fixture.tag("v0.1.0");
    let error = fixture.update(&["dep"]).unwrap_err();
    assert!(error.starts_with("SNAPSHOT_IN_USE"), "{error}");
    assert_eq!(fixture.lock_text(), lock);
    assert_eq!(fixture.source("v0.1.0"), "// 0.1.0\n");
    assert_eq!(fs::read_dir(fixture.deps("staging")).unwrap().count(), 0);
    // Another reader and another release do not wait.
    fixture.resolve().unwrap();
    fixture.release("0.2.0");
    fixture.update(&["dep"]).unwrap();
    assert_eq!(fixture.locked().0, "v0.2.0");
    // The system releases the lock of a killed process.
    holder.kill().unwrap();
    holder.wait().unwrap();
    fs::write(fixture.lock_path(), &lock).unwrap();
    fixture.declare(", tag = \"v0.1.0\"");
    fixture.update(&["dep"]).unwrap();
    assert_eq!(fixture.source("v0.1.0"), "// moved\n");
}

#[test]
fn a_replacement_survives_a_crash_at_every_step() {
    for point in [
        "snapshot-lock-committed",
        "snapshot-metadata-removed",
        "snapshot-old-moved",
        "snapshot-new-moved",
        "snapshot-published",
    ] {
        let fixture = Fixture::new(point);
        fixture.release("0.1.0");
        fixture.resolve().unwrap();
        let second = fixture.commit("0.1.0", "// moved\n");
        fixture.tag("v0.1.0");
        let status = fixture
            .child("accept")
            .env("AVOCET_TEST_CRASH_TXN", point)
            .status()
            .unwrap();
        assert!(!status.success(), "no crash at {point}");
        assert_eq!(fixture.locked().1, second, "{point}");
        let offline = resolve_workspace_with_policy(&fixture.manifest(), false, true);
        if point == "snapshot-published" {
            offline.unwrap();
        } else {
            let error = offline.unwrap_err();
            assert!(error.starts_with("SOURCE_UNAVAILABLE"), "{point}: {error}");
        }
        assert_eq!(fs::read_dir(fixture.deps("staging")).unwrap().count(), 0);
        fixture.resolve().unwrap();
        assert_eq!(fixture.source("v0.1.0"), "// moved\n", "{point}");
        assert_eq!(fixture.locked().1, second, "{point}");
    }
}

/// Packages inside a fetched repository, and dependencies of dependencies.
#[test]
fn transitive_and_nested_packages_resolve_from_the_published_paths() {
    let fixture = Fixture::new("nested");
    let repo = fixture.repo();
    let base = fixture.root.join("base");
    git_fixture(&base);
    fs::create_dir_all(base.join("src")).unwrap();
    fs::write(base.join(MANIFEST_FILE), "[package]\nname = \"base\"\n").unwrap();
    fs::write(base.join("src/lib.avo"), "// base\n").unwrap();
    git_fixture_run(&base, &["add", "."]);
    git_fixture_run(&base, &["commit", "--quiet", "-m", "base"]);
    git_fixture_run(&base, &["tag", "0.1.0"]);
    fs::create_dir_all(repo.join("inner/src")).unwrap();
    fs::write(
        repo.join("inner/Avocet.toml"),
        "[package]\nname = \"inner\"\n",
    )
    .unwrap();
    fs::write(repo.join("inner/src/lib.avo"), "// inner\n").unwrap();
    fs::write(
        repo.join(MANIFEST_FILE),
        format!(
            "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n\n[dependencies]\ninner = {{ path = \"inner\" }}\nbase = {{ git = \"{}\" }}\n",
            base.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    fs::write(repo.join("src/lib.avo"), "// dep\n").unwrap();
    git_fixture_run(&repo, &["add", "."]);
    git_fixture_run(&repo, &["commit", "--quiet", "-m", "nested"]);
    fixture.tag("v0.1.0");
    let fetched = fixture.resolve().unwrap();
    let lock = fixture.lock_text();
    assert!(
        lock.contains("source = \"path:.avocet/deps/snapshots/dep@v0.1.0/inner\""),
        "{lock}"
    );
    let paths = |workspace: &ResolvedWorkspace| -> Vec<_> {
        workspace
            .packages
            .iter()
            .map(|p| (p.manifest_path.clone(), p.entry_file.clone()))
            .collect()
    };
    assert!(paths(&fetched).iter().all(|(_, entry)| entry.is_file()));
    for (locked, offline) in [(false, false), (true, false), (false, true), (true, true)] {
        let cached = resolve_workspace_with_policy(&fixture.manifest(), locked, offline).unwrap();
        assert_eq!(paths(&cached), paths(&fetched));
        assert_eq!(fixture.lock_text(), lock);
    }
}

#[test]
fn one_package_from_two_sources_is_a_conflict() {
    let fixture = Fixture::new("conflict");
    fixture.release("0.1.0");
    fixture.release("0.2.0");
    let lib = fixture.app().join("lib");
    fs::create_dir_all(lib.join("src")).unwrap();
    fs::write(lib.join("src/lib.avo"), "// lib\n").unwrap();
    git_fixture_run(&fixture.root, &["clone", "--quiet", &fixture.url(), "fork"]);
    let fork = fixture
        .root
        .join("fork")
        .to_string_lossy()
        .replace('\\', "/");
    fs::write(
        fixture.manifest(),
        format!(
            "[package]\nname = \"app\"\n\n[dependencies]\ndep = {{ git = \"{}\", tag = \"v0.1.0\" }}\nlib = {{ path = \"lib\" }}\n",
            fixture.url()
        ),
    )
    .unwrap();
    for (url, tag) in [(fixture.url(), "v0.2.0"), (fork, "v0.1.0")] {
        fs::write(
            lib.join(MANIFEST_FILE),
            format!(
                "[package]\nname = \"lib\"\n\n[dependencies]\ndep = {{ git = \"{url}\", tag = \"{tag}\" }}\n"
            ),
        )
        .unwrap();
        let error = fixture.resolve().unwrap_err();
        assert!(error.contains("conflicting package 'dep'"), "{error}");
        assert!(!fixture.lock_path().exists());
        // Nothing of a failed resolution is published.
        assert!(!fixture.deps("snapshots/dep@v0.1.0").exists());
    }
    // A declaration without a tag can select the tag that another one declares.
    fs::write(
        lib.join(MANIFEST_FILE),
        format!(
            "[package]\nname = \"lib\"\n\n[dependencies]\ndep = {{ git = \"{}\" }}\n",
            fixture.url()
        ),
    )
    .unwrap();
    fs::write(
        fixture.manifest(),
        format!(
            "[package]\nname = \"app\"\n\n[dependencies]\ndep = {{ git = \"{}\", tag = \"v0.2.0\" }}\nlib = {{ path = \"lib\" }}\n",
            fixture.url()
        ),
    )
    .unwrap();
    fixture.resolve().unwrap();
    assert_eq!(fixture.locked().0, "v0.2.0");
}

#[test]
fn an_editor_reads_the_cache_without_writing() {
    let fixture = Fixture::new("editor");
    fixture.release("0.1.0");
    let editor = || resolve_workspace_offline(&fixture.manifest()).unwrap();
    assert!(editor().package_by_name("dep").is_none());
    assert!(!fixture.app().join(".avocet").exists());
    fixture.resolve().unwrap();
    let list = || {
        let mut entries: Vec<_> = ["snapshots", "metadata", "staging"]
            .iter()
            .flat_map(|dir| fs::read_dir(fixture.deps(dir)).unwrap())
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.path(), entry.metadata().unwrap().modified().unwrap())
            })
            .collect();
        entries.sort();
        entries
    };
    let before = list();
    let lock = fixture.lock_text();
    let workspace = editor();
    assert!(dep(&workspace).checksum.is_empty());
    assert!(workspace.snapshots.are_current());
    assert_eq!(list(), before);
    assert_eq!(fixture.lock_text(), lock);

    // A server that keeps the workspace but not its locks does not block a replacement.
    fixture.commit("0.1.0", "// moved\n");
    fixture.tag("v0.1.0");
    let error = fixture.update(&["dep"]).unwrap_err();
    assert!(error.starts_with("SNAPSHOT_IN_USE"), "{error}");
    let mut kept = workspace;
    drop(kept.snapshots.take_guards());
    fixture.update(&["dep"]).unwrap();
    let guards = kept.snapshots.lock();
    assert!(!kept.snapshots.are_current());
    fixture.tag("v0.1.0");
    fixture.commit("0.1.0", "// moved again\n");
    fixture.tag("v0.1.0");
    let error = fixture.update(&["dep"]).unwrap_err();
    assert!(error.starts_with("SNAPSHOT_IN_USE"), "{error}");
    drop(guards);
    fixture.update(&["dep"]).unwrap();
    assert_eq!(fixture.source("v0.1.0"), "// moved again\n");
}

#[test]
fn concurrent_commands_share_one_snapshot() {
    let fixture = Fixture::new("concurrent");
    fixture.release("0.1.0");
    let mut children: Vec<_> = (0..4)
        .map(|_| fixture.child("resolve").spawn().unwrap())
        .collect();
    for child in &mut children {
        assert!(child.wait().unwrap().success());
    }
    fixture.resolve().unwrap();
    assert_eq!(fs::read_dir(fixture.deps("snapshots")).unwrap().count(), 1);
}
