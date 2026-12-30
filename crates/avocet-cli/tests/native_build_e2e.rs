//! RFC-0029: `[[native.build]]` items are built from C and C++ sources by `build`, `run` and `test`, for
//! path and Git packages, and by no other command.

use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

use object::{Object, ObjectSymbol};

/// Variables of a developer command prompt; the tests run as from a normal shell.
const DEVELOPER_ENV: [&str; 4] = ["VCToolsInstallDir", "INCLUDE", "LIB", "VSCMD_ARG_TGT_ARCH"];

fn avocet() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
    command.env("AVOCET_STRICT_ALLOC_AUDIT", "1");
    for name in DEVELOPER_ENV {
        command.env_remove(name);
    }
    command
}

fn text(out: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

struct Tree(PathBuf);

impl Tree {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("avocet_rfc29_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, rel: &str, contents: &str) {
        let path = self.0.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents)
            .unwrap_or_else(|e| panic!("cannot write '{}': {e}", path.display()));
    }

    /// The package `answer-sys`: `answer()` returns `value` plus what `part.h` defines, 0.
    fn write_sys(&self, dir: &str, value: i64) {
        self.write(
            &format!("{dir}/Avocet.toml"),
            "[package]\nname = \"answer-sys\"\nversion = \"0.1.0\"\n\n[native]\ninclude-dirs = [\"native\"]\n\n[[native.build]]\nname = \"answer\"\nlanguage = \"c\"\nkind = \"shared\"\nplatforms = [\"windows\"]\nsources = [\"native/answer.c\"]\nlibs = [\"user32\"]\n\n[[native.build]]\nname = \"answer\"\nlanguage = \"c\"\nkind = \"shared\"\nplatforms = [\"linux\", \"macos\"]\nsources = [\"native/answer.c\"]\n",
        );
        self.write(
            &format!("{dir}/src/lib.avo"),
            "use c \"answer.h\" as c\n\npub fn answer() -> i64 {\n    return ffi { c.answer() }\n}\n",
        );
        self.write(
            &format!("{dir}/native/answer.h"),
            "#include <stdint.h>\n#ifdef _WIN32\n__declspec(dllexport)\n#endif\nint64_t answer(void);\n",
        );
        self.write(&format!("{dir}/native/part.h"), "#define PART 0\n");
        self.write(
            &format!("{dir}/native/answer.c"),
            &format!("#ifdef _WIN32\n#include <windows.h>\n#else\n#include <string.h>\n#endif\n#include \"answer.h\"\n#include \"part.h\"\nint64_t answer(void) {{\n#ifdef _WIN32\n    if (GetSystemMetrics(SM_CXSCREEN) < 0) return -1;\n#else\n    if (strlen(\"x\") != 1) return -1;\n#endif\n    return {value} + PART;\n}}\n"),
        );
    }

    /// The application `calc`, which prints and tests `answer()`.
    fn write_app(&self, dependency: &str, expected: i64) {
        self.write(
            "app/Avocet.toml",
            &format!("[package]\nname = \"calc\"\nversion = \"0.1.0\"\n\n[dependencies]\nanswer-sys = {dependency}\n"),
        );
        self.write(
            "app/src/main.avo",
            &format!("use answer_sys\n\nfn main() {{\n    println(answer_sys.answer())\n}}\n\ntest \"built library\" {{\n    assert answer_sys.answer() == {expected}\n}}\n"),
        );
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = avocet();
        command
            .args(args)
            .arg("--manifest-path")
            .arg(self.0.join("app/Avocet.toml"));
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> Output {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {}", text(&out));
        out
    }

    fn fails(&self, args: &[&str], expected: &str) -> String {
        let out = self.run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", text(&out));
        assert!(
            stderr(&out).contains(expected),
            "{expected}: {}",
            text(&out)
        );
        stderr(&out)
    }

    fn native_dir(&self) -> PathBuf {
        self.0.join("app/.avocet/build/native")
    }

    /// The directories of the published results.
    fn results(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for file in files_below(&self.native_dir()) {
            if file.to_string_lossy().ends_with(".build-info.json") {
                found.push(file.parent().unwrap().to_path_buf());
            }
        }
        found
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        // The files of a Git snapshot are read-only.
        for file in files_below(&self.0) {
            if let Ok(meta) = fs::metadata(&file) {
                let mut permissions = meta.permissions();
                if permissions.readonly() {
                    make_writable(&mut permissions);
                    let _ = fs::set_permissions(&file, permissions);
                }
            }
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn make_writable(permissions: &mut fs::Permissions) {
    use std::os::unix::fs::PermissionsExt;
    permissions.set_mode(permissions.mode() | 0o200);
}

#[cfg(not(unix))]
#[allow(clippy::permissions_set_readonly_false)]
fn make_writable(permissions: &mut fs::Permissions) {
    permissions.set_readonly(false);
}

fn files_below(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            out.extend(files_below(&entry.path()));
        } else {
            out.push(entry.path());
        }
    }
    out.sort();
    out
}

fn contents_below(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    files_below(dir)
        .into_iter()
        .map(|file| {
            let bytes = fs::read(&file).unwrap();
            (file, bytes)
        })
        .collect()
}

fn library_file() -> &'static str {
    if cfg!(windows) {
        "answer.dll"
    } else {
        "libanswer.so"
    }
}

/// Whether C sources can be built here: not on macOS, and only with a C compiler. The tests of
/// this process share one answer, because they would share the directory of the attempt too.
fn has_toolchain() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(find_toolchain)
}

