use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn cli() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
    command.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    command
}

fn temp_dir(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "avocet-week69-{label}-{}-{nonce}",
        std::process::id()
    ))
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn doc_generates_standard_library_html_and_llms_index() {
    let output_dir = temp_dir("doc");
    let result = cli()
        .args(["doc", "--stdlib", "--output"])
        .arg(&output_dir)
        .output()
        .unwrap();
    assert_success(&result);

    let index = fs::read_to_string(output_dir.join("index.html")).unwrap();
    let arena = fs::read_to_string(output_dir.join("std_arena.html")).unwrap();
    let core = fs::read_to_string(output_dir.join("std_core.html")).unwrap();
    let collections = fs::read_to_string(output_dir.join("std_collections.html")).unwrap();
    let fs_api = fs::read_to_string(output_dir.join("std_fs.html")).unwrap();
    let io_api = fs::read_to_string(output_dir.join("std_io.html")).unwrap();
    let process_api = fs::read_to_string(output_dir.join("std_process.html")).unwrap();
    let llms = fs::read_to_string(output_dir.join("llms.txt")).unwrap();
    for module in [
        "arena",
        "collections",
        "core",
        "db",
        "env",
        "fs",
        "http",
        "io",
        "json",
        "math",
        "mime",
        "net",
        "par",
        "path",
        "process",
        "tensor",
        "time",
        "url",
    ] {
        let page = format!("std_{module}.html");
        assert!(index.contains(&page), "missing {page} in index");
        assert!(llms.contains(&page), "missing {page} in llms.txt");
        assert!(output_dir.join(page).is_file());
    }
    // `task` needs no `use`, so its page has the name that programs write.
    assert!(index.contains("\"task.html\"") && llms.contains("task.html"));
    assert!(output_dir.join("task.html").is_file());
    assert!(core.contains("parse_int"));
    assert!(collections.contains("sort_by"));
    for name in ["read_text", "read_text_async", "write_text_async"] {
        let symbol = format!("std.fs.{name}");
        assert!(fs_api.contains(&symbol), "missing {symbol} in HTML");
        assert!(llms.contains(&symbol), "missing {symbol} in llms.txt");
    }
    assert!(llms.contains("std.url.Url"));
    assert!(llms.contains("std.mime.from_extension"));
    assert!(io_api.contains("std.io.read_line"));
    assert!(io_api.contains("IoError"));
    assert!(process_api.contains("std.process.run"));
    assert!(process_api.contains("ProcessOutput"));
    assert!(arena.contains("pub fn insert"));
    assert!(llms.contains("## `std.tensor`"));
    assert!(llms.contains("```avocet"));
    let _ = fs::remove_dir_all(output_dir);
}

#[test]
fn doc_renders_documentation_comments_and_escapes_raw_html() {
    let root = temp_dir("doc-comments");
    fs::create_dir_all(&root).unwrap();
    let source = root.join("doc_sample.avo");
    fs::write(
        &source,
        r#"/// Public API summary.
/**
 * Returns <T> & <script>alert("x")</script>.
 *
 * **Rich text** stays formatted.
 *
 * [Unsafe link](javascript:alert(1)) and [safe link](https://example.test).
 */
pub fn documented(value: i64) -> i64 { value }

pub struct User {
    /// Public display name.
    pub name: str
    /// Private token must not be published.
    token: str
    invariant name.len > 0
}

pub enum State {
    /// The operation completed.
    Ready
    Details {
        /// Result code details.
        code: i64
    }
}

pub trait Reader {
    /// Reads the next value.
    fn read(self) -> str
}

/// Records an external API signature.
pub extern fn external(path: str) -> Result<str, str>

/*** Leading star is part of this documentation. */
pub const STAR_DOC: str = "star"

/// This private description must not be published.
fn private_api() {}

/// This description is detached.
// The ordinary comment breaks the association.
pub fn detached() {}
"#,
    )
    .unwrap();
    let output_dir = root.join("api");

    let result = cli()
        .arg("doc")
        .arg(&source)
        .args(["--output"])
        .arg(&output_dir)
        .output()
        .unwrap();
    assert_success(&result);

    let page = fs::read_to_string(output_dir.join("doc_sample.html")).unwrap();
    let llms = fs::read_to_string(output_dir.join("llms.txt")).unwrap();
    assert!(page.contains("doc_sample.documented"));
    assert!(page.contains("Public API summary."));
    assert!(page.contains("&lt;T&gt; &amp; &lt;script&gt;"));
    assert!(page.contains("<strong>Rich text</strong>"));
    assert!(!page.contains("<script>"));
    assert!(!page.contains("href=\"javascript:"));
    assert!(page.contains("href=\"https://example.test\""));
    assert!(page.contains("Public display name."));
    assert!(page.contains("The operation completed."));
    assert!(page.contains("Result code details."));
    assert!(page.contains("Reads the next value."));
    assert!(page.contains("Records an external API signature."));
    assert!(!page.contains("Private token must not be published."));
    assert!(llms.contains("Returns <T> & <script>alert(\"x\")</script>."));
    assert!(llms.contains("Result code details."));
    assert!(page.contains("name.len &gt; 0"));
    assert!(llms.contains("Invariant: `invariant name.len > 0`"));
    assert!(llms.contains("Records an external API signature."));
    assert!(llms.contains("* Leading star is part of this documentation."));
    assert!(!page.contains("private description"));
    assert!(!llms.contains("private description"));
    assert!(!page.contains("This description is detached."));
    assert!(!llms.contains("This description is detached."));

    let _ = fs::remove_dir_all(root);
}

