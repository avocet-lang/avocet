use std::path::PathBuf;

use super::*;
use crate::snapshot::remove_dir_all_force;

pub(crate) fn git_fixture(repo: &Path) {
    fs::create_dir_all(repo).unwrap();
    let output = git_command()
        .args(["init", "--quiet", "--initial-branch=main"])
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(output.status.success(), "git init: {output:?}");
    for (key, value) in [("user.email", "ci@avocet.dev"), ("user.name", "Avocet CI")] {
        let output = git_command()
            .args(["-C"])
            .arg(repo)
            .args(["config", key, value])
            .output()
            .unwrap();
        assert!(output.status.success(), "git config: {output:?}");
    }
}

pub(crate) fn git_fixture_run(repo: &Path, args: &[&str]) -> String {
    let output = git_command()
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[test]
fn git_config_environment_child() {
    if std::env::var_os("AVOCET_TEST_GIT_CONFIG_ENV").is_none() {
        return;
    }
    let output = git_command()
        .args(["config", "--get", "alias.codex-injected"])
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "Git config environment was inherited"
    );
}

#[cfg(unix)]
#[test]
fn git_stderr_redaction_child() {
    let Ok(root) = std::env::var("AVOCET_TEST_GIT_REDACTION_ROOT") else {
        return;
    };
    assert!(!root.is_empty());
    let error = remote_release_tags("https://example.test/repository.git").unwrap_err();
    assert!(
        !error.contains("super-secret-token"),
        "Git stderr leaked: {error}"
    );
    assert!(error.contains("omitted to protect credentials"));
}

#[test]
fn git_command_ignores_system_global_and_environment_config() {
    let root = std::env::temp_dir().join(format!("avocet_git_env_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let global = root.join("global.conf");
    let system = root.join("system.conf");
    fs::write(&global, b"[alias]\n\tcodex-injected = status\n").unwrap();
    fs::write(&system, b"[alias]\n\tcodex-injected = status\n").unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "git::tests::git_config_environment_child",
            "--nocapture",
        ])
        .env("AVOCET_TEST_GIT_CONFIG_ENV", "1")
        .env("GIT_CONFIG_GLOBAL", &global)
        .env("GIT_CONFIG_SYSTEM", &system)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "alias.codex-injected")
        .env("GIT_CONFIG_VALUE_0", "status")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    #[cfg(windows)]
    {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "git::tests::git_config_environment_child",
                "--nocapture",
            ])
            .env("AVOCET_TEST_GIT_CONFIG_ENV", "1")
            .env("Git_Config_Count", "1")
            .env("Git_Config_Key_0", "alias.codex-injected")
            .env("Git_Config_Value_0", "status")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mixed-case Git environment was inherited");
    }
    let _ = fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn git_stderr_is_not_forwarded_to_diagnostics() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("avocet_git_redact_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let fake_git = root.join("git");
    fs::write(
        &fake_git,
        "#!/bin/sh\necho 'fatal: https://super-secret-token@example.test' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&fake_git, fs::Permissions::from_mode(0o755)).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "git::tests::git_stderr_redaction_child",
            "--nocapture",
        ])
        .env("AVOCET_TEST_GIT_REDACTION_ROOT", &root)
        .env("PATH", &root)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn git_transport_validation_rejects_helpers_and_embedded_https_credentials() {
    assert!(validate_git_source("ext::sh -c echo unsafe").is_err());
    assert!(validate_git_source("file:///tmp/repo.git").is_err());
    assert!(validate_git_source("http://example.test/repo.git").is_err());
    assert!(validate_git_source("https://token@example.test/repo.git").is_err());
    assert!(validate_git_source("https://example.test/repo.git").is_ok());
    assert!(validate_git_source("ssh://git@example.test/repo.git").is_ok());
    assert_eq!(
        sanitize_git_url("ssh://git@example.test/repo.git"),
        "ssh://example.test/repo.git"
    );
    assert_eq!(
        sanitize_git_url("git@example.test:group/repo.git"),
        "example.test:group/repo.git"
    );
}

#[test]
fn git_source_paths_reject_root_escape_forms() {
    for path in [
        "../outside.avo",
        "src/../../outside.avo",
        "/outside.avo",
        "\\outside.avo",
        "C:/outside.avo",
        "C:\\outside.avo",
        "C:outside.avo",
        "\\\\server\\share\\file.avo",
        "\\\\?\\C:\\outside.avo",
        "\\\\.\\C:\\outside.avo",
        "src/\0file.avo",
        "src\\..\\outside.avo",
    ] {
        let error = validate_git_source_relative_path(path).unwrap_err();
        assert!(error.contains("escapes package root"), "{path}: {error}");
    }
    assert_eq!(
        validate_git_source_relative_path("src/nested/lib.avo").unwrap(),
        Path::new("src/nested/lib.avo")
    );
    assert!(validate_git_source_relative_path("src/main.avo").is_ok());
    assert!(validate_git_source_relative_path("lib/numeric/math.avo").is_ok());
    #[cfg(windows)]
    for path in ["src/file:stream", "src/file::$DATA", "src/C:escape"] {
        assert!(validate_git_source_relative_path(path).is_err(), "{path}");
    }
}