fn find_toolchain() -> bool {
    if cfg!(target_os = "macos") {
        return false;
    }
    let tree = Tree::new("probe");
    tree.write_sys("sys", 1);
    tree.write_app("{ path = \"../sys\" }", 1);
    let out = tree.run(&["test"]);
    if stderr(&out).contains("NATIVE_TOOLCHAIN_UNAVAILABLE") {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_NATIVE").is_none(),
            "{}",
            text(&out)
        );
        return false;
    }
    true
}

/// Makes the C toolchain impossible to find, so a command that looks for it fails.
fn without_toolchain(command: &mut Command) -> &mut Command {
    if cfg!(windows) {
        command
            .env("ProgramFiles(x86)", "C:\\no-such-directory")
            .env("ProgramFiles", "C:\\no-such-directory")
    } else {
        command.env("AVOCET_CC", "/no-such-directory/cc")
    }
}

#[test]
fn a_path_package_is_built_run_and_tested_in_both_profiles() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("path");
    tree.write_sys("sys", 42);
    tree.write_app("{ path = \"../sys\" }", 42);
    let sources = contents_below(&tree.0.join("sys"));

    tree.ok(&["check"]);
    assert!(!tree.native_dir().exists(), "check must not build");
    assert!(stdout(&tree.ok(&["test"])).contains("built library"));
    assert_eq!(stdout(&tree.ok(&["run"])), "42");
    assert_eq!(stdout(&tree.ok(&["run", "--release"])), "42");

    for (profile, flags) in [
        ("debug", &["build"][..]),
        ("release", &["build", "--release"]),
    ] {
        // `run` made the program and the library beside it.
        let built = tree.ok(flags);
        assert!(stdout(&built).contains("Reused cached"), "{}", text(&built));
        let output = tree.0.join("app/target").join(profile);
        let exe = format!("calc{}", std::env::consts::EXE_SUFFIX);
        // The program works wherever the two files are, without the cache.
        let moved = tree.0.join(format!("moved {profile}"));
        fs::create_dir_all(&moved).unwrap();
        for file in [exe.as_str(), library_file()] {
            fs::copy(output.join(file), moved.join(file)).unwrap();
        }
        let hidden = tree.0.join("hidden");
        fs::rename(tree.native_dir(), &hidden).unwrap();
        let started = Command::new(moved.join(&exe)).output().unwrap();
        fs::rename(&hidden, tree.native_dir()).unwrap();
        assert!(started.status.success(), "{profile}: {started:?}");
        assert_eq!(stdout(&started), "42", "{profile}");
        check_library(&moved.join(library_file()), profile);
        let program = fs::read(moved.join(&exe)).unwrap();
        let cache = b".avocet/build/native";
        assert!(
            cfg!(windows) || !program.windows(cache.len()).any(|part| part == cache),
            "{profile}: the program names the cache directory"
        );
    }
    assert_eq!(contents_below(&tree.0.join("sys")), sources);
}

