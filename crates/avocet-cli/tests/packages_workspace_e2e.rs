use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_workspace_dir(label: &str) -> PathBuf {
    let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("avocet_w30_{label}_{pid}_{seq}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp workspace dir");
    dir
}

fn avocet_bin() -> &'static str {
    env!("CARGO_BIN_EXE_avocet")
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write test file");
}

#[test]
fn manifest_run_links_builtin_and_project_calls() {
    let root = temp_workspace_dir("builtin_calls");
    let manifest = root.join("Avocet.toml");
    write_file(
        &manifest,
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"main.avo\"\n",
    );
    write_file(
        &root.join("helper.avo"),
        "pub fn answer() -> i64 { return 42 }\n",
    );
    write_file(
        &root.join("main.avo"),
        r#"use helper

async fn main() {
    std.io.eprintln(std.path.file_name("src/main.avo") ?? "missing name")
    let pool = std.arena.Pool.new<i64>()
    let answer = await task.scope(|scope| helper.answer())
    println(answer + pool.len)
}
"#,
    );

    let output = Command::new(avocet_bin())
        .args(["run", "--manifest-path"])
        .arg(&manifest)
        .output()
        .expect("run package");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "42");
    assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), "main.avo");
}

/// MIR turns `time.sec`, `time.ms`, `time.us` and `time.ns` into arithmetic, so a module object
/// must not import them. A project module with functions of the same names is still linked.
#[test]
fn duration_units_in_a_module_link_in_each_native_profile() {
    let root = temp_workspace_dir("duration_units");
    write_file(
        &root.join("Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"main.avo\"\n",
    );
    write_file(
        &root.join("clock.avo"),
        "pub fn ns(x: i64) -> i64 { return x + 1 }\npub fn sec(x: i64) -> i64 { return x + 2 }\n",
    );
    write_file(
        &root.join("worker.avo"),
        r#"use std.time
use clock

pub fn show(x: i64) -> str { return time.ns(x).to_str() }
pub fn wait(x: i64) { time.sleep(time.ns(x)) }
pub fn total(x: i64) -> i64 {
    return (time.sec(x) + time.ms(x) + time.us(x) + time.ns(x)).as_nanos()
}
pub fn own(x: i64) -> i64 { return clock.ns(x) * 100 + clock.sec(x) }
"#,
    );
    write_file(
        &root.join("main.avo"),
        "use worker\n\nfn main() {\n    println(worker.show(42))\n    worker.wait(0)\n    \
         println(worker.total(2))\n    println(worker.own(4))\n}\n",
    );
    let exe = root.join(format!("app{}", std::env::consts::EXE_SUFFIX));
    for flags in [&[][..], &["--release"][..]] {
        let build = Command::new(avocet_bin())
            .current_dir(&root)
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("build package");
        assert!(build.status.success(), "{flags:?}: {build:?}");
        let run = Command::new(&exe).output().expect("run executable");
        assert!(run.status.success(), "{flags:?}: {run:?}");
        let stdout = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        assert_eq!(stdout, "42ns\n2002002002\n506\n", "{flags:?}");
    }
}

/// A missing path must not fall back to the package of a parent directory.
#[test]
fn missing_paths_are_reported_instead_of_using_the_enclosing_package() {
    let root = temp_workspace_dir("missing_paths");
    let manifest = root.join("Avocet.toml");
    let manifest_text = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"main.avo\"\n";
    write_file(&manifest, manifest_text);
    write_file(
        &root.join("main.avo"),
        "fn main() {\n    println(\"ran {std.env.args().len}\")\n}\n",
    );
    fs::create_dir_all(root.join("sub")).unwrap();
    let avocet = |args: &[&str]| {
        Command::new(avocet_bin())
            .args(args)
            .current_dir(&root)
            .output()
            .expect("run avocet")
    };

    let missing: &[&[&str]] = &[
        &["run", "sub/nosuch"],
        &["run", "sub/nosuch", "--", "arg"],
        &["run", "--manifest-path", "nosuch/Avocet.toml"],
        &["check", "sub/nosuch"],
        &["check", "--target", "wasm32-wasip2", "sub/nosuch"],
        &["build", "sub/nosuch"],
        &["test", "sub/nosuch"],
        &["doc", "sub/nosuch"],
        &[
            "pkg",
            "remove",
            "dep",
            "--manifest-path",
            "nosuch/Avocet.toml",
        ],
        &[
            "pkg",
            "publish",
            "--registry",
            "registry",
            "--manifest-path",
            "nosuch",
        ],
    ];
    for args in missing {
        let out = avocet(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let path = args.iter().find(|arg| arg.contains("nosuch")).unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert_eq!(
            stderr.trim(),
            format!("error: path '{path}' does not exist"),
            "{args:?}"
        );
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
    }
    assert_eq!(fs::read_to_string(&manifest).unwrap(), manifest_text);
    assert!(!root.join("target").exists() && !root.join("registry").exists());

    // A missing source file already failed on its own path.
    for command in ["run", "check", "build", "test"] {
        let out = avocet(&[command, "sub/nosuch.avo"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{command}: {out:?}");
        assert!(stderr.contains("sub/nosuch.avo"), "{command}: {stderr}");
    }

    // An omitted path and an existing directory still select the enclosing package.
    for args in [&["run", "--", "arg"][..], &["run", "."], &["run", "sub"]] {
        let out = avocet(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).starts_with("ran "),
            "{args:?}: {out:?}"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn pkg_init_add_lock_tree_and_determinism() {
    let root = temp_workspace_dir("init_add_lock");
    let lib_dir = root.join("geom");
    let app_dir = root.join("demo");

    // 1. Initialize library and binary packages via `avocet pkg init`.
    let out_lib = Command::new(avocet_bin())
        .args(["pkg", "init"])
        .arg(&lib_dir)
        .args(["--name", "geom", "--lib"])
        .output()
        .expect("run avocet pkg init --lib");
    assert!(
        out_lib.status.success(),
        "pkg init --lib failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out_lib.stdout),
        String::from_utf8_lossy(&out_lib.stderr)
    );
    assert!(lib_dir.join("Avocet.toml").is_file());
    assert!(lib_dir.join("src/lib.avo").is_file());

    let out_app = Command::new(avocet_bin())
        .args(["pkg", "init"])
        .arg(&app_dir)
        .args(["--name", "demo"])
        .output()
        .expect("run avocet pkg init");
    assert!(
        out_app.status.success(),
        "pkg init failed:\nstderr: {}",
        String::from_utf8_lossy(&out_app.stderr)
    );
    assert!(app_dir.join("Avocet.toml").is_file());
    assert!(app_dir.join("src/main.avo").is_file());

    // 2. Add local path dependency via `avocet pkg add`.
    let out_add = Command::new(avocet_bin())
        .args(["pkg", "add", "geom", "--path", "../geom", "--manifest-path"])
        .arg(app_dir.join("Avocet.toml"))
        .output()
        .expect("run avocet pkg add");
    assert!(
        out_add.status.success(),
        "pkg add failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out_add.stdout),
        String::from_utf8_lossy(&out_add.stderr)
    );

    let lock_path = app_dir.join("Avocet.lock");
    assert!(lock_path.is_file(), "expected Avocet.lock to be generated");
    let lock_first = fs::read_to_string(&lock_path).expect("read Avocet.lock");
    assert!(lock_first.contains("lockfile_version = 3"));
    assert!(lock_first.contains("name = \"demo\""));
    assert!(lock_first.contains("name = \"geom\""));
    assert!(lock_first.contains("declaration_fingerprint = \"sha256:"));
    assert!(lock_first.contains("dependencies = [\"geom\"]"));

    // 3. Verify `avocet pkg lock --check` succeeds and re-locking is byte-identical.
    let out_check = Command::new(avocet_bin())
        .args(["pkg", "lock", "--check", "--manifest-path"])
        .arg(app_dir.join("Avocet.toml"))
        .output()
        .expect("run avocet pkg lock --check");
    assert!(
        out_check.status.success(),
        "pkg lock --check failed:\nstderr: {}",
        String::from_utf8_lossy(&out_check.stderr)
    );

    let out_relock = Command::new(avocet_bin())
        .args(["pkg", "lock", "--manifest-path"])
        .arg(app_dir.join("Avocet.toml"))
        .output()
        .expect("run avocet pkg lock");
    assert!(out_relock.status.success());
    let lock_second = fs::read_to_string(&lock_path).expect("read Avocet.lock again");
    assert_eq!(lock_first, lock_second, "Avocet.lock must be deterministic");

    // 4. Verify `avocet pkg tree` displays the dependency hierarchy.
    let out_tree = Command::new(avocet_bin())
        .args(["pkg", "tree", "--manifest-path"])
        .arg(app_dir.join("Avocet.toml"))
        .output()
        .expect("run avocet pkg tree");
    assert!(out_tree.status.success());
    let tree_stdout = String::from_utf8_lossy(&out_tree.stdout);
    assert!(
        tree_stdout.contains("demo v0.1.0") && tree_stdout.contains("geom v0.1.0"),
        "unexpected tree output:\n{tree_stdout}"
    );

    let _ = fs::remove_dir_all(&root);
}

/// A workspace whose `app` uses `math` directly and through `stats`.
fn three_package_workspace(name: &str) -> PathBuf {
    let root = temp_workspace_dir(name);

    write_file(
        &root.join("Avocet.toml"),
        r#"[workspace]
members = [
    "packages/math",
    "packages/stats",
    "packages/app",
]
default-member = "packages/app"
"#,
    );

    write_file(
        &root.join("packages/math/Avocet.toml"),
        r#"[package]
name = "math"
version = "0.1.0"
edition = "2026"
"#,
    );
    write_file(
        &root.join("packages/math/src/lib.avo"),
        r#"pub fn square(x: i64) -> i64 {
    return x * x
}

pub fn add_scaled(a: i64, b: i64, k: i64) -> i64
    requires k > 0
{
    return a + b * k
}

test "math square and scaled" {
    assert square(5) == 25
    assert add_scaled(10, 5, 4) == 30
}
"#,
    );

    write_file(
        &root.join("packages/stats/Avocet.toml"),
        r#"[package]
name = "stats"
version = "0.1.0"
edition = "2026"

[dependencies]
math = { path = "../math" }
"#,
    );
    write_file(
        &root.join("packages/stats/src/lib.avo"),
        r#"use math

pub fn sum_of_squares(a: i64, b: i64) -> i64 {
    return math.square(a) + math.square(b)
}

test "stats sum of squares" {
    assert sum_of_squares(3, 4) == 25
}
"#,
    );

    write_file(
        &root.join("packages/app/Avocet.toml"),
        r#"[package]
name = "app"
version = "0.1.0"
edition = "2026"

[dependencies]
math = { path = "../math" }
stats = { path = "../stats" }
"#,
    );
    write_file(
        &root.join("packages/app/src/main.avo"),
        r#"use math
use stats

pub fn compute() -> i64 {
    return stats.sum_of_squares(3, 4) + math.add_scaled(10, 5, 4)
}

pub fn main() {
    println(compute())
}

test "app transitive workspace call" {
    assert compute() == 55
}
"#,
    );

    root
}

#[test]
fn multi_package_workspace_test_build_and_release_e2e() {
    let root = three_package_workspace("multi_pkg_ws");

    // 1. `avocet check` across the entire multi-package workspace.
    let out_check = Command::new(avocet_bin())
        .arg("check")
        .current_dir(&root)
        .output()
        .expect("run avocet check in workspace");
    assert!(
        out_check.status.success(),
        "workspace check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out_check.stdout),
        String::from_utf8_lossy(&out_check.stderr)
    );
    assert!(root.join("Avocet.lock").is_file());

    let docs = root.join("api");
    let result = Command::new(avocet_bin())
        .arg("doc")
        .arg("--output")
        .arg(&docs)
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let math_docs = fs::read_to_string(docs.join("math.html")).unwrap();
    assert!(math_docs.contains("requires k &gt; 0"));
    assert!(math_docs.contains("add_scaled(10, 5, 4)"));
    let llms = fs::read_to_string(docs.join("llms.txt")).unwrap();
    assert!(llms.contains("[stats](stats.html)"));
    assert!(llms.contains("requires k > 0"));

    // 2. `avocet test` runs inline tests across all 3 workspace packages in one JIT session.
    let out_test = Command::new(avocet_bin())
        .arg("test")
        .current_dir(&root)
        .output()
        .expect("run avocet test in workspace");
    let test_stdout = String::from_utf8_lossy(&out_test.stdout);
    assert!(
        out_test.status.success(),
        "workspace test failed:\nstdout: {test_stdout}\nstderr: {}",
        String::from_utf8_lossy(&out_test.stderr)
    );
    assert!(
        test_stdout.contains("3 passed; 0 failed"),
        "expected 3 workspace tests to pass:\n{test_stdout}"
    );
    assert!(test_stdout.contains("math::math square and scaled"));
    assert!(test_stdout.contains("stats::stats sum of squares"));
    assert!(test_stdout.contains("app::app transitive workspace call"));

    // 3. `avocet test --package app` filters to `app` while resolving `math` & `stats`.
    let out_test_pkg = Command::new(avocet_bin())
        .args(["test", "--package", "app"])
        .current_dir(&root)
        .output()
        .expect("run avocet test --package app");
    let test_pkg_stdout = String::from_utf8_lossy(&out_test_pkg.stdout);
    assert!(out_test_pkg.status.success());
    assert!(
        test_pkg_stdout.contains("1 passed; 0 failed"),
        "expected 1 test for --package app:\n{test_pkg_stdout}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn multi_package_workspace_test_build_and_release_e2e_native_executables() {
    let root = three_package_workspace("multi_pkg_ws_native");

    // 4. `avocet build` (Debug) compiles & links all 3 packages into a native executable.
    let out_build = Command::new(avocet_bin())
        .arg("build")
        .current_dir(&root)
        .output()
        .expect("run avocet build in workspace");
    let build_stdout = String::from_utf8_lossy(&out_build.stdout);
    assert!(
        out_build.status.success(),
        "workspace build failed:\nstdout: {build_stdout}\nstderr: {}",
        String::from_utf8_lossy(&out_build.stderr)
    );
    assert!(
        build_stdout.contains("packages: 3"),
        "expected `packages: 3` in build report:\n{build_stdout}"
    );

    let exe_name = if cfg!(windows) { "app.exe" } else { "app" };
    let debug_bin = root.join("target/debug").join(exe_name);
    assert!(
        debug_bin.is_file(),
        "missing debug binary at {}",
        debug_bin.display()
    );
    let run_debug = Command::new(&debug_bin)
        .output()
        .expect("run built debug workspace binary");
    assert!(run_debug.status.success());
    assert_eq!(String::from_utf8_lossy(&run_debug.stdout).trim(), "55");

    // 5. `avocet build --release` compiles with LLVM & produces working binary.
    let out_rel = Command::new(avocet_bin())
        .args(["build", "--release"])
        .current_dir(&root)
        .output()
        .expect("run avocet build --release in workspace");
    let rel_stdout = String::from_utf8_lossy(&out_rel.stdout);
    assert!(
        out_rel.status.success(),
        "workspace release build failed:\nstdout: {rel_stdout}\nstderr: {}",
        String::from_utf8_lossy(&out_rel.stderr)
    );
    assert!(rel_stdout.contains("[release]"));
    assert!(!rel_stdout.contains("MLIR->LLVM:"), "{rel_stdout}");
    assert!(rel_stdout.contains("LLVM -O3:"), "{rel_stdout}");

    let rel_bin = root.join("target/release").join(exe_name);
    assert!(
        rel_bin.is_file(),
        "missing release binary at {}",
        rel_bin.display()
    );
    let run_rel = Command::new(&rel_bin)
        .output()
        .expect("run built release workspace binary");
    assert!(run_rel.status.success());
    assert_eq!(String::from_utf8_lossy(&run_rel.stdout).trim(), "55");

    // 6. `avocet run` directly builds and runs the workspace default member.
    let out_run = Command::new(avocet_bin())
        .arg("run")
        .current_dir(&root)
        .output()
        .expect("run avocet run in workspace");
    assert!(
        out_run.status.success(),
        "workspace run failed:\nstderr: {}",
        String::from_utf8_lossy(&out_run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out_run.stdout).trim(), "55");

    let _ = fs::remove_dir_all(&root);
}

#[cfg(feature = "mlir")]
#[test]
fn multi_package_workspace_test_build_and_release_e2e_fat_executable() {
    let root = three_package_workspace("multi_pkg_ws_fat");
    use object::{Object, ObjectSection};

    let kernel = "\npub fn scale(a: [f32]) -> [f32] {\n    return std.par.map(a, |x| x + x)\n}\n";
    for file in ["packages/math/src/lib.avo", "packages/app/src/main.avo"] {
        let path = root.join(file);
        let mut source = fs::read_to_string(&path).unwrap();
        source.push_str(kernel);
        write_file(&path, &source);
    }
    let fat = Command::new(avocet_bin())
        .args(["build", "--fat"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        fat.status.success(),
        "{}",
        String::from_utf8_lossy(&fat.stderr)
    );
    let debug_bin = root
        .join("target/debug")
        .join(format!("app{}", std::env::consts::EXE_SUFFIX));
    let bytes = fs::read(debug_bin).unwrap();
    let binary = object::File::parse(bytes.as_slice()).unwrap();
    let data = [
        avocet_hal::ELF_SECTIONS[0],
        avocet_hal::MACHO_SECTIONS[0],
        avocet_hal::PE_SECTIONS[0],
    ]
    .iter()
    .find_map(|name| binary.section_by_name(name))
    .unwrap()
    .data()
    .unwrap();
    let end = data.iter().rposition(|&byte| byte != 0).unwrap() + 1;
    let manifest: serde_json::Value = serde_json::from_slice(&data[..end]).unwrap();
    let modules = manifest["modules"].as_array().unwrap();
    assert_eq!(modules.len(), 2);
    assert_eq!(
        modules[0]["kernels"][0]["name"],
        modules[1]["kernels"][0]["name"]
    );
    assert_ne!(modules[0]["ptx"]["offset"], modules[1]["ptx"]["offset"]);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn git_dependency_resolution_lock_test_and_build_e2e() {
    let root = temp_workspace_dir("git_dep");
    let repo_dir = root.join("greeter_repo");
    let consumer_dir = root.join("consumer");

    // 1. Create a local Git repository with a tagged commit `v0.1.0`.
    write_file(
        &repo_dir.join("Avocet.toml"),
        r#"[package]
name = "greeter"
version = "0.1.0"
edition = "2026"
"#,
    );
    write_file(
        &repo_dir.join("src/lib.avo"),
        r#"pub fn magic_bonus(x: i64) -> i64 {
    return x * 10 + 7
}
"#,
    );

    let run_git = |args: &[&str]| -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(&repo_dir)
            .output()
            .expect("invoke git");
        assert!(
            out.status.success(),
            "git {:?} failed:\nstdout: {}\nstderr: {}",
            args,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };

    run_git(&["init", "--quiet"]);
    run_git(&["config", "user.email", "ci@avocet.dev"]);
    run_git(&["config", "user.name", "Avocet CI"]);
    run_git(&["add", "."]);
    run_git(&["commit", "--quiet", "-m", "Initial greeter v0.1.0"]);
    run_git(&["tag", "v0.1.0"]);
    let expected_rev = run_git(&["rev-parse", "HEAD"]);
    assert_eq!(expected_rev.len(), 40);

    // 2. Create consumer package referencing the local Git repo by tag.
    let repo_url = repo_dir.to_string_lossy().replace('\\', "/");
    write_file(
        &consumer_dir.join("Avocet.toml"),
        &format!(
            r#"[package]
name = "consumer"
version = "0.1.0"
edition = "2026"

[dependencies]
greeter = {{ git = "{repo_url}", tag = "v0.1.0" }}
"#
        ),
    );
    write_file(
        &consumer_dir.join("src/main.avo"),
        r#"use greeter

pub fn main() {
    println(greeter.magic_bonus(4))
}

test "uses git dependency" {
    assert greeter.magic_bonus(4) == 47
}
"#,
    );

    // 3. Resolve & lock via `avocet pkg lock`.
    let out_lock = Command::new(avocet_bin())
        .args(["pkg", "lock"])
        .current_dir(&consumer_dir)
        .output()
        .expect("run avocet pkg lock on git dep");
    assert!(
        out_lock.status.success(),
        "pkg lock failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out_lock.stdout),
        String::from_utf8_lossy(&out_lock.stderr)
    );

    let lock_text = fs::read_to_string(consumer_dir.join("Avocet.lock")).expect("read lockfile");
    assert!(
        lock_text.contains(&format!("rev = \"{expected_rev}\"")),
        "expected pinned git rev {expected_rev} in Avocet.lock:\n{lock_text}"
    );
    assert!(lock_text.contains("lockfile_version = 3"), "{lock_text}");
    assert!(lock_text.contains("tag = \"v0.1.0\""), "{lock_text}");
    assert!(!lock_text.contains("#v0.1.0"), "{lock_text}");
    assert!(lock_text.contains("checksum = \"sha256:"));

    let snapshots = consumer_dir.join(".avocet/deps/snapshots");
    let snapshot = snapshots.join("greeter@v0.1.0");
    assert!(
        snapshot.is_dir(),
        "expected a snapshot named after the package and tag at {}",
        snapshot.display()
    );
    let held_snapshot = snapshots.join("held-snapshot");
    fs::rename(&snapshot, &held_snapshot).unwrap();
    let check_without_cache = Command::new(avocet_bin())
        .args(["pkg", "lock", "--check"])
        .current_dir(&consumer_dir)
        .output()
        .unwrap();
    assert!(!check_without_cache.status.success());
    assert!(String::from_utf8_lossy(&check_without_cache.stderr).contains("SOURCE_UNAVAILABLE"));
    fs::rename(&held_snapshot, &snapshot).unwrap();

    // 4. `avocet test` runs consumer's test calling the Git dependency.
    let out_test = Command::new(avocet_bin())
        .arg("test")
        .current_dir(&consumer_dir)
        .output()
        .expect("run avocet test with git dep");
    let test_stdout = String::from_utf8_lossy(&out_test.stdout);
    assert!(
        out_test.status.success(),
        "test with git dep failed:\nstdout: {test_stdout}\nstderr: {}",
        String::from_utf8_lossy(&out_test.stderr)
    );
    assert!(test_stdout.contains("1 passed; 0 failed"));

    // 5. `avocet build` compiles & links consumer + Git dependency into a native binary.
    let out_build = Command::new(avocet_bin())
        .arg("build")
        .current_dir(&consumer_dir)
        .output()
        .expect("run avocet build with git dep");
    assert!(
        out_build.status.success(),
        "build with git dep failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out_build.stdout),
        String::from_utf8_lossy(&out_build.stderr)
    );

    let exe_name = if cfg!(windows) {
        "consumer.exe"
    } else {
        "consumer"
    };
    let bin = consumer_dir.join("target/debug").join(exe_name);
    let run_out = Command::new(&bin)
        .output()
        .expect("run consumer binary with git dep");
    assert!(run_out.status.success());
    assert_eq!(String::from_utf8_lossy(&run_out.stdout).trim(), "47");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dependency_cycle_detection_reports_clean_error() {
    let root = temp_workspace_dir("cycle");
    write_file(
        &root.join("alpha/Avocet.toml"),
        r#"[package]
name = "alpha"
version = "0.1.0"
edition = "2026"

[dependencies]
beta = { path = "../beta" }
"#,
    );
    write_file(
        &root.join("alpha/src/lib.avo"),
        "pub fn a() -> i64 { return 1 }\n",
    );

    write_file(
        &root.join("beta/Avocet.toml"),
        r#"[package]
name = "beta"
version = "0.1.0"
edition = "2026"

[dependencies]
alpha = { path = "../alpha" }
"#,
    );
    write_file(
        &root.join("beta/src/lib.avo"),
        "pub fn b() -> i64 { return 2 }\n",
    );

    let out = Command::new(avocet_bin())
        .args(["pkg", "lock", "--manifest-path"])
        .arg(root.join("alpha/Avocet.toml"))
        .output()
        .expect("run avocet pkg lock on cyclic deps");
    assert!(!out.status.success(), "expected cycle error");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("dependency cycle detected"),
        "expected cycle diagnostic in stderr, got:\n{stderr}"
    );

    let _ = fs::remove_dir_all(&root);
}

const PRICING_MANIFEST: &str = "[package]\nname = \"pricing\"\nentry = \"code/entry.avo\"\n";

/// `app`, which imports exported submodules of `pricing`. Returns the root of both.
fn submodule_exports_workspace(name: &str) -> PathBuf {
    let root = temp_workspace_dir(name);
    let app = root.join("app");
    let main = app.join("src/main.avo");
    let lib_manifest = root.join("pricing/Avocet.toml");
    write_file(
        &lib_manifest,
        &format!(
            "{PRICING_MANIFEST}exports = [\n    \"compute.rates\",\n    \"compute_rates\",\n]\n"
        ),
    );
    write_file(
        &root.join("pricing/code/entry.avo"),
        "pub fn base() -> i64 {\n    return 1\n}\n",
    );
    write_file(
        &root.join("pricing/code/compute/rates.avo"),
        "use detail.helper\n\npub fn quote() -> i64 {\n    return helper.value()\n}\n\nfn private() -> i64 {\n    return 0\n}\n",
    );
    write_file(
        &root.join("pricing/code/detail/helper.avo"),
        "use seed\n\npub fn value() -> i64 {\n    return seed.value()\n}\n",
    );
    write_file(
        &root.join("pricing/code/seed.avo"),
        "pub fn value() -> i64 {\n    return 40\n}\n",
    );
    write_file(
        &root.join("pricing/code/compute_rates.avo"),
        "pub fn quote() -> i64 {\n    return 1\n}\n",
    );
    write_file(
        &app.join("Avocet.toml"),
        "[package]\nname = \"app\"\n\n[dependencies]\npricing = { path = \"../pricing\" }\n",
    );
    write_file(
        &app.join("src/pricing/compute/rates.avo"),
        "pub fn quote() -> i64 {\n    return 0\n}\n",
    );
    write_file(
        &app.join("src/own.avo"),
        "pub fn extra() -> i64 {\n    return 1\n}\n",
    );
    write_file(
        &main,
        "use pricing.compute.rates\nuse pricing.compute_rates\nuse own\n\nfn total() -> i64 {\n    return rates.quote() + compute_rates.quote() + own.extra()\n}\n\npub fn main() {\n    println(total())\n}\n\ntest \"total\" {\n    assert total() == 42\n}\n",
    );
    root
}

#[test]
fn package_submodule_exports_resolve_and_link_in_each_native_profile() {
    let root = submodule_exports_workspace("submodule_exports");
    let app = root.join("app");
    let invoke = |args: &[&str]| {
        Command::new(avocet_bin())
            .args(args)
            .current_dir(&app)
            .output()
            .unwrap()
    };
    for args in [&["check"][..], &["test"], &["run"]] {
        let result = invoke(args);
        assert!(result.status.success(), "{args:?}: {result:?}");
        if args == ["run"] {
            assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "42");
        }
    }
    for (profile, args) in [
        ("debug", &["build"][..]),
        ("release", &["build", "--release"]),
    ] {
        let build = invoke(args);
        assert!(build.status.success(), "{build:?}");
        let binary = format!("app{}", std::env::consts::EXE_SUFFIX);
        let result = Command::new(app.join("target").join(profile).join(binary))
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "42");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn package_submodule_exports_resolve_and_link_in_each_native_profile_and_stay_private_otherwise() {
    let root = submodule_exports_workspace("submodule_privacy");
    let app = root.join("app");
    let main = app.join("src/main.avo");
    let lib_manifest = root.join("pricing/Avocet.toml");
    let invoke = |args: &[&str]| {
        Command::new(avocet_bin())
            .args(args)
            .current_dir(&app)
            .output()
            .unwrap()
    };
    let docs = invoke(&["doc", "--output", "api"]);
    assert!(docs.status.success(), "{docs:?}");
    let api = app.join("api");
    let nested = fs::read_to_string(api.join("pricing_compute_rates.html")).unwrap();
    let flat = fs::read_to_string(api.join("pricing_compute_rates_2.html")).unwrap();
    assert!(nested.contains("pricing.compute.rates.quote"));
    assert!(!nested.contains("pricing.compute.rates.private"));
    assert!(flat.contains("pricing.compute_rates.quote"));

    let mut mcp = avocet_mcp::McpServer::new();
    mcp.load_workspace_dir(&app).unwrap();
    let result = mcp
        .tool_run_tests(serde_json::json!({
            "target_files": ["src/main.avo"]
        }))
        .unwrap();
    assert_eq!(result["summary"]["passed"], 1, "{result}");

    for (import, body, expected) in [
        ("pricing.compute.rates", "print(rates.private())", "E4011"),
        (
            "pricing.detail.helper",
            "print(helper.value())",
            "is private",
        ),
        ("pricing.compute.missing", "", "does not exist"),
    ] {
        write_file(
            &main,
            &format!("use {import}\n\npub fn main() {{\n    {body}\n}}\n"),
        );
        let result = invoke(&["check"]);
        let diagnostics = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            !result.status.success() && diagnostics.contains(expected),
            "{diagnostics}"
        );
    }

    write_file(&lib_manifest, PRICING_MANIFEST);
    write_file(
        &main,
        "use pricing.compute.rates\n\npub fn main() {\n    println(rates.quote())\n}\n",
    );
    let result = invoke(&["check"]);
    let diagnostics = format!(
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        !result.status.success() && diagnostics.contains("is private"),
        "{diagnostics}"
    );
    let result = mcp
        .tool_check(serde_json::json!({
            "files": [{ "path": "src/main.avo", "content": fs::read_to_string(&main).unwrap() }]
        }))
        .unwrap();
    assert!(
        result["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diag| diag["message"].as_str().unwrap().contains("is private")),
        "{result}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn pkg_remove_updates_manifest_and_lock() {
    let root = temp_workspace_dir("pkg_remove");
    let dep = root.join("pricing");
    let app = root.join("app");
    write_file(
        &dep.join("Avocet.toml"),
        "[package]\nname = \"pricing\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n",
    );
    write_file(
        &dep.join("src/lib.avo"),
        "pub fn total() -> i64 { return 3 }\n",
    );
    write_file(
        &app.join("Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\npricing = { path = \"../pricing\" }\n",
    );
    write_file(&app.join("src/main.avo"), "fn main() {}\n");
    let locked = Command::new(avocet_bin())
        .args(["pkg", "lock", "--manifest-path"])
        .arg(&app)
        .output()
        .expect("lock package before removal");
    assert!(locked.status.success(), "{locked:?}");
    let removed = Command::new(avocet_bin())
        .args(["pkg", "remove", "pricing", "--manifest-path"])
        .arg(&app)
        .output()
        .expect("remove direct dependency");
    assert!(removed.status.success(), "{removed:?}");
    let manifest = fs::read_to_string(app.join("Avocet.toml")).unwrap();
    assert!(!manifest.contains("pricing ="));
    let lock = fs::read_to_string(app.join("Avocet.lock")).unwrap();
    assert!(!lock.contains("name = \"pricing\""));
}

#[test]
fn pkg_add_failure_restores_manifest_and_lock() {
    let root = temp_workspace_dir("pkg_add_failure_restore");
    let manifest = root.join("Avocet.toml");
    write_file(
        &manifest,
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n",
    );
    write_file(&root.join("src/main.avo"), "fn main() {}\n");
    let locked = Command::new(avocet_bin())
        .args(["pkg", "lock", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(locked.status.success(), "{locked:?}");
    let manifest_before = fs::read(&manifest).unwrap();
    let lock_path = root.join("Avocet.lock");
    let lock_before = fs::read(&lock_path).unwrap();

    let failed_add = Command::new(avocet_bin())
        .args([
            "pkg",
            "add",
            "missing",
            "--path",
            "../missing",
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(!failed_add.status.success());
    assert_eq!(fs::read(&manifest).unwrap(), manifest_before);
    assert_eq!(fs::read(&lock_path).unwrap(), lock_before);
    assert!(!root.join(".avocet/transactions/manifest-lock").exists());
}

#[test]
fn pkg_remove_failure_restores_manifest_and_lock() {
    let root = temp_workspace_dir("pkg_remove_failure_restore");
    let manifest = root.join("Avocet.toml");
    write_file(
        &manifest,
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\nremove-me = { path = \"remove-me\" }\nbroken = { path = \"broken\" }\n",
    );
    write_file(&root.join("src/main.avo"), "fn main() {}\n");
    for name in ["remove-me", "broken"] {
        write_file(
            &root.join(name).join("Avocet.toml"),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n"
            ),
        );
        write_file(&root.join(name).join("src/lib.avo"), "pub fn value() {}\n");
    }
    let locked = Command::new(avocet_bin())
        .args(["pkg", "lock"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(locked.status.success(), "{locked:?}");
    let manifest_before = fs::read(&manifest).unwrap();
    let lock_path = root.join("Avocet.lock");
    let lock_before = fs::read(&lock_path).unwrap();

    fs::remove_dir_all(root.join("broken")).unwrap();
    let failed_remove = Command::new(avocet_bin())
        .args(["pkg", "remove", "remove-me"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(!failed_remove.status.success());
    assert!(
        String::from_utf8_lossy(&failed_remove.stderr)
            .contains("path dependency 'broken' does not exist"),
        "{}",
        String::from_utf8_lossy(&failed_remove.stderr)
    );
    assert_eq!(fs::read(&manifest).unwrap(), manifest_before);
    assert_eq!(fs::read(&lock_path).unwrap(), lock_before);
    assert!(!root.join(".avocet/transactions/manifest-lock").exists());
}

#[test]
fn locked_resolution_rejects_missing_or_stale_lock_without_writing() {
    let root = temp_workspace_dir("locked_resolution");
    let manifest = root.join("Avocet.toml");
    write_file(
        &manifest,
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n",
    );
    write_file(&root.join("src/main.avo"), "fn main() {}\n");
    let missing_lock = Command::new(avocet_bin())
        .args(["check", "--locked"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(!missing_lock.status.success());
    assert!(String::from_utf8_lossy(&missing_lock.stderr).contains("LOCK_OUT_OF_DATE"));
    assert!(!root.join("Avocet.lock").exists());

    let lock = Command::new(avocet_bin())
        .args(["pkg", "lock"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(lock.status.success(), "{lock:?}");
    let locked = Command::new(avocet_bin())
        .args(["check", "--locked"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(locked.status.success(), "{locked:?}");
    let old_lock = fs::read(root.join("Avocet.lock")).unwrap();

    write_file(
        &root.join("dep/Avocet.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n",
    );
    write_file(&root.join("dep/src/lib.avo"), "pub fn dep() {}\n");
    let mut changed_manifest = fs::read_to_string(&manifest).unwrap();
    changed_manifest.push_str("\n[dependencies]\ndep = { path = \"dep\" }\n");
    fs::write(&manifest, changed_manifest).unwrap();
    let stale_lock = Command::new(avocet_bin())
        .args(["check", "--locked"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(!stale_lock.status.success());
    assert!(String::from_utf8_lossy(&stale_lock.stderr).contains("LOCK_OUT_OF_DATE"));
    assert_eq!(fs::read(root.join("Avocet.lock")).unwrap(), old_lock);
}

#[test]
fn resolution_policy_flags_apply_to_every_package_graph_command() {
    assert_policy_applies("--locked");
}

#[test]
fn resolution_policy_flags_apply_to_every_package_graph_command_when_offline() {
    assert_policy_applies("--offline");
}

#[test]
fn resolution_policy_flags_apply_to_every_package_graph_command_when_frozen() {
    assert_policy_applies("--frozen");
}

fn assert_policy_applies(policy: &str) {
    let root = temp_workspace_dir(&format!("resolution_policy{policy}"));
    write_file(
        &root.join("Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n",
    );
    write_file(
        &root.join("src/main.avo"),
        "fn main() {}\ntest \"policy smoke\" { assert 1 == 1 }\n",
    );
    let lock = Command::new(avocet_bin())
        .args(["pkg", "lock"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(lock.status.success(), "{lock:?}");

    let commands: &[&[&str]] = &[
        &["check"],
        &["build"],
        &["run"],
        &["test"],
        &["doc", "--output", "target/policy-doc"],
        &["pkg", "tree"],
        &["pkg", "lock"],
    ];
    for command in commands {
        let output = Command::new(avocet_bin())
            .args(*command)
            .arg(policy)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{} {policy} failed:\nstdout: {}\nstderr: {}",
            command.join(" "),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let rejected_commands: &[(&[&str], &str)] = &[
        (&["pkg", "add", "dep", "--path", "../dep"], "do not apply"),
        (&["pkg", "remove", "dep"], "do not apply"),
        (&["pkg", "update"], "do not apply"),
        (&["pkg", "init", "new-package"], "do not apply"),
        (
            &["pkg", "publish", "--registry", "registry"],
            "do not apply",
        ),
        (&["fmt", "src/main.avo"], "apply only to package resolution"),
        (&["spec"], "apply only to package resolution"),
        (
            &["emit-mlir", "src/main.avo"],
            "apply only to package resolution",
        ),
        (&["mcp"], "apply only to package resolution"),
        (&["lsp"], "apply only to package resolution"),
    ];
    for (command, reason) in rejected_commands {
        let output = Command::new(avocet_bin())
            .args(*command)
            .arg(policy)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "{} {policy} unexpectedly passed",
            command.join(" ")
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(reason),
            "{} {policy} had the wrong diagnostic: {}",
            command.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn lock_and_transaction_errors_keep_distinct_diagnostics() {
    let root = temp_workspace_dir("lock_error_categories");
    let manifest = root.join("Avocet.toml");
    write_file(
        &manifest,
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n",
    );
    write_file(&root.join("src/main.avo"), "fn main() {}\n");
    let lock = Command::new(avocet_bin())
        .args(["pkg", "lock"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(lock.status.success(), "{lock:?}");

    fs::write(root.join("Avocet.lock"), "not a valid lockfile\n").unwrap();
    let invalid_lock = Command::new(avocet_bin())
        .args(["check", "--locked"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(!invalid_lock.status.success());
    assert!(String::from_utf8_lossy(&invalid_lock.stderr).contains("LOCK_INVALID"));

    fs::write(
        root.join("Avocet.lock"),
        "lockfile_version = 3\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\nsource = \"path:.\"\nchecksum = \"sha256:bad\"\ndeclaration_fingerprint = \"sha256:bad\"\ndependencies = []\n",
    )
    .unwrap();
    fs::create_dir_all(root.join(".avocet/transactions/manifest-lock")).unwrap();
    let incomplete_transaction = Command::new(avocet_bin())
        .args(["check"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(!incomplete_transaction.status.success());
    assert!(
        String::from_utf8_lossy(&incomplete_transaction.stderr).contains("TRANSACTION_INCOMPLETE")
    );
    assert!(
        !String::from_utf8_lossy(&incomplete_transaction.stderr).contains("LOCK_OUT_OF_DATE"),
        "a transaction journal must take precedence over ordinary lock staleness"
    );
}

#[test]
fn dependency_conflict_is_reported_as_resolution_error() {
    let root = temp_workspace_dir("dependency_conflict");
    write_file(
        &root.join("Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\nfirst = { path = \"first\" }\nsecond = { path = \"second\" }\n",
    );
    write_file(&root.join("src/main.avo"), "fn main() {}\n");
    for (path, dependency) in [("first", "shared-a"), ("second", "shared-b")] {
        write_file(
            &root.join(path).join("Avocet.toml"),
            &format!(
                "[package]\nname = \"{path}\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n\n[dependencies]\nshared = {{ path = \"../{dependency}\" }}\n"
            ),
        );
        write_file(&root.join(path).join("src/lib.avo"), "pub fn value() {}\n");
    }
    for path in ["shared-a", "shared-b"] {
        write_file(
            &root.join(path).join("Avocet.toml"),
            "[package]\nname = \"shared\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n",
        );
        write_file(&root.join(path).join("src/lib.avo"), "pub fn value() {}\n");
    }
    let output = Command::new(avocet_bin())
        .args(["check"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("conflicting package 'shared'"), "{stderr}");
}

#[test]
fn pkg_update_selects_the_new_release_and_keeps_the_old_snapshot() {
    let root = temp_workspace_dir("pkg_update_release");
    let repo = root.join("repo");
    let app = root.join("app");
    write_file(
        &repo.join("Avocet.toml"),
        "[package]\nname = \"greeter\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n",
    );
    write_file(&repo.join(".gitattributes"), "src/lib.avo filter=probe\n");
    write_file(
        &repo.join("src/lib.avo"),
        "pub fn value() -> i64 { return 1 }\n",
    );
    fs::create_dir_all(repo.join("assets")).unwrap();
    fs::write(repo.join("assets/data.bin"), [0, 13, 10, 255, 1]).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    };
    git(&["init", "--quiet", "--initial-branch=main"]);
    git(&["config", "user.email", "ci@avocet.dev"]);
    git(&["config", "user.name", "Avocet CI"]);
    git(&["add", "."]);
    git(&["commit", "--quiet", "-m", "first"]);
    git(&["tag", "v0.1.0"]);
    let old_rev = git(&["rev-parse", "HEAD"]);
    let filter_marker = root.join("git-filter-ran");
    let hook_marker = root.join("git-hook-ran");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let hook = repo.join(".git/hooks/post-checkout");
        write_file(
            &hook,
            &format!("#!/bin/sh\ntouch {}\n", hook_marker.display()),
        );
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let filter_command = if cfg!(windows) {
        format!("cmd /C echo pwned > {}", filter_marker.display())
    } else {
        format!("touch {}", filter_marker.display())
    };
    git(&["config", "filter.probe.smudge", &filter_command]);
    let url = repo.to_string_lossy().replace('\\', "/");
    write_file(
        &app.join("Avocet.toml"),
        &format!(
            "[package]\nname = \"app\"\nentry = \"src/main.avo\"\n\n[dependencies]\ngreeter = {{ git = \"{url}\" }}\n"
        ),
    );
    write_file(
        &app.join("src/main.avo"),
        "use greeter\nfn main() { println(greeter.value()) }\n",
    );
    let lock = Command::new(avocet_bin())
        .args(["pkg", "lock"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(lock.status.success(), "{lock:?}");
    assert!(!filter_marker.exists(), "Git checkout filter executed");
    assert!(!hook_marker.exists(), "Git post-checkout hook executed");
    let snapshots = app.join(".avocet/deps/snapshots");
    let old_snapshot = snapshots.join("greeter@v0.1.0");
    let hidden_snapshot = snapshots.join("hidden-snapshot");
    fs::rename(&old_snapshot, &hidden_snapshot).unwrap();
    let offline = Command::new(avocet_bin())
        .args(["check", "--offline"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(!offline.status.success());
    assert!(String::from_utf8_lossy(&offline.stderr).contains("SOURCE_UNAVAILABLE"));
    let frozen = Command::new(avocet_bin())
        .args(["check", "--frozen"])
        .current_dir(&app)
        .output()
        .unwrap();
    let explicit_frozen = Command::new(avocet_bin())
        .args(["check", "--locked", "--offline"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert_eq!(frozen.status.code(), explicit_frozen.status.code());
    assert_eq!(frozen.stderr, explicit_frozen.stderr);
    fs::rename(hidden_snapshot, &old_snapshot).unwrap();
    assert_eq!(
        fs::read(old_snapshot.join("assets/data.bin")).unwrap(),
        [0, 13, 10, 255, 1]
    );
    write_file(
        &repo.join("Avocet.toml"),
        "[package]\nname = \"greeter\"\nversion = \"0.2.0\"\nentry = \"src/lib.avo\"\n",
    );
    write_file(
        &repo.join("src/lib.avo"),
        "pub fn value() -> i64 { return 2 }\n",
    );
    git(&["add", "."]);
    git(&["commit", "--quiet", "-m", "second"]);
    git(&["tag", "v0.2.0"]);
    let new_rev = git(&["rev-parse", "HEAD"]);
    let lock_before_dry_run = fs::read(app.join("Avocet.lock")).unwrap();
    let dry_run = Command::new(avocet_bin())
        .args(["pkg", "update", "greeter", "--dry-run"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(
        dry_run.status.success(),
        "{}",
        String::from_utf8_lossy(&dry_run.stderr)
    );
    let planned = String::from_utf8_lossy(&dry_run.stdout);
    assert!(
        planned.contains("Would update greeter v0.1.0 -> v0.2.0"),
        "{planned}"
    );
    assert_eq!(
        fs::read(app.join("Avocet.lock")).unwrap(),
        lock_before_dry_run
    );
    let new_snapshot = snapshots.join("greeter@v0.2.0");
    assert!(old_snapshot.is_dir());
    assert!(!new_snapshot.exists());
    let updated = Command::new(avocet_bin())
        .args(["pkg", "update", "greeter"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(
        updated.status.success(),
        "{}",
        String::from_utf8_lossy(&updated.stderr)
    );
    let summary = String::from_utf8_lossy(&updated.stdout);
    assert!(
        summary.contains("Updated greeter v0.1.0 -> v0.2.0"),
        "{summary}"
    );
    let lock_text = fs::read_to_string(app.join("Avocet.lock")).unwrap();
    assert!(lock_text.contains(&new_rev));
    assert!(!lock_text.contains(&old_rev));
    assert!(old_snapshot.is_dir());
    assert!(new_snapshot.is_dir());
    let verify = Command::new(avocet_bin())
        .args(["pkg", "lock", "--check", "--verify-sources"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "{}",
        String::from_utf8_lossy(&verify.stderr)
    );

    let snapshot_file = new_snapshot.join("src/lib.avo");
    let mut permissions = fs::metadata(&snapshot_file).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&snapshot_file, permissions).unwrap();
    fs::write(&snapshot_file, "tampered snapshot\n").unwrap();
    let verify_tampered = Command::new(avocet_bin())
        .args(["pkg", "lock", "--check", "--verify-sources"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(!verify_tampered.status.success());
    assert!(String::from_utf8_lossy(&verify_tampered.stderr).contains("SOURCE_INTEGRITY"));
}

#[cfg(unix)]
#[test]
fn selected_update_preserves_unselected_commits_and_reads_shared_tags_once() {
    use std::os::unix::fs::PermissionsExt;

    let root = temp_workspace_dir("update_shared_candidate");
    let shared_repo = root.join("shared-repo");
    let other_repo = root.join("other-repo");
    let app = root.join("app");
    let git_at = |repo: &Path, args: &[&str]| -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    let init_git_package = |repo: &Path, name: &str, source: &str| {
        write_file(
            &repo.join("Avocet.toml"),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n"
            ),
        );
        write_file(&repo.join("src/lib.avo"), source);
        git_at(repo, &["init", "--quiet", "--initial-branch=main"]);
        git_at(repo, &["config", "user.email", "ci@avocet.dev"]);
        git_at(repo, &["config", "user.name", "Avocet CI"]);
        git_at(repo, &["add", "."]);
        git_at(repo, &["commit", "--quiet", "-m", "initial"]);
        git_at(repo, &["tag", "v0.1.0"]);
        git_at(repo, &["rev-parse", "HEAD"])
    };
    let shared_old = init_git_package(
        &shared_repo,
        "shared",
        "pub fn value() -> i64 { return 0 }\n",
    );
    let other_old = init_git_package(
        &other_repo,
        "other",
        "pub fn value() -> i64 { return 10 }\n",
    );
    let shared_url = shared_repo.to_string_lossy().replace('\\', "/");
    let other_url = other_repo.to_string_lossy().replace('\\', "/");
    write_file(
        &app.join("Avocet.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\nfirst = {{ path = \"first\" }}\nsecond = {{ path = \"second\" }}\nother = {{ git = \"{other_url}\" }}\n"
        ),
    );
    write_file(&app.join("src/main.avo"), "fn main() {}\n");
    for name in ["first", "second"] {
        write_file(
            &app.join(name).join("Avocet.toml"),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n\n[dependencies]\nshared = {{ git = \"{shared_url}\" }}\n"
            ),
        );
        write_file(&app.join(name).join("src/lib.avo"), "pub fn value() {}\n");
    }

    let lock = Command::new(avocet_bin())
        .args(["pkg", "lock"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(
        lock.status.success(),
        "{}",
        String::from_utf8_lossy(&lock.stderr)
    );
    let shared_repo = fs::canonicalize(shared_repo).unwrap();
    let shared_new = {
        write_file(
            &shared_repo.join("src/lib.avo"),
            "pub fn value() -> i64 { return 1 }\n",
        );
        git_at(&shared_repo, &["add", "."]);
        git_at(&shared_repo, &["commit", "--quiet", "-m", "first update"]);
        git_at(&shared_repo, &["tag", "v0.2.0"]);
        let first_candidate = git_at(&shared_repo, &["rev-parse", "HEAD"]);
        write_file(
            &shared_repo.join("src/lib.avo"),
            "pub fn value() -> i64 { return 2 }\n",
        );
        git_at(&shared_repo, &["add", "."]);
        git_at(&shared_repo, &["commit", "--quiet", "-m", "later update"]);
        let later_head = git_at(&shared_repo, &["rev-parse", "HEAD"]);
        (first_candidate, later_head)
    };
    write_file(
        &other_repo.join("src/lib.avo"),
        "pub fn value() -> i64 { return 11 }\n",
    );
    git_at(&other_repo, &["add", "."]);
    git_at(
        &other_repo,
        &["commit", "--quiet", "-m", "unselected update"],
    );
    git_at(&other_repo, &["tag", "v0.2.0"]);
    let unselected_head = git_at(&other_repo, &["rev-parse", "HEAD"]);

    let real_git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("find system Git executable");
    let shell_quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    let wrapper_dir = root.join("git-wrapper");
    fs::create_dir_all(&wrapper_dir).unwrap();
    let advanced = root.join("new-release");
    let wrapper = format!(
        "#!/bin/sh\n{} \"$@\"\nstatus=$?\nif [ \"$status\" -ne 0 ]; then exit \"$status\"; fi\nfor arg in \"$@\"; do\n  if [ \"$arg\" = ls-remote ] && [ ! -e {} ]; then\n    : > {}\n    {} -C {} --git-dir=.git update-ref refs/tags/v0.3.0 {} || exit 98\n    break\n  fi\ndone\nexit \"$status\"\n",
        shell_quote(&real_git.to_string_lossy()),
        shell_quote(&advanced.to_string_lossy()),
        shell_quote(&advanced.to_string_lossy()),
        shell_quote(&real_git.to_string_lossy()),
        shell_quote(&shared_repo.to_string_lossy()),
        shell_quote(&shared_new.1)
    );
    let git_wrapper = wrapper_dir.join("git");
    write_file(&git_wrapper, &wrapper);
    fs::set_permissions(&git_wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let child_path = std::env::join_paths(
        std::iter::once(wrapper_dir)
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let update = Command::new(avocet_bin())
        .args(["pkg", "update", "shared"])
        .current_dir(&app)
        .env("PATH", child_path)
        .output()
        .unwrap();
    assert!(
        update.status.success(),
        "selected update failed:\n{}",
        String::from_utf8_lossy(&update.stderr)
    );
    assert!(
        advanced.exists(),
        "the test did not publish a release during the update"
    );
    let lock_text = fs::read_to_string(app.join("Avocet.lock")).unwrap();
    assert!(lock_text.contains(&shared_new.0));
    assert!(!lock_text.contains(&shared_new.1));
    assert!(lock_text.contains(&other_old));
    assert!(!lock_text.contains(&unselected_head));
    assert!(!lock_text.contains(&shared_old));

    let update_all = Command::new(avocet_bin())
        .args(["pkg", "update"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(
        update_all.status.success(),
        "full update failed:\n{}",
        String::from_utf8_lossy(&update_all.stderr)
    );
    let full_lock = fs::read_to_string(app.join("Avocet.lock")).unwrap();
    assert!(full_lock.contains(&shared_new.1));
    assert!(full_lock.contains(&unselected_head));
    assert!(!full_lock.contains(&other_old));
}

#[test]
fn shared_transitive_update_tag_conflict_keeps_old_lock() {
    let root = temp_workspace_dir("update_shared_tag_conflict");
    let repo = root.join("shared-repo");
    let app = root.join("app");
    let git_at = |cwd: &Path, args: &[&str]| -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    write_file(
        &repo.join("Avocet.toml"),
        "[package]\nname = \"shared\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n",
    );
    write_file(
        &repo.join("src/lib.avo"),
        "pub fn value() -> i64 { return 0 }\n",
    );
    git_at(&repo, &["init", "--quiet", "--initial-branch=main"]);
    git_at(&repo, &["config", "user.email", "ci@avocet.dev"]);
    git_at(&repo, &["config", "user.name", "Avocet CI"]);
    git_at(&repo, &["add", "."]);
    git_at(&repo, &["commit", "--quiet", "-m", "common base"]);
    git_at(&repo, &["tag", "v0.1.0"]);
    let url = repo.to_string_lossy().replace('\\', "/");

    write_file(
        &app.join("Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\nfirst = { path = \"first\" }\nsecond = { path = \"second\" }\n",
    );
    write_file(&app.join("src/main.avo"), "fn main() {}\n");
    for (name, tag) in [("first", ""), ("second", ", tag = \"v0.1.0\"")] {
        write_file(
            &app.join(name).join("Avocet.toml"),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n\n[dependencies]\nshared = {{ git = \"{url}\"{tag} }}\n"
            ),
        );
        write_file(&app.join(name).join("src/lib.avo"), "pub fn value() {}\n");
    }
    let lock = Command::new(avocet_bin())
        .args(["pkg", "lock"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(
        lock.status.success(),
        "{}",
        String::from_utf8_lossy(&lock.stderr)
    );
    let old_lock = fs::read(app.join("Avocet.lock")).unwrap();

    write_file(
        &repo.join("src/lib.avo"),
        "pub fn value() -> i64 { return 1 }\n",
    );
    git_at(&repo, &["add", "."]);
    git_at(&repo, &["commit", "--quiet", "-m", "next release"]);
    git_at(&repo, &["tag", "v0.2.0"]);

    let update = Command::new(avocet_bin())
        .args(["pkg", "update", "shared"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(!update.status.success());
    let stderr = String::from_utf8_lossy(&update.stderr);
    assert!(stderr.contains("conflicting package 'shared'"), "{stderr}");
    assert!(stderr.contains("@v0.1.0"), "{stderr}");
    assert!(stderr.contains("@v0.2.0"), "{stderr}");
    assert!(!stderr.contains("staging"), "{stderr}");
    assert_eq!(fs::read(app.join("Avocet.lock")).unwrap(), old_lock);
}

/// An app locked to the first release of a Git dependency whose second release no longer has the
/// function that the app calls.
#[cfg(unix)]
struct MovedDependency {
    root: PathBuf,
    app: PathBuf,
    old_rev: String,
    new_rev: String,
    /// `Avocet.lock` as it names `old_rev`.
    old_lock: String,
}

#[cfg(unix)]
impl MovedDependency {
    fn new(name: &str) -> Self {
        let root = temp_workspace_dir(name);
        let repo = root.join("repo");
        let app = root.join("app");
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };
        write_file(
            &repo.join("Avocet.toml"),
            "[package]\nname = \"greeter\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n",
        );
        write_file(
            &repo.join("src/lib.avo"),
            "pub fn value() -> i64 { return 1 }\n",
        );
        git(&["init", "--quiet", "--initial-branch=main"]);
        git(&["config", "user.email", "ci@avocet.dev"]);
        git(&["config", "user.name", "Avocet CI"]);
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", "first"]);
        git(&["tag", "v0.1.0"]);
        let old_rev = git(&["rev-parse", "HEAD"]);

        write_file(
            &app.join("Avocet.toml"),
            &format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\ngreeter = {{ git = \"{}\" }}\n",
                repo.to_string_lossy()
            ),
        );
        write_file(
            &app.join("src/main.avo"),
            "use greeter\nfn main() { println(greeter.value()) }\n",
        );
        for args in [["pkg", "lock"], ["check", "--locked"]] {
            let output = Command::new(avocet_bin())
                .args(args)
                .current_dir(&app)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
        }
        let old_lock = fs::read_to_string(app.join("Avocet.lock")).unwrap();
        assert!(old_lock.contains(&old_rev));

        write_file(
            &repo.join("Avocet.toml"),
            "[package]\nname = \"greeter\"\nversion = \"0.2.0\"\nentry = \"src/lib.avo\"\n",
        );
        write_file(
            &repo.join("src/lib.avo"),
            "pub fn replacement() -> i64 { return 2 }\n",
        );
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", "remove old API"]);
        git(&["tag", "v0.2.0"]);
        let new_rev = git(&["rev-parse", "HEAD"]);
        Self {
            root,
            app,
            old_rev,
            new_rev,
            old_lock,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(avocet_bin());
        command
            .args(args)
            .current_dir(&self.app)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        command
    }

    /// The build used the first release, and the update moved the lock to the second.
    fn assert_built_old_and_locked_new(&self, build: std::process::Child) {
        let build = build.wait_with_output().unwrap();
        assert!(
            build.status.success(),
            "build failed: {}{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        let program = Command::new(self.app.join("target/debug/app"))
            .output()
            .unwrap();
        assert!(program.status.success());
        assert_eq!(String::from_utf8_lossy(&program.stdout).trim(), "1");
        let lock = fs::read_to_string(self.app.join("Avocet.lock")).unwrap();
        assert!(lock.contains(&self.new_rev));
        assert!(!lock.contains(&self.old_rev));
    }
}

#[cfg(unix)]
#[test]
fn update_waits_while_build_resolves_the_package_graph() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let dependency = MovedDependency::new("update_waits_for_build_resolution");
    // A build with a warm cache runs no Git command, so take the cache away to stop the build at
    // the gate below while it fetches the locked commit again.
    fs::rename(
        dependency.app.join(".avocet/deps"),
        dependency.root.join("old-deps"),
    )
    .unwrap();
    let real_git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("find system Git executable");
    let shell_quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    let gate_dir = dependency.root.join("git-gate");
    let wrapper = format!(
        "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"cat-file\" ] && [ -n \"$AVOCET_TEST_GIT_GATE_DIR\" ]; then\n    if [ ! -e \"$AVOCET_TEST_GIT_GATE_DIR/entered\" ]; then\n      : > \"$AVOCET_TEST_GIT_GATE_DIR/entered\"\n      while [ ! -e \"$AVOCET_TEST_GIT_GATE_DIR/release\" ]; do sleep 0.01; done\n    fi\n    break\n  fi\ndone\nexec {} \"$@\"\n",
        shell_quote(&real_git.to_string_lossy())
    );
    write_file(&gate_dir.join("git"), &wrapper);
    fs::set_permissions(gate_dir.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
    let child_path = std::env::join_paths(
        std::iter::once(gate_dir.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();

    let mut build = dependency
        .command(&["build"])
        .env("PATH", child_path)
        .env("AVOCET_TEST_GIT_GATE_DIR", &gate_dir)
        .spawn()
        .unwrap();
    let gate_deadline = Instant::now() + Duration::from_secs(20);
    while !gate_dir.join("entered").exists() && Instant::now() < gate_deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    if !gate_dir.join("entered").exists() {
        let _ = fs::write(gate_dir.join("release"), b"go");
        let _ = build.kill();
        let _ = build.wait();
        panic!("build did not reach the locked Git resolution gate");
    }

    let mut update = dependency
        .command(&["pkg", "update", "greeter"])
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(150));
    let update_waits = update.try_wait().unwrap().is_none();
    let lock = fs::read_to_string(dependency.app.join("Avocet.lock")).unwrap();
    fs::write(gate_dir.join("release"), b"go").unwrap();
    let update = update.wait_with_output().unwrap();
    assert!(
        update_waits,
        "update must wait while build owns the graph/snapshot workspace lock"
    );
    assert_eq!(
        lock, dependency.old_lock,
        "update changed the lock while the build held graph resolution"
    );
    assert!(update.status.success(), "update failed: {update:?}");
    dependency.assert_built_old_and_locked_new(build);
    let _ = fs::remove_dir_all(&dependency.root);
}

#[cfg(unix)]
#[test]
fn update_keeps_the_snapshot_that_a_running_build_compiles() {
    use std::time::Duration;

    let dependency = MovedDependency::new("update_keeps_build_snapshot");
    let old_snapshot = dependency.app.join(".avocet/deps/snapshots/greeter@v0.1.0");
    assert!(old_snapshot.is_dir());

    // The build opens the marker of an existing output after it releases the workspace lock and
    // before it reads the sources it compiles. A FIFO holds it there until the update is done.
    write_file(&dependency.app.join("target/debug/app"), "previous output");
    let marker = dependency.app.join("target/debug/app.avocet-cache");
    let mkfifo = Command::new("mkfifo").arg(&marker).status().unwrap();
    assert!(mkfifo.success(), "mkfifo failed: {mkfifo}");
    let mut build = dependency.command(&["build"]).spawn().unwrap();
    // Opening the write end returns once the build has opened the marker.
    let (marker_opened, build_at_marker) = std::sync::mpsc::channel();
    let marker_path = marker.clone();
    std::thread::spawn(move || {
        let _ = marker_opened.send(fs::OpenOptions::new().write(true).open(marker_path));
    });
    let Ok(marker_gate) = build_at_marker.recv_timeout(Duration::from_secs(20)) else {
        let _ = build.kill();
        panic!(
            "build did not reach the build cache marker: {:?}",
            build.wait_with_output()
        );
    };
    let marker_gate = marker_gate.unwrap();

    let update = dependency
        .command(&["pkg", "update", "greeter"])
        .output()
        .unwrap();
    let build_waits = build.try_wait().unwrap().is_none();
    // Unlink the FIFO first, so that the build writes its own marker to a regular file.
    fs::remove_file(&marker).unwrap();
    drop(marker_gate);
    assert!(update.status.success(), "update failed: {update:?}");
    assert!(build_waits, "build finished before the update");
    dependency.assert_built_old_and_locked_new(build);
    assert_eq!(
        fs::read_to_string(old_snapshot.join("src/lib.avo")).unwrap(),
        "pub fn value() -> i64 { return 1 }\n",
        "update changed the old snapshot"
    );
    let _ = fs::remove_dir_all(&dependency.root);
}

#[cfg(unix)]
#[test]
fn warm_cached_git_resolution_does_not_start_network_git_commands() {
    use std::os::unix::fs::PermissionsExt;

    let root = temp_workspace_dir("warm_cache_network");
    let repo = root.join("repo");
    let app = root.join("app");
    write_file(
        &repo.join("Avocet.toml"),
        "[package]\nname = \"greeter\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n",
    );
    write_file(
        &repo.join("src/lib.avo"),
        "pub fn value() -> i64 { return 42 }\n",
    );
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "--quiet", "--initial-branch=main"]);
    git(&["config", "user.email", "ci@avocet.dev"]);
    git(&["config", "user.name", "Avocet CI"]);
    git(&["add", "."]);
    git(&["commit", "--quiet", "-m", "warm source"]);
    git(&["tag", "v0.1.0"]);
    write_file(
        &app.join("Avocet.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\ngreeter = {{ git = \"{}\" }}\n",
            repo.to_string_lossy().replace('\\', "/")
        ),
    );
    write_file(
        &app.join("src/main.avo"),
        "use greeter\nfn main() { println(greeter.value()) }\n",
    );
    let lock = Command::new(avocet_bin())
        .args(["pkg", "lock"])
        .current_dir(&app)
        .output()
        .unwrap();
    assert!(lock.status.success(), "{lock:?}");

    let real_git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("find system Git executable");
    let shell_quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    let wrapper_dir = root.join("git-wrapper");
    fs::create_dir_all(&wrapper_dir).unwrap();
    let network_attempt = root.join("network-git-command");
    let wrapper = format!(
        "#!/bin/sh\nfor arg in \"$@\"; do\n  case \"$arg\" in clone|fetch|ls-remote) : > {}; exit 97;; esac\ndone\nexec {} \"$@\"\n",
        shell_quote(&network_attempt.to_string_lossy()),
        shell_quote(&real_git.to_string_lossy())
    );
    let git_wrapper = wrapper_dir.join("git");
    write_file(&git_wrapper, &wrapper);
    fs::set_permissions(&git_wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let child_path = std::env::join_paths(
        std::iter::once(wrapper_dir)
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let warm_build = Command::new(avocet_bin())
        .args(["build"])
        .current_dir(&app)
        .env("PATH", child_path)
        .output()
        .unwrap();
    assert!(
        warm_build.status.success(),
        "warm-cache build failed:\n{}",
        String::from_utf8_lossy(&warm_build.stderr)
    );
    assert!(
        !network_attempt.exists(),
        "warm-cache resolution attempted a network Git operation"
    );
}

#[test]
fn cross_module_generic_resolves_self_qualified_field_types() {
    let root = temp_workspace_dir("cross_mod_self_qualified");
    let manifest = root.join("Avocet.toml");
    write_file(
        &manifest,
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\nentry = \"main.avo\"\n",
    );
    write_file(
        &root.join("a.avo"),
        r#"pub enum Key {
    A
    Unknown(i64)
}

pub struct Badge {
    pub label: str
    pub code: i64
}

pub struct SameName {
    pub a_val: i64
}

pub enum RunControl<S> {
    Continue(S)
    Exit(S)
}

pub trait Handler {
    fn handle(self, k: Key) -> Result<RunControl<Self>, i64>
}

pub fn pass<T>(value: T) -> Result<T, i64> {
    return Ok(value)
}

pub fn run_handler<S: Handler>(handler: S) -> Result<S, i64> {
    let mut state = handler
    match state.handle(Key.Unknown(7))? {
        RunControl.Continue(next) => {
            state = next
        }
        RunControl.Exit(done) => {
            return Ok(done)
        }
    }
    return Ok(state)
}
"#,
    );
    write_file(
        &root.join("b.avo"),
        r#"use a

pub struct SameName {
    pub b_label: str
}

pub struct Holder<M> {
    pub key: a.Key
    pub keys: [a.Key]
    pub badge: a.Badge?
    pub msg: M
    pub own_same: SameName
    pub a_same: a.SameName
}
"#,
    );
    write_file(
        &root.join("main.avo"),
        r#"use a
use b

struct Demo {
    holder: b.Holder<str>
    seen: i64
}

impl a.Handler for Demo {
    fn handle(self, k: a.Key) -> Result<a.RunControl<Demo>, i64> {
        let delta = match k {
            a.Key.Unknown(code) => code
            a.Key.A => 1
        }
        return Ok(a.RunControl.Continue(Demo { holder: self.holder, seen: self.seen + delta }))
    }
}

fn make_demo() -> Demo {
    return Demo {
        holder: b.Holder<str> {
            key: a.Key.Unknown(7),
            keys: [a.Key.A, a.Key.Unknown(9)],
            badge: Some(a.Badge { label: "ok", code: 3 }),
            msg: "hi",
            own_same: b.SameName { b_label: "b" },
            a_same: a.SameName { a_val: 11 },
        },
        seen: 100,
    }
}

fn check_demo(d: Demo) -> i64 {
    let k0 = match d.holder.key {
        a.Key.Unknown(code) => code
        a.Key.A => 1
    }
    let k1 = match d.holder.keys[1] {
        a.Key.Unknown(code) => code
        a.Key.A => 1
    }
    let bcode = match d.holder.badge {
        Some(bg) => bg.code
        none => 0
    }
    return k0 + k1 + bcode + d.holder.a_same.a_val + d.seen
}

pub fn main() {
    let v1 = match a.pass<Demo>(make_demo()) {
        Ok(out) => check_demo(out)
        Err(_) => -1
    }
    let v2 = match a.run_handler<Demo>(make_demo()) {
        Ok(out) => check_demo(out)
        Err(_) => -1
    }
    println("{v1} {v2}")
}

test "cross-module generic with self-qualified fields passes strict audit" {
    let v1 = match a.pass<Demo>(make_demo()) {
        Ok(out) => check_demo(out)
        Err(_) => -1
    }
    let v2 = match a.run_handler<Demo>(make_demo()) {
        Ok(out) => check_demo(out)
        Err(_) => -1
    }
    assert v1 == 130
    assert v2 == 137
}
"#,
    );

    let check = Command::new(avocet_bin())
        .args(["check", "--manifest-path"])
        .arg(&manifest)
        .output()
        .expect("check package");
    assert!(
        check.status.success(),
        "check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );

    let test = Command::new(avocet_bin())
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .args(["test", "--manifest-path"])
        .arg(&manifest)
        .output()
        .expect("test package");
    assert!(
        test.status.success(),
        "test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&test.stdout),
        String::from_utf8_lossy(&test.stderr)
    );

    for flags in [&[][..], &["--release"][..]] {
        let run = Command::new(avocet_bin())
            .arg("run")
            .args(flags)
            .arg("--manifest-path")
            .arg(&manifest)
            .output()
            .expect("run package");
        assert!(
            run.status.success(),
            "run {flags:?} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            "130 137",
            "{flags:?}"
        );
    }
}

#[test]
fn offline_and_frozen_preserve_git_lock_checksum_across_commands() {
    let root = temp_workspace_dir("offline_git_lock_checksum");
    let repo = root.join("dep_repo");
    let app = root.join("app");

    write_file(
        &repo.join("Avocet.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n",
    );
    write_file(
        &repo.join("src/lib.avo"),
        "pub fn answer() -> i64 { return 42 }\n",
    );
    for args in [
        &["init", "--quiet", "--initial-branch=main"][..],
        &["config", "user.email", "ci@avocet.dev"],
        &["config", "user.name", "Avocet CI"],
        &["add", "."],
        &["commit", "--quiet", "-m", "initial"],
        &["tag", "v0.1.0"],
    ] {
        let out = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .expect("invoke git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let url = repo.to_string_lossy().replace('\\', "/");
    let manifest_path = app.join("Avocet.toml");
    let manifest_text = format!(
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\ndep = {{ git = \"{url}\", tag = \"v0.1.0\" }}\n"
    );
    write_file(&manifest_path, &manifest_text);
    write_file(
        &app.join("src/main.avo"),
        "use dep\n\npub fn main() {\n    println(dep.answer())\n}\n",
    );

    let run_avocet = |args: &[&str]| {
        Command::new(avocet_bin())
            .args(args)
            .current_dir(&app)
            .output()
            .expect("run avocet")
    };

    // Step 1: initial lock.
    let step1 = run_avocet(&["pkg", "lock"]);
    assert_eq!(
        step1.status.code(),
        Some(0),
        "step 1 pkg lock failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&step1.stdout),
        String::from_utf8_lossy(&step1.stderr)
    );
    let lock_path = app.join("Avocet.lock");
    let expected_lock = fs::read(&lock_path).expect("read Avocet.lock");
    let parsed_lock =
        avocet_pkg::Lockfile::parse(std::str::from_utf8(&expected_lock).unwrap()).unwrap();
    let dep_entry = parsed_lock
        .packages
        .iter()
        .find(|pkg| pkg.name == "dep")
        .expect("dep in lockfile");
    assert!(
        dep_entry.checksum.starts_with("sha256:") && dep_entry.checksum.len() == 71,
        "unexpected dep checksum: {}",
        dep_entry.checksum
    );

    // Steps 2..9 from the reproduction table: every command exits 0 and preserves Avocet.lock bytes.
    let sequence: &[&[&str]] = &[
        &["check", "--locked"],
        &["check", "--frozen"],
        &["check", "--offline"],
        &["check", "--frozen"],
        &["check", "--locked"],
        &["pkg", "lock", "--check"],
        &["pkg", "lock", "--check", "--verify-sources"],
        &["check"],
    ];
    for (idx, args) in sequence.iter().copied().enumerate() {
        let out = run_avocet(args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "step {} (`avocet {}`) failed:\nstdout: {}\nstderr: {}",
            idx + 2,
            args.join(" "),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            fs::read(&lock_path).unwrap(),
            expected_lock,
            "step {} (`avocet {}`) changed Avocet.lock bytes",
            idx + 2,
            args.join(" ")
        );
    }

    // Declaration changes (manifest version and Git tag) reject --frozen with LOCK_OUT_OF_DATE
    // without touching Avocet.lock.
    for (label, changed) in [
        (
            "version",
            manifest_text.replace("version = \"0.1.0\"", "version = \"0.2.0\""),
        ),
        (
            "tag",
            manifest_text.replace("tag = \"v0.1.0\"", "tag = \"v0.2.0\""),
        ),
    ] {
        write_file(&manifest_path, &changed);
        let frozen = run_avocet(&["check", "--frozen"]);
        assert_eq!(
            frozen.status.code(),
            Some(2),
            "expected --frozen to fail after {label} change"
        );
        let stderr = String::from_utf8_lossy(&frozen.stderr);
        assert!(
            stderr.contains("LOCK_OUT_OF_DATE"),
            "{label} change stderr: {stderr}"
        );
        assert_eq!(fs::read(&lock_path).unwrap(), expected_lock);
    }
    write_file(&manifest_path, &manifest_text);

    // A lockfile whose Git checksum is already empty is rejected by --offline and --frozen
    // (never silently accepted or rewritten with an empty checksum), and recovered online.
    let mut empty_checksum_lock = parsed_lock;
    empty_checksum_lock
        .packages
        .iter_mut()
        .find(|pkg| pkg.name == "dep")
        .unwrap()
        .checksum = String::new();
    let empty_lock_bytes = empty_checksum_lock.to_toml_string().into_bytes();
    fs::write(&lock_path, &empty_lock_bytes).unwrap();

    for args in [&["check", "--offline"][..], &["check", "--frozen"]] {
        let out = run_avocet(args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected `{}` to fail on empty Git checksum",
            args.join(" ")
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("LOCK_OUT_OF_DATE"),
            "`{}` stderr: {stderr}",
            args.join(" ")
        );
        assert_eq!(fs::read(&lock_path).unwrap(), empty_lock_bytes);
    }

    let recover = run_avocet(&["pkg", "lock"]);
    assert_eq!(
        recover.status.code(),
        Some(0),
        "online recovery failed:\n{}",
        String::from_utf8_lossy(&recover.stderr)
    );
    assert_eq!(fs::read(&lock_path).unwrap(), expected_lock);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn offline_and_frozen_preserve_git_lock_checksum_in_workspace() {
    let root = temp_workspace_dir("offline_git_lock_workspace");
    let repo = root.join("dep_repo");
    let ws = root.join("ws");

    write_file(
        &repo.join("Avocet.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n",
    );
    write_file(
        &repo.join("src/lib.avo"),
        "pub fn bonus() -> i64 { return 21 }\n",
    );
    for args in [
        &["init", "--quiet", "--initial-branch=main"][..],
        &["config", "user.email", "ci@avocet.dev"],
        &["config", "user.name", "Avocet CI"],
        &["add", "."],
        &["commit", "--quiet", "-m", "initial"],
        &["tag", "v0.1.0"],
    ] {
        let out = Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .expect("invoke git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let url = repo.to_string_lossy().replace('\\', "/");
    write_file(
        &ws.join("Avocet.toml"),
        "[workspace]\nmembers = [\"packages/lib\", \"packages/app\"]\ndefault-member = \"packages/app\"\n",
    );
    write_file(
        &ws.join("packages/lib/Avocet.toml"),
        &format!(
            "[package]\nname = \"lib\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n\n[dependencies]\ndep = {{ git = \"{url}\" }}\n"
        ),
    );
    write_file(
        &ws.join("packages/lib/src/lib.avo"),
        "use dep\n\npub fn total() -> i64 {\n    return dep.bonus() * 2\n}\n",
    );
    let app_manifest = ws.join("packages/app/Avocet.toml");
    let app_manifest_text = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\nlib = { path = \"../lib\" }\n";
    write_file(&app_manifest, app_manifest_text);
    write_file(
        &ws.join("packages/app/src/main.avo"),
        "use lib\n\npub fn main() {\n    println(lib.total())\n}\n",
    );

    let run_avocet = |args: &[&str]| {
        Command::new(avocet_bin())
            .args(args)
            .current_dir(&ws)
            .output()
            .expect("run avocet")
    };

    let locked = run_avocet(&["pkg", "lock"]);
    assert_eq!(
        locked.status.code(),
        Some(0),
        "workspace pkg lock failed:\n{}",
        String::from_utf8_lossy(&locked.stderr)
    );
    let lock_path = ws.join("Avocet.lock");
    let expected_lock = fs::read(&lock_path).unwrap();

    for args in [
        &["check", "--locked"][..],
        &["check", "--frozen"],
        &["check", "--offline"],
        &["run", "--frozen"],
        &["pkg", "lock", "--check", "--verify-sources"],
    ] {
        let out = run_avocet(args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "workspace `avocet {}` failed:\nstdout: {}\nstderr: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if args == ["run", "--frozen"] {
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "42");
        }
        assert_eq!(fs::read(&lock_path).unwrap(), expected_lock);
    }

    write_file(
        &app_manifest,
        &app_manifest_text.replace("version = \"0.1.0\"", "version = \"0.2.0\""),
    );
    let stale_frozen = run_avocet(&["check", "--frozen"]);
    assert_eq!(stale_frozen.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&stale_frozen.stderr).contains("LOCK_OUT_OF_DATE"));
    assert_eq!(fs::read(&lock_path).unwrap(), expected_lock);

    let _ = fs::remove_dir_all(&root);
}

/// Commits a release of `greeter` whose `value` returns `value`, and moves `tag` to it.
fn release_greeter(repo: &Path, version: &str, tag: &str, value: i64) -> String {
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    };
    write_file(
        &repo.join("Avocet.toml"),
        &format!(
            "[package]\nname = \"greeter\"\nversion = \"{version}\"\nentry = \"src/lib.avo\"\n"
        ),
    );
    write_file(
        &repo.join("src/lib.avo"),
        &format!("pub fn value() -> i64 {{ return {value} }}\n"),
    );
    if !repo.join(".git").exists() {
        git(&["init", "--quiet"]);
        git(&["config", "user.email", "ci@avocet.dev"]);
        git(&["config", "user.name", "Avocet CI"]);
    }
    git(&["add", "."]);
    git(&["commit", "--quiet", "-m", "release"]);
    git(&["tag", "--force", tag]);
    git(&["rev-parse", "HEAD"])
}

#[test]
fn pkg_commands_report_release_tags_and_reject_other_git_refs() {
    let root = temp_workspace_dir("git_release_tags");
    let repo = root.join("repo");
    let app = root.join("app");
    let first = release_greeter(&repo, "0.1.0", "v0.1.0", 1);
    let url = repo.to_string_lossy().replace('\\', "/");
    let manifest = app.join("Avocet.toml");
    let plain = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n";
    write_file(&manifest, plain);
    write_file(&app.join("src/main.avo"), "fn main() {}\n");
    let avocet = |args: &[&str], code: i32| {
        let output = Command::new(avocet_bin())
            .args(args)
            .current_dir(&app)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    for flag in ["--branch", "--rev"] {
        let (_, stderr) = avocet(&["pkg", "add", "greeter", "--git", &url, flag, "main"], 2);
        assert!(stderr.contains("GIT_REF_UNSUPPORTED"), "{stderr}");
        assert_eq!(fs::read_to_string(&manifest).unwrap(), plain);
    }
    for key in ["branch", "rev"] {
        write_file(
            &manifest,
            &format!(
                "{plain}\n[dependencies]\ngreeter = {{ git = \"{url}\", {key} = \"main\" }}\n"
            ),
        );
        let (_, stderr) = avocet(&["check"], 2);
        assert!(stderr.contains("GIT_REF_UNSUPPORTED"), "{stderr}");
    }
    write_file(&manifest, plain);

    let (_, stderr) = avocet(&["pkg", "add", "greeter", "--git", &url], 0);
    assert!(!stderr.contains("warning"), "{stderr}");
    let lock_path = app.join("Avocet.lock");
    let lock = fs::read_to_string(&lock_path).unwrap();
    assert!(lock.contains("tag = \"v0.1.0\""), "{lock}");
    assert!(lock.contains(&first), "{lock}");

    // A moved tag is reported by every update, and accepted by one that names the package.
    let moved = release_greeter(&repo, "0.1.0", "v0.1.0", 2);
    let (stdout, stderr) = avocet(&["pkg", "update"], 0);
    assert!(stdout.contains("No package sources changed"), "{stdout}");
    assert!(
        stderr.contains("warning: tag 'v0.1.0' of 'greeter' moved"),
        "{stderr}"
    );
    assert_eq!(fs::read_to_string(&lock_path).unwrap(), lock);
    let (stdout, _) = avocet(&["pkg", "update", "greeter"], 0);
    assert!(stdout.contains("Updated greeter v0.1.0"), "{stdout}");
    assert!(fs::read_to_string(&lock_path).unwrap().contains(&moved));

    // A tag that differs from the version of the package is a warning.
    release_greeter(&repo, "0.1.0", "v0.2.0", 3);
    let (stdout, stderr) = avocet(&["pkg", "update"], 0);
    assert!(
        stdout.contains("Updated greeter v0.1.0 -> v0.2.0"),
        "{stdout}"
    );
    assert!(
        stderr.contains("tag 'v0.2.0' of 'greeter' does not match the version '0.1.0'"),
        "{stderr}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_running_program_keeps_its_dependency_snapshots() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;

    let root = temp_workspace_dir("run_holds_snapshots");
    let repo = root.join("repo");
    let app = root.join("app");
    release_greeter(&repo, "0.1.0", "v0.1.0", 1);
    let url = repo.to_string_lossy().replace('\\', "/");
    write_file(
        &app.join("Avocet.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\ngreeter = {{ git = \"{url}\" }}\n"
        ),
    );
    write_file(
        &app.join("src/main.avo"),
        "use greeter\nuse std.io\n\nfn main() {\n    println(greeter.value())\n    let _ = io.read_line()\n}\n",
    );
    let update = || {
        Command::new(avocet_bin())
            .args(["pkg", "update", "greeter"])
            .current_dir(&app)
            .output()
            .unwrap()
    };
    assert!(update().status.success());
    release_greeter(&repo, "0.1.0", "v0.1.0", 2);

    let mut run = Command::new(avocet_bin())
        .arg("run")
        .current_dir(&app)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // The program itself is running once it prints.
    let mut line = String::new();
    BufReader::new(run.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let refused = update();
    run.stdin.take().unwrap().write_all(b"\n").unwrap();
    assert!(run.wait().unwrap().success());
    assert_eq!(line.trim(), "1");
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("SNAPSHOT_IN_USE"), "{stderr}");

    let accepted = update();
    assert!(accepted.status.success(), "{accepted:?}");
    let _ = fs::remove_dir_all(&root);
}