#[cfg(windows)]
#[test]
fn git_tree_alternate_data_stream_is_rejected_before_materialization() {
    use std::process::Stdio;

    let root = std::env::temp_dir().join(format!("avocet_git_ads_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let repo = root.join("repo");
    git_fixture(&repo);
    fs::write(repo.join("blob"), b"stream content").unwrap();
    let blob = git_fixture_run(&repo, &["hash-object", "-w", "blob"]);
    let tree = |input: String| {
        let mut child = git_command()
            .arg("-C")
            .arg(&repo)
            .arg("mktree")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "git mktree: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let child_tree = tree(format!("100644 blob {blob}\tfile:stream\n"));
    let root_tree = tree(format!("040000 tree {child_tree}\tsrc\n"));
    let commit = git_fixture_run(&repo, &["commit-tree", &root_tree, "-m", "ADS fixture"]);
    let snapshot = root.join("snapshot");
    let error = materialize_commit(&repo, &commit, &snapshot).unwrap_err();
    assert!(error.contains("escapes package root"), "{error}");
    assert!(!snapshot.join("src/file").exists());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn git_materialization_rejects_lfs_and_submodule_objects() {
    let root = std::env::temp_dir().join(format!("avocet_git_unsupported_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let lfs_repo = root.join("lfs");
    git_fixture(&lfs_repo);
    fs::create_dir_all(lfs_repo.join("src")).unwrap();
    fs::write(
        lfs_repo.join("src/payload.bin"),
        b"version https://git-lfs.github.com/spec/v1\noid sha256:abcd\nsize 1\n",
    )
    .unwrap();
    git_fixture_run(&lfs_repo, &["add", "."]);
    git_fixture_run(&lfs_repo, &["commit", "--quiet", "-m", "LFS pointer"]);
    let lfs_rev = git_fixture_run(&lfs_repo, &["rev-parse", "HEAD"]);
    let lfs_error = materialize_commit(&lfs_repo, &lfs_rev, &root.join("lfs-stage")).unwrap_err();
    assert!(lfs_error.contains("Git LFS"));

    let parent_repo = root.join("parent");
    let nested_repo = root.join("nested");
    git_fixture(&nested_repo);
    fs::write(nested_repo.join("file"), b"nested\n").unwrap();
    git_fixture_run(&nested_repo, &["add", "."]);
    git_fixture_run(&nested_repo, &["commit", "--quiet", "-m", "nested"]);
    let nested_rev = git_fixture_run(&nested_repo, &["rev-parse", "HEAD"]);
    git_fixture(&parent_repo);
    git_fixture_run(
        &parent_repo,
        &["fetch", nested_repo.to_str().unwrap(), &nested_rev],
    );
    let cacheinfo = format!("160000,{nested_rev},nested-module");
    git_fixture_run(
        &parent_repo,
        &["update-index", "--add", "--cacheinfo", &cacheinfo],
    );
    git_fixture_run(&parent_repo, &["commit", "--quiet", "-m", "submodule"]);
    let parent_rev = git_fixture_run(&parent_repo, &["rev-parse", "HEAD"]);
    let submodule_error =
        materialize_commit(&parent_repo, &parent_rev, &root.join("parent-stage")).unwrap_err();
    assert!(submodule_error.contains("submodules"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn git_materialization_rejects_symlinks() {
    let root = std::env::temp_dir().join(format!("avocet_git_symlink_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    git_fixture(&root);
    fs::write(root.join("target"), b"target").unwrap();
    let oid = git_fixture_run(&root, &["hash-object", "-w", "target"]);
    let entry = format!("120000,{oid},link");
    git_fixture_run(&root, &["update-index", "--add", "--cacheinfo", &entry]);
    git_fixture_run(&root, &["commit", "--quiet", "-m", "symlink"]);
    let rev = git_fixture_run(&root, &["rev-parse", "HEAD"]);
    let error = materialize_commit(&root, &rev, &root.join("stage")).unwrap_err();
    assert!(error.contains("symlinks"));
    let _ = fs::remove_dir_all(root);
}

fn test_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("avocet_{name}_{}", std::process::id()));
    remove_dir_all_force(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn commit_file(repo: &Path, content: &str) -> String {
    fs::write(repo.join("file.txt"), content).unwrap();
    git_fixture_run(repo, &["add", "."]);
    git_fixture_run(repo, &["commit", "--quiet", "-m", content]);
    git_fixture_run(repo, &["rev-parse", "HEAD"])
}

#[test]
fn remote_tags_are_release_tags_with_peeled_commits() {
    let root = test_root("git_tags");
    let repo = root.join("repo");
    git_fixture(&repo);
    let first = commit_file(&repo, "first");
    git_fixture_run(&repo, &["tag", "v0.1.0"]);
    git_fixture_run(&repo, &["tag", "latest"]);
    git_fixture_run(&repo, &["tag", "release/1.0.0"]);
    let second = commit_file(&repo, "second");
    git_fixture_run(&repo, &["tag", "-a", "0.2.0", "-m", "annotated"]);
    let url = repo.to_string_lossy();
    let tags = remote_release_tags(&url).unwrap();
    let expected = [("0.2.0", &second), ("v0.1.0", &first)];
    assert_eq!(
        tags,
        expected
            .into_iter()
            .map(|(tag, rev)| (tag.to_owned(), rev.clone()))
            .collect()
    );
    let empty = root.join("empty");
    fs::create_dir_all(&empty).unwrap();
    let error = remote_release_tags(&empty.to_string_lossy()).unwrap_err();
    assert!(error.contains("not a git repository"), "{error}");
    remove_dir_all_force(&root);
}

/// Protocol version 0 refuses a request for a commit that no ref names, as some servers do.
#[test]
fn a_commit_is_fetched_alone_or_through_refs() {
    let root = test_root("git_fetch");
    let repo = root.join("repo");
    git_fixture(&repo);
    let tagged = commit_file(&repo, "tagged");
    git_fixture_run(&repo, &["tag", "v0.1.0"]);
    let inner = commit_file(&repo, "inner");
    let head = commit_file(&repo, "head");
    // Another Git process may remove such a file at any time, so it must not be copied.
    fs::write(repo.join(".git/objects/maintenance.lock"), "").unwrap();
    let url = repo.to_string_lossy().into_owned();
    let mut count = 0;
    let mut fetch = |url: &str, rev: &str, tag_names_rev: bool, config: &[&str]| {
        count += 1;
        let target = root.join(format!("fetched-{count}"));
        fetch_commit(&target, url, rev, "v0.1.0", tag_names_rev, config).map(|()| {
            let commits = git_fixture_run(&target, &["rev-list", "--count", "--all"]);
            let tree = materialize_commit(&target, rev, &root.join(format!("tree-{count}")));
            assert_eq!(tree.unwrap().files.len(), 1);
            commits
        })
    };
    let refuse = ["protocol.version=0"];
    // No ref is created when the commit itself can be requested.
    assert_eq!(fetch(&url, &inner, false, &[]).unwrap(), "0");
    assert_eq!(fetch(&url, &tagged, true, &refuse).unwrap(), "0");
    // Behind every ref, because no ref names the commit.
    assert_eq!(fetch(&url, &inner, false, &refuse).unwrap(), "3");
    // A tag that moved does not deliver another commit.
    assert_eq!(fetch(&url, &inner, true, &refuse).unwrap(), "3");
    let missing = "f".repeat(40);
    for config in [&[][..], &refuse] {
        let error = fetch(&url, &missing, true, config).unwrap_err();
        assert!(error.starts_with("SOURCE_UNAVAILABLE: commit"), "{error}");
    }

    let shallow = root.join("shallow");
    let address = format!("file://{}", url.replace('\\', "/"));
    git_fixture_run(
        &root,
        &["clone", "--quiet", "--depth=1", &address, "shallow"],
    );
    let shallow_url = shallow.to_string_lossy().into_owned();
    assert!(fetch(&shallow_url, &head, false, &[]).is_ok());
    assert!(fetch(&shallow_url, &head, false, &refuse).is_ok());
    remove_dir_all_force(&root);
}

#[test]
fn executable_files_and_binary_content_are_kept() {
    let root = test_root("git_materialize");
    let repo = root.join("repo");
    git_fixture(&repo);
    fs::create_dir_all(repo.join("bin")).unwrap();
    fs::write(repo.join("bin/run.sh"), "#!/bin/sh\n").unwrap();
    fs::write(repo.join("data.bin"), [0, 13, 10, 10, 255]).unwrap();
    fs::write(repo.join("empty"), "").unwrap();
    git_fixture_run(&repo, &["-c", "core.autocrlf=false", "add", "."]);
    git_fixture_run(&repo, &["update-index", "--chmod=+x", "bin/run.sh"]);
    git_fixture_run(&repo, &["commit", "--quiet", "-m", "files"]);
    let rev = git_fixture_run(&repo, &["rev-parse", "HEAD"]);
    let target = root.join("tree");
    let tree = materialize_commit(&repo, &rev, &target).unwrap();
    assert_eq!(
        tree.files.iter().collect::<Vec<_>>(),
        ["bin/run.sh", "data.bin", "empty"]
    );
    assert_eq!(tree.executables.iter().collect::<Vec<_>>(), ["bin/run.sh"]);
    assert_eq!(
        fs::read(target.join("data.bin")).unwrap(),
        [0, 13, 10, 10, 255]
    );
    assert_eq!(fs::read(target.join("empty")).unwrap(), b"");
    remove_dir_all_force(&root);
}