/// Both profiles use the release C runtime on Windows. On Linux the library has its `soname`.
fn check_library(path: &Path, profile: &str) {
    let bytes = fs::read(path).unwrap();
    if cfg!(windows) {
        let file = object::File::parse(&*bytes).unwrap();
        let imports: Vec<String> = file
            .imports()
            .unwrap()
            .iter()
            .map(|import| String::from_utf8_lossy(import.library()).to_ascii_uppercase())
            .collect();
        let has = |name: &str| imports.iter().any(|import| import == name);
        assert!(has("VCRUNTIME140.DLL"), "{profile}: {imports:?}");
        assert!(has("USER32.DLL"), "{profile}: {imports:?}");
        assert!(
            !imports
                .iter()
                .any(|i| i == "VCRUNTIME140D.DLL" || i == "UCRTBASED.DLL"),
            "{profile}: {imports:?}"
        );
    } else {
        let out = Command::new("readelf").arg("-d").arg(path).output();
        if let Ok(out) = out {
            assert!(
                stdout(&out).contains("soname: [libanswer.so]"),
                "{}",
                text(&out)
            );
        }
    }
}

fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", text(&out));
    stdout(&out)
}

/// Commits a release of `answer-sys` whose `answer()` returns `value`.
fn release(tree: &Tree, tag: &str, value: i64) {
    let repo = tree.0.join("repo");
    tree.write_sys("repo", value);
    if !repo.join(".git").exists() {
        git(&repo, &["init", "--quiet"]);
        git(&repo, &["config", "user.email", "ci@avocet.dev"]);
        git(&repo, &["config", "user.name", "Avocet CI"]);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", tag]);
    git(&repo, &["tag", tag]);
}

#[test]
fn a_git_package_is_built_outside_its_snapshot() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("git");
    release(&tree, "v0.1.0", 7);
    let url = tree.0.join("repo").to_string_lossy().replace('\\', "/");
    let dependency = |tag: &str| format!("{{ git = \"{url}\", tag = \"{tag}\" }}");
    tree.write_app(&dependency("v0.1.0"), 7);
    assert_eq!(stdout(&tree.ok(&["run"])), "7");
    let deps = tree.0.join("app/.avocet/deps/snapshots");
    let snapshots = contents_below(&deps);
    assert!(!snapshots.is_empty());
    let lock = fs::read(tree.0.join("app/Avocet.lock")).unwrap();
    for mode in ["--offline", "--locked", "--frozen"] {
        fs::remove_dir_all(tree.native_dir()).unwrap();
        tree.ok(&["build", mode]);
        tree.ok(&["test", mode]);
    }
    assert_eq!(stdout(&tree.ok(&["run", "--release", "--frozen"])), "7");
    assert_eq!(contents_below(&deps), snapshots);
    assert_eq!(fs::read(tree.0.join("app/Avocet.lock")).unwrap(), lock);

    // The library of the new release replaces the previous one.
    let before = tree.results().len();
    let built = || contents_below(&tree.native_dir());
    let libraries = built();
    release(&tree, "v0.2.0", 8);
    tree.write_app(&dependency("v0.2.0"), 8);
    tree.ok(&["pkg", "update"]);
    assert_eq!(built(), libraries, "pkg update must not build");
    assert_eq!(stdout(&tree.ok(&["run"])), "8");
    assert_ne!(built(), libraries);
    assert_eq!(tree.results().len(), before);

    // A changed snapshot is refused before anything is built from it.
    let source = files_below(&deps)
        .into_iter()
        .filter(|file| file.ends_with("native/answer.c"))
        .find(|file| fs::read_to_string(file).unwrap().contains("return 8"))
        .unwrap();
    let mut permissions = fs::metadata(&source).unwrap().permissions();
    make_writable(&mut permissions);
    fs::set_permissions(&source, permissions).unwrap();
    fs::write(&source, "int broken;\n").unwrap();
    let libraries = built();
    tree.fails(&["build"], "SOURCE_INTEGRITY");
    assert_eq!(built(), libraries);
}