#[test]
fn build_cache_distinguishes_packages_with_the_same_output_path() {
    let root = temp_dir("build-cache-package");
    for name in ["first", "second"] {
        let init = cli()
            .args(["pkg", "init"])
            .arg(root.join(name))
            .args(["--name", name])
            .output()
            .unwrap();
        assert_success(&init);
        fs::write(
            root.join(name).join("src/main.avo"),
            format!("pub fn main() {{ println(\"{name}\") }}\n"),
        )
        .unwrap();
    }
    let manifest = root.join("Avocet.toml");
    fs::write(
        &manifest,
        "[workspace]\nmembers = [\"first\", \"second\"]\n",
    )
    .unwrap();
    let output_path = root.join(format!("shared{}", std::env::consts::EXE_SUFFIX));
    for (name, expected) in [
        ("first", "Built [debug]"),
        ("second", "Built [debug]"),
        ("second", "Reused cached [debug]"),
    ] {
        let build = cli()
            .args(["build", "--manifest-path"])
            .arg(&manifest)
            .args(["--package", name, "--output"])
            .arg(&output_path)
            .output()
            .unwrap();
        assert_success(&build);
        assert!(String::from_utf8_lossy(&build.stdout).contains(expected));
        let run = Command::new(&output_path).output().unwrap();
        assert_success(&run);
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), name);
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn local_registry_publish_add_and_checksum_validation_work() {
    let root = temp_dir("registry");
    let registry = root.join("registry");
    let consumer = root.join("consumer");
    let published_manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/packages/arithmetic/Avocet.toml");

    let publish = cli()
        .args(["pkg", "publish", "--manifest-path"])
        .arg(&published_manifest)
        .args(["--registry"])
        .arg(&registry)
        .output()
        .unwrap();
    assert_success(&publish);

    let init = cli()
        .args(["pkg", "init"])
        .arg(&consumer)
        .args(["--name", "registry_consumer"])
        .output()
        .unwrap();
    assert_success(&init);

    let add = cli()
        .args([
            "pkg",
            "add",
            "arithmetic",
            "--version",
            "0.1.0",
            "--registry",
        ])
        .arg(&registry)
        .args(["--manifest-path"])
        .arg(consumer.join("Avocet.toml"))
        .output()
        .unwrap();
    assert_success(&add);
    let manifest = fs::read_to_string(consumer.join("Avocet.toml")).unwrap();
    let lock = fs::read_to_string(consumer.join("Avocet.lock")).unwrap();
    assert!(manifest.contains("version = \"0.1.0\""));
    assert!(lock.contains("name = \"arithmetic\""));
    fs::write(
        consumer.join("src/main.avo"),
        "use arithmetic\n\npub fn main() { println(arithmetic.add(19, 23)) }\n",
    )
    .unwrap();
    let run = cli()
        .args(["run", "--manifest-path"])
        .arg(consumer.join("Avocet.toml"))
        .output()
        .unwrap();
    assert_success(&run);
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "42");

    let nested = cli()
        .args(["pkg", "publish", "--manifest-path"])
        .arg(consumer.join("Avocet.toml"))
        .arg("--registry")
        .arg(consumer.join("registry"))
        .output()
        .unwrap();
    assert!(!nested.status.success());
    assert!(String::from_utf8_lossy(&nested.stderr).contains("inside the package being published"));

    fs::write(
        registry.join("packages/arithmetic/0.1.0/src/extended.avo"),
        "pub fn power(a: i64, b: i64) -> i64 { return 0 }\n",
    )
    .unwrap();
    let tampered = cli()
        .args([
            "pkg",
            "add",
            "arithmetic",
            "--version",
            "0.1.0",
            "--registry",
        ])
        .arg(&registry)
        .args(["--manifest-path"])
        .arg(consumer.join("Avocet.toml"))
        .output()
        .unwrap();
    assert!(!tampered.status.success());
    assert!(String::from_utf8_lossy(&tampered.stderr).contains("checksum mismatch"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn repeated_manifest_build_reuses_cached_output_and_source_edits_invalidate_it() {
    let root = temp_dir("build-cache");
    let init = cli()
        .args(["pkg", "init"])
        .arg(&root)
        .args(["--name", "cached_app"])
        .output()
        .unwrap();
    assert_success(&init);
    let manifest = root.join("Avocet.toml");

    let first = cli()
        .args(["build", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    assert_success(&first);
    assert!(String::from_utf8_lossy(&first.stdout).contains("Built [debug]"));

    let second = cli()
        .args(["build", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    assert_success(&second);
    assert!(String::from_utf8_lossy(&second.stdout).contains("Reused cached [debug]"));

    let entry = root.join("src/main.avo");
    let source = fs::read_to_string(&entry).unwrap();
    fs::write(
        &entry,
        format!("{source}\n// force a new package checksum\n"),
    )
    .unwrap();
    let changed = cli()
        .args(["build", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    assert_success(&changed);
    assert!(String::from_utf8_lossy(&changed.stdout).contains("Built [debug]"));
    let _ = fs::remove_dir_all(root);
}

/// A package that calls Python module `demo`, built in different Python environments.
struct PythonApp {
    root: PathBuf,
}

impl PythonApp {
    fn new(label: &str) -> Self {
        let app = Self {
            root: temp_dir(label),
        };
        app.write(
            "app/Avocet.toml",
            "[package]\nname = \"app\"\nentry = \"src/main.avo\"\n",
        );
        app.write(
            "app/src/main.avo",
            "use py \"demo\" as demo\n\n\
             fn call() -> Result<i64, PyError> {\n    let n: i64 = demo.f(1)?\n    return Ok(n)\n}\n\n\
             fn main() {\n    match call() {\n        Ok(n) => println(n)\n        Err(e) => println(e.type_name())\n    }\n}\n",
        );
        app
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn remove(&self, path: &str) {
        fs::remove_file(self.root.join(path)).unwrap();
    }

    /// Builds with the variables of `env`, whose values are comma-separated paths of the test.
    fn build(&self, env: &[(&str, &str)]) -> Output {
        let mut command = cli();
        command
            .env_remove("AVOCET_PY_STUB_PATH")
            .args(["build", "--manifest-path"])
            .arg(self.root.join("app/Avocet.toml"));
        for (name, paths) in env {
            let paths = paths.split(',').map(|path| self.root.join(path));
            command.env(name, std::env::join_paths(paths).unwrap());
        }
        command.output().unwrap()
    }

    /// The build compiles again and succeeds, and the next one reuses it.
    fn assert_rebuilt_once(&self, env: &[(&str, &str)], change: &str) {
        self.assert_builds(env, "Built [debug]", change);
        self.assert_reused(env, change);
    }

    fn assert_reused(&self, env: &[(&str, &str)], change: &str) {
        self.assert_builds(env, "Reused cached [debug]", change);
    }

    fn assert_builds(&self, env: &[(&str, &str)], expected: &str, change: &str) {
        let output = self.build(env);
        assert_success(&output);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains(expected), "{change}: {stdout}");
    }

    /// The build compiles again and reports that `demo.f` takes other arguments.
    fn assert_rejected(&self, env: &[(&str, &str)], change: &str) {
        let output = self.build(env);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.code(), Some(1), "{change}: {stdout}");
        assert!(
            stdout.contains("'demo.f' takes 2 positional argument(s), found 1"),
            "{change}: {stdout}"
        );
    }
}

impl Drop for PythonApp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const TAKES_ONE: &str = "def f(a: int) -> int: ...\n";
const TAKES_TWO: &str = "def f(a: int, b: int) -> int: ...\n";

/// A build that imports Python is reused while every stub search of the build finds the same
/// file with the same contents, or still nothing, and those of re-exported modules too. The
/// stubs are outside the package, whose checksum covers its own files.
#[test]
fn python_builds_are_reused_until_a_stub_search_changes() {
    let app = PythonApp::new("python-stubs");
    fs::create_dir_all(app.root.join("early")).unwrap();
    let env = [("AVOCET_PY_STUB_PATH", "early,late")];
    app.assert_rebuilt_once(&env, "no stub");

    app.write("late/demo.pyi", TAKES_TWO);
    app.assert_rejected(&env, "a stub where there was none");
    app.write("late/demo.pyi", TAKES_ONE);
    app.assert_rebuilt_once(&env, "an accepted stub");

    // The same length and a failed build in between: only the contents tell the two apart, and
    // the output of the last successful build is still that of the restored stub.
    app.write("late/demo.pyi", "def f(a: str) -> int: ...\n");
    let output = app.build(&env);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    app.write("late/demo.pyi", TAKES_ONE);
    app.assert_reused(&env, "the stub restored");

    app.write("early/demo.pyi", TAKES_TWO);
    app.assert_rejected(&env, "a stub in an earlier place");
    app.write("early/demo.pyi", "from impl import f as f\n");
    app.write("late/impl.pyi", TAKES_ONE);
    app.assert_rebuilt_once(&env, "a re-export");
    app.write("late/impl.pyi", TAKES_TWO);
    app.assert_rejected(&env, "an edit of the re-exported module");
    app.remove("early/demo.pyi");
    app.assert_rebuilt_once(&env, "the earlier stub removed");

    app.write("other/demo.pyi", TAKES_TWO);
    app.assert_rejected(&[("AVOCET_PY_STUB_PATH", "other")], "another stub path");
    app.assert_rebuilt_once(&[], "no stub path");
}

/// Stubs found through the host interpreter follow its `sys.path`, and a build made with an
/// interpreter is not reused when none runs.
#[test]
fn python_stubs_of_the_host_interpreter_are_checked() {
    let runs = |python: &str| {
        Command::new(python)
            .args(["-c", "import sys"])
            .output()
            .is_ok_and(|output| output.status.success())
    };
    let configured = std::env::var("AVOCET_PYTHON").ok();
    if ![
        configured.as_deref().unwrap_or("python3"),
        "python3",
        "python",
    ]
    .into_iter()
    .any(runs)
    {
        eprintln!("skipping: no Python interpreter");
        return;
    }
    let app = PythonApp::new("python-host-stubs");
    app.write("one/demo.pyi", TAKES_ONE);
    app.write("two/demo.pyi", TAKES_TWO);
    let one = [("PYTHONPATH", "one")];
    app.assert_rebuilt_once(&one, "a stub on sys.path");
    app.assert_rejected(&[("PYTHONPATH", "two")], "another sys.path");
    app.write("one/demo.pyi", TAKES_TWO);
    app.assert_rejected(&one, "an edit of the stub on sys.path");
    app.write("one/demo.pyi", TAKES_ONE);
    app.assert_reused(&one, "the stub restored");

    // No interpreter: `PATH` holds none and `AVOCET_PYTHON` names a file that is none. The
    // linker may be missing as well, so only the reuse is checked.
    let output = app.build(&[
        ("PYTHONPATH", "one"),
        ("PATH", "one"),
        ("AVOCET_PYTHON", "one/demo.pyi"),
    ]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("Reused cached"), "{stdout}");
}

/// `use py` in a string, a comment, or a file that the build does not compile is no input.
#[test]
fn python_imports_outside_the_build_do_not_matter() {
    let app = PythonApp::new("python-outside");
    app.write(
        "app/src/main.avo",
        "// use py \"demo\" is a foreign import.\nfn main() { println(\"use py \\\"demo\\\" as demo\") }\n",
    );
    app.write(
        "app/examples/demo.avo",
        "use py \"demo\" as demo\nfn main() { println(1) }\n",
    );
    app.write("stubs/demo.pyi", TAKES_ONE);
    let env = [("AVOCET_PY_STUB_PATH", "stubs")];
    app.assert_rebuilt_once(&env, "no Python import in the build");
    app.write("stubs/demo.pyi", TAKES_TWO);
    app.assert_reused(&env, "a stub the build does not read");
}

/// Offline resolution leaves verified package checksums empty (keeping any carried-over Git
/// lock checksum separate), so the build cache hashes the files on disk: edits to the entry
/// package, a path dependency, or a cached Git snapshot are misses, unchanged sources are hits,
/// and the lockfile keeps its original `pkg lock` bytes and Git checksum.
#[test]
fn offline_builds_reuse_the_cache_until_a_package_source_changes() {
    let root = temp_dir("offline-build-cache");
    let app = root.join("app");
    let write = |path: PathBuf, content: &str| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    };
    let git_dep = root.join("gitdep");
    write(
        git_dep.join("Avocet.toml"),
        "[package]\nname = \"gitdep\"\nentry = \"src/lib.avo\"\n",
    );
    write(
        git_dep.join("src/lib.avo"),
        "pub fn value() -> i64 { return 100 }\n",
    );
    for args in [
        &["init", "--quiet", "--initial-branch=main"][..],
        &["config", "user.email", "ci@avocet.dev"],
        &["config", "user.name", "Avocet CI"],
        &["add", "."],
        &["commit", "--quiet", "-m", "first"],
        &["tag", "v0.1.0"],
    ] {
        let git = Command::new("git")
            .args(args)
            .current_dir(&git_dep)
            .output()
            .unwrap();
        assert_success(&git);
    }
    write(
        root.join("pathdep/Avocet.toml"),
        "[package]\nname = \"pathdep\"\nentry = \"src/lib.avo\"\n",
    );
    let path_source = root.join("pathdep/src/lib.avo");
    write(path_source.clone(), "pub fn value() -> i64 { return 10 }\n");
    let manifest = app.join("Avocet.toml");
    write(
        manifest.clone(),
        &format!(
            "[package]\nname = \"app\"\nentry = \"src/main.avo\"\n\n[dependencies]\npathdep = {{ path = \"../pathdep\" }}\ngitdep = {{ git = \"{}\" }}\n",
            git_dep.to_string_lossy().replace('\\', "/")
        ),
    );
    let main_source = |own: i64| {
        format!(
            "use gitdep\nuse pathdep\n\nfn main() {{ println({own} + pathdep.value() + gitdep.value()) }}\n"
        )
    };
    write(app.join("src/main.avo"), &main_source(1));
    let lock = cli()
        .args(["pkg", "lock", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    assert_success(&lock);
    let lock_before = fs::read(app.join("Avocet.lock")).unwrap();
    assert!(String::from_utf8_lossy(&lock_before).contains("checksum = \"sha256:"));

    let offline = |command: &str| {
        let output = cli()
            .args([command, "--offline", "--manifest-path"])
            .arg(&manifest)
            .output()
            .unwrap();
        assert_success(&output);
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let exe = app
        .join("target/debug")
        .join(format!("app{}", std::env::consts::EXE_SUFFIX));
    // Builds after a change, checks the program's result, and checks that a repeat is a hit.
    let assert_rebuilt = |expected: &str| {
        let built = offline("build");
        assert!(built.contains("Built [debug]"), "{built}");
        let program = Command::new(&exe).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&program.stdout).trim(), expected);
        let again = offline("build");
        assert!(again.contains("Reused cached [debug]"), "{again}");
        assert_eq!(offline("run").trim(), expected);
    };

    assert_rebuilt("111");

    write(app.join("src/main.avo"), &main_source(2));
    assert_rebuilt("112");

    write(path_source.clone(), "pub fn value() -> i64 { return 20 }\n");
    assert_rebuilt("122");

    // A changed snapshot is an error, not a new input.
    let snapshot_source = app.join(".avocet/deps/snapshots/gitdep@v0.1.0/src/lib.avo");
    // Snapshots are read-only. On Unix that includes the directory that holds the file.
    for path in [snapshot_source.parent().unwrap(), &snapshot_source] {
        let mut permissions = fs::metadata(path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions).unwrap();
    }
    write(
        snapshot_source.clone(),
        "pub fn value() -> i64 { return 200 }\n",
    );
    let changed = cli()
        .args(["build", "--offline", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(!changed.status.success());
    let stderr = String::from_utf8_lossy(&changed.stderr);
    assert!(stderr.contains("SOURCE_INTEGRITY"), "{stderr}");
    assert!(stderr.contains("src/lib.avo"), "{stderr}");
    write(snapshot_source, "pub fn value() -> i64 { return 100 }\n");
    let restored = offline("build");
    assert!(restored.contains("Reused cached [debug]"), "{restored}");

    // `run` alone also notices an edit.
    write(path_source, "pub fn value() -> i64 { return 30 }\n");
    assert_eq!(offline("run").trim(), "132");

    assert_eq!(fs::read(app.join("Avocet.lock")).unwrap(), lock_before);
    let _ = fs::remove_dir_all(root);
}