#[test]
fn a_library_package_builds_its_c_sources() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("library");
    tree.write_sys("app", 1);
    let built = tree.ok(&["build"]);
    let results = tree.results();
    assert_eq!(results.len(), 1);
    let library = results[0].join(library_file());
    let named = |out: &Output| {
        let shown = stdout(out).replace('\\', "/");
        let name = library.file_name().unwrap().to_string_lossy().into_owned();
        shown.contains("answer (answer-sys): ") && shown.contains(&name)
    };
    assert!(named(&built), "{}", text(&built));
    let reused = tree.ok(&["build"]);
    assert!(
        stdout(&reused).contains("Reused cached"),
        "{}",
        text(&reused)
    );
    assert!(named(&reused), "{}", text(&reused));
    let output = tree.0.join("app/target/debug");
    assert!(!output.join(library_file()).exists());

    // The archive has the Avocet objects only.
    let archive = files_below(&output)
        .into_iter()
        .find(|f| f.extension().is_some_and(|e| e == "lib" || e == "a"))
        .unwrap();
    let bytes = fs::read(&archive).unwrap();
    let archive = object::read::archive::ArchiveFile::parse(&*bytes).unwrap();
    let mut objects = 0;
    for member in archive.members() {
        let data = member.unwrap().data(&*bytes).unwrap();
        let Ok(file) = object::File::parse(data) else {
            continue;
        };
        objects += 1;
        for symbol in file.symbols().filter(|s| s.is_definition()) {
            assert_ne!(symbol.name().unwrap().trim_start_matches('_'), "answer");
        }
    }
    assert!(objects > 0);

    tree.write(
        "app/native/answer.c",
        "int broken(void) { return missing; }\n",
    );
    let err = tree.fails(&["build"], "NATIVE_BUILD_FAILED");
    assert!(
        err.contains("package 'answer-sys'") && err.contains("missing"),
        "{err}"
    );
}

#[test]
fn the_workspace_build_follows_c_changes() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("cache");
    tree.write_sys("sys", 1);
    tree.write_app("{ path = \"../sys\" }", 1);
    let build = |expected: &str, native: &str| {
        let out = tree.ok(&["build", "--verbose"]);
        assert!(
            stdout(&out).contains(expected),
            "{expected}: {}",
            text(&out)
        );
        assert!(
            stderr(&out).contains(&format!("native: {native} 'answer'")),
            "{native}: {}",
            text(&out)
        );
    };
    let exe = tree
        .0
        .join("app/target/debug")
        .join(format!("calc{}", std::env::consts::EXE_SUFFIX));
    let started = || stdout(&Command::new(&exe).output().unwrap());
    build("Built [debug]", "built");
    build("Reused cached [debug]", "reused");
    tree.write_sys("sys", 2);
    build("Built [debug]", "built");
    assert_eq!(started(), "2");
    // A header that only the C source includes.
    tree.write("sys/native/part.h", "#define PART 10\n");
    build("Built [debug]", "built");
    assert_eq!(started(), "12");
    build("Reused cached [debug]", "reused");

    // A damaged library is made again. Its contents need not be the same, so the program may be
    // linked again as well.
    for dir in tree.results() {
        fs::write(dir.join(library_file()), "damaged").unwrap();
    }
    tree.ok(&["build"]);
    assert_eq!(started(), "12");
    assert_eq!(stdout(&tree.ok(&["run"])), "12");
}

/// Another compiler, or another version of it, does not reuse the library.
#[cfg(target_os = "linux")]
#[test]
fn another_compiler_builds_again() {
    use std::os::unix::fs::PermissionsExt;
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("compiler");
    tree.write_sys("sys", 1);
    tree.write_app("{ path = \"../sys\" }", 1);
    let wrapper = tree.0.join("my-cc");
    let real = std::env::var("AVOCET_CC").unwrap_or_else(|_| "cc".to_string());
    for version in 1..=2 {
        let script = format!("#!/bin/sh\n# {version}\nexec {real} \"$@\"\n");
        fs::write(&wrapper, script + &"\n".repeat(version)).unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        for state in ["built", "reused"] {
            let out = tree
                .command(&["build", "--verbose"])
                .env("AVOCET_CC", &wrapper)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", text(&out));
            assert!(
                stderr(&out).contains(&format!("native: {state} 'answer'")),
                "{version} {state}: {}",
                text(&out)
            );
        }
        assert_eq!(tree.results().len(), 1);
    }
}

#[test]
fn commands_running_together_and_killed_commands_leave_a_usable_cache() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("together");
    tree.write_sys("sys", 5);
    tree.write_app("{ path = \"../sys\" }", 5);
    // End a build as soon as its compiler has a directory to work in.
    let mut killed = tree
        .command(&["build"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let staging = tree.native_dir().join("staging");
    let deadline = Instant::now() + Duration::from_secs(60);
    while fs::read_dir(&staging).map_or(0, |entries| entries.count()) == 0 {
        assert!(Instant::now() < deadline, "the build did not start");
        assert!(
            killed.try_wait().unwrap().is_none(),
            "the build ended early"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    killed.kill().unwrap();
    killed.wait().unwrap();

    let commands: Vec<_> = (0..3)
        .map(|_| {
            tree.command(&["test"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for command in commands {
        let out = command.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", text(&out));
    }
    assert_eq!(tree.results().len(), 1);
    assert_eq!(stdout(&tree.ok(&["run"])), "5");
}

#[test]
fn a_built_library_is_not_replaced_by_name() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("names");
    tree.write_sys("sys", 3);
    tree.write_app("{ path = \"../sys\" }", 3);
    // A library of the same name in a `-L` directory is neither linked nor loaded.
    let decoy = tree.0.join("decoy");
    fs::create_dir_all(&decoy).unwrap();
    for name in [library_file(), "answer.lib"] {
        fs::write(decoy.join(name), "not a library").unwrap();
    }
    let decoy = decoy.to_string_lossy().into_owned();
    tree.ok(&["test", "-L", &decoy]);
    assert_eq!(stdout(&tree.ok(&["run", "-L", &decoy])), "3");
    // `-l` replaces the libraries that headers imply, not the built ones.
    let system = if cfg!(windows) { "user32" } else { "m" };
    assert_eq!(stdout(&tree.ok(&["run", "-l", system])), "3");
    let unknown = tree.run(&["build", "-l", "no_such_library_rfc29"]);
    assert!(!unknown.status.success());
    assert!(
        stderr(&unknown).contains("answer (answer-sys, built from source)"),
        "{}",
        text(&unknown)
    );

    // Two packages that build a library of one name.
    tree.write_sys("other", 4);
    let manifest = fs::read_to_string(tree.0.join("other/Avocet.toml")).unwrap();
    tree.write(
        "other/Avocet.toml",
        &manifest.replace("\"answer-sys\"", "\"other-sys\""),
    );
    tree.write_app(
        "{ path = \"../sys\" }\nother-sys = { path = \"../other\" }",
        3,
    );
    for command in ["check", "build"] {
        let err = tree.fails(&[command], "NATIVE_NAME_CONFLICT");
        assert!(
            err.contains("answer-sys") && err.contains("other-sys"),
            "{err}"
        );
    }
}

/// A program that is still running keeps its library when a new one is built.
#[test]
fn a_running_program_keeps_its_library() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("running");
    tree.write_sys("sys", 1);
    tree.write_app("{ path = \"../sys\" }", 1);
    tree.write(
        "app/src/main.avo",
        "use answer_sys\nuse std.io\n\nfn main() {\n    println(answer_sys.answer())\n    match io.read_line() {\n        Ok(_) => println(answer_sys.answer())\n        Err(_) => println(0)\n    }\n}\n",
    );
    tree.ok(&["build"]);
    let output = tree.0.join("app/target/debug");
    let mut running = tree
        .command(&["run"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut shown = BufReader::new(running.stdout.take().unwrap());
    let mut first = String::new();
    shown.read_line(&mut first).unwrap();
    tree.write_sys("sys", 2);
    // The program uses the copy beside it, so nobody waits for it to end.
    let tested = tree.ok(&["test"]);
    assert!(!stderr(&tested).contains("waiting"), "{}", text(&tested));
    let out = tree.run(&["build"]);
    if cfg!(windows) {
        // Windows does not replace files in use, and the command says so.
        assert!(!out.status.success(), "{}", text(&out));
    } else {
        assert!(out.status.success(), "{}", text(&out));
    }
    // This closes the program's standard input, which it waits for.
    assert!(running.wait().unwrap().success());
    let mut second = String::new();
    shown.read_line(&mut second).unwrap();
    assert_eq!((first.trim(), second.trim()), ("1", "1"));
    tree.ok(&["build"]);
    let left = files_below(&output)
        .into_iter()
        .filter(|file| {
            let name = file.file_name().unwrap().to_string_lossy();
            name.starts_with('.') && name.contains("answer")
        })
        .count();
    assert_eq!(left, 0);
}

/// `run --error-format ai-json` starts standard error with its report, not with the messages of
/// the C compiler.
#[test]
fn compiler_messages_do_not_precede_the_report_of_run() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("messages");
    let message = "#pragma message(\"note from C\")\n";
    tree.write_sys("sys", 1);
    tree.write_app("{ path = \"../sys\" }", 1);
    tree.write("sys/native/part.h", &format!("{message}#define PART 0\n"));
    let run = tree.ok(&["run", "--error-format", "ai-json"]);
    assert!(stderr(&run).starts_with('{'), "{}", text(&run));
    tree.write("sys/native/part.h", &format!("{message}#define PART 1\n"));
    let run = tree.ok(&["run"]);
    assert!(stderr(&run).contains("note from C"), "{}", text(&run));
}

/// These commands succeed on a machine without a C toolchain, so they do not run one.
#[test]
fn other_commands_do_not_look_for_a_compiler() {
    let tree = Tree::new("analysis");
    tree.write_sys("sys", 1);
    tree.write_app("{ path = \"../sys\" }", 1);
    let run = |args: &[&str]| without_toolchain(&mut tree.command(args)).output().unwrap();
    let docs = tree.0.join("docs").to_string_lossy().into_owned();
    for args in [
        &["check"][..],
        &["build", "--emit-obj"],
        &[
            "build",
            "--emit-obj",
            "--target",
            "aarch64-unknown-linux-gnu",
        ],
        &["doc", "-o", &docs],
        &["pkg", "tree"],
        &["pkg", "lock"],
    ] {
        let out = run(args);
        assert!(out.status.success(), "{args:?}: {}", text(&out));
    }
    // WASM has no native libraries; the program's `use c` is what it reports.
    let wasm = run(&["build", "--target", "wasm32-wasip2"]);
    assert!(!stderr(&wasm).contains("NATIVE_"), "{}", text(&wasm));
    assert!(!tree.native_dir().exists());

    if !cfg!(target_os = "macos") {
        for command in ["build", "run", "test"] {
            let out = run(&[command]);
            assert_eq!(out.status.code(), Some(2), "{command}: {}", text(&out));
            assert!(
                stderr(&out).contains("NATIVE_TOOLCHAIN_UNAVAILABLE"),
                "{command}: {}",
                text(&out)
            );
        }
        assert!(!tree.native_dir().exists());
    }

    // `check` still reports a declaration that cannot work.
    fs::remove_file(tree.0.join("sys/native/answer.c")).unwrap();
    let out = run(&["check"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        stderr(&out).contains("sources entry 'native/answer.c' is not an existing file"),
        "{}",
        text(&out)
    );
}

#[test]
fn targets_that_cannot_be_built_are_reported() {
    let tree = Tree::new("targets");
    tree.write_sys("sys", 1);
    tree.write_app("{ path = \"../sys\" }", 1);
    let target = if cfg!(target_arch = "aarch64") {
        "x86_64-unknown-linux-gnu"
    } else {
        "aarch64-unknown-linux-gnu"
    };
    let err = tree.fails(&["build", "--target", target], "NATIVE_TARGET_UNSUPPORTED");
    assert!(err.contains(target) && err.contains("answer-sys"), "{err}");
    if cfg!(target_os = "macos") {
        for command in ["build", "run", "test"] {
            tree.fails(&[command], "NATIVE_TARGET_UNSUPPORTED");
        }
    }
    // An item for another platform changes nothing.
    let other = if cfg!(windows) { "linux" } else { "windows" };
    tree.write(
        "sys/Avocet.toml",
        &format!("[package]\nname = \"answer-sys\"\n\n[[native.build]]\nname = \"answer\"\nlanguage = \"c\"\nkind = \"shared\"\nplatforms = [\"{other}\"]\nsources = [\"missing.c\"]\n"),
    );
    tree.write(
        "sys/src/lib.avo",
        "pub fn answer() -> i64 {\n    return 1\n}\n",
    );
    let ran = without_toolchain(&mut tree.command(&["test"]))
        .output()
        .unwrap();
    assert!(ran.status.success(), "{}", text(&ran));
    assert!(!tree.native_dir().exists());
}

impl Tree {
    /// Makes `answer-sys` a C++ library that keeps its exceptions to itself.
    fn write_cpp_sys(&self, dir: &str) {
        self.write_sys(dir, 0);
        self.write(
            &format!("{dir}/Avocet.toml"),
            "[package]\nname = \"answer-sys\"\nversion = \"0.1.0\"\n\n[native]\ninclude-dirs = [\"native\"]\n\n[[native.build]]\nname = \"answer\"\nlanguage = \"cpp\"\nstandard = \"c++20\"\nkind = \"shared\"\nsources = [\"native/answer.cpp\", \"native/seven.c\"]\n",
        );
        self.write(
            &format!("{dir}/native/answer.h"),
            "#include <stdint.h>\n#ifdef __cplusplus\nextern \"C\" {\n#endif\n#ifdef _WIN32\n__declspec(dllexport)\n#endif\nint64_t answer(void);\n#ifdef __cplusplus\n}\n#endif\n",
        );
        self.write(
            &format!("{dir}/native/seven.c"),
            "int seven(void) { return 7; }\n",
        );
        self.write(
            &format!("{dir}/native/answer.cpp"),
            "#include \"answer.h\"\n#include <concepts>\n#include <map>\n#include <stdexcept>\n#include <string>\nextern \"C\" int seven(void);\ntemplate <std::integral T> T twice(T x) { return x * 2; }\nstatic const std::map<std::string, int> numbers{{\"six\", 6}};\nint64_t answer(void) {\n    try {\n        return numbers.at(\"none\");\n    } catch (const std::out_of_range &) {\n        return twice(numbers.at(\"six\") * seven());\n    }\n}\n",
        );
    }
}

#[test]
fn a_cpp_package_is_built_run_and_tested_in_both_profiles() {
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("cpp");
    tree.write_cpp_sys("sys");
    tree.write_app("{ path = \"../sys\" }", 84);
    let out = tree.ok(&["run"]);
    assert_eq!(stdout(&out).lines().last(), Some("84"), "{}", text(&out));
    tree.ok(&["test"]);
    let program = tree
        .0
        .join(format!("release/calc{}", std::env::consts::EXE_SUFFIX));
    fs::create_dir_all(program.parent().unwrap()).unwrap();
    tree.ok(&["build", "--release", "-o", program.to_str().unwrap()]);
    // Away from the cache: the program uses the copy beside it.
    let moved = tree.0.join("moved");
    fs::create_dir_all(&moved).unwrap();
    for file in [program.clone(), program.with_file_name(library_file())] {
        fs::copy(&file, moved.join(file.file_name().unwrap())).unwrap();
    }
    fs::remove_dir_all(tree.native_dir()).unwrap();
    fs::remove_dir_all(program.parent().unwrap()).unwrap();
    let out = Command::new(moved.join(program.file_name().unwrap()))
        .output()
        .unwrap();
    assert_eq!(stdout(&out), "84", "{}", text(&out));
}

/// `AVOCET_CXX` picks the C++ compiler, which only C++ libraries need.
#[cfg(target_os = "linux")]
#[test]
fn the_cpp_compiler_is_separate_from_the_c_compiler() {
    use std::os::unix::fs::PermissionsExt;
    if !has_toolchain() {
        return;
    }
    let tree = Tree::new("cxx");
    let missing = "/no-such-directory/c++";
    tree.write_sys("sys", 1);
    tree.write_app("{ path = \"../sys\" }", 1);
    let out = tree
        .command(&["test"])
        .env("AVOCET_CXX", missing)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));

    tree.write_cpp_sys("sys");
    tree.write_app("{ path = \"../sys\" }", 84);
    let out = tree
        .command(&["build"])
        .env("AVOCET_CXX", missing)
        .output()
        .unwrap();
    let err = stderr(&out);
    assert!(
        err.contains("NATIVE_TOOLCHAIN_UNAVAILABLE: AVOCET_CXX names '/no-such-directory/c++'"),
        "{err}"
    );
    let wrapper = tree.0.join("my-c++");
    for version in 1..=2 {
        let script = format!("#!/bin/sh\n# {version}\nexec c++ \"$@\"\n");
        fs::write(&wrapper, script + &"\n".repeat(version)).unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        for state in ["built", "reused"] {
            let out = tree
                .command(&["build", "--verbose"])
                .env("AVOCET_CXX", &wrapper)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", text(&out));
            assert!(
                stderr(&out).contains(&format!("native: {state} 'answer'")),
                "{version} {state}: {}",
                text(&out)
            );
        }
    }
}
