//! Week 85: `check` and native code generation agree (`v0.1.1` gate), and generics of other
//! modules and packages run (GEN-1).
//!
//! - Every `tests/ui/pass` fixture that `check` accepts compiles to a Debug and a Release object.
//! - Generic functions and methods of sibling modules and dependency packages, instantiated with
//!   the caller's records and enums, run the same under `test`, Debug and Release.
//! - Known mismatches stay pinned to the week that fixes them, so a fix must update this list.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_w85_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// `check` mismatches that a later week fixes: `(fixture, week, part of the build error)`.
const KNOWN_MISMATCHES: &[(&str, &str, &str)] = &[(
    "field_default_list.avo",
    "Week 86 (GEN-2)",
    "unsupported expression in contract clause",
)];

/// Builds `args` in Debug and in Release and returns each run's stdout.
fn run_native(args: &[&std::ffi::OsStr], dir: &Path) -> Vec<(&'static str, String)> {
    let executable = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
    let mut runs = Vec::new();
    for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&executable)
            .args(args)
            .output()
            .unwrap();
        assert!(build.status.success(), "{profile} build: {}", text(&build));
        let run = Command::new(&executable).output().unwrap();
        assert!(run.status.success(), "{profile} run: {}", text(&run));
        runs.push((
            profile,
            String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
        ));
    }
    runs
}

#[test]
fn checked_ui_fixtures_compile_in_debug_and_release() {
    let pass = repo().join("tests/ui/pass");
    let out = scratch("objects");
    let mut fixtures: Vec<PathBuf> = fs::read_dir(&pass)
        .unwrap()
        .map(|e| e.unwrap().path())
        // These need system headers or Python; the FFI suites build them when available.
        .filter(|p| {
            p.extension().is_some_and(|e| e == "avo")
                && !matches!(
                    p.file_name().unwrap().to_str().unwrap(),
                    "ffi_sqlite_pinning.avo" | "jit_ffi_libc.avo" | "jit_ffi_python.avo"
                )
        })
        .collect();
    fixtures.sort();

    let workers = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    let chunks: Vec<Vec<PathBuf>> = (0..workers)
        .map(|w| fixtures.iter().skip(w).step_by(workers).cloned().collect())
        .collect();
    let failures: Vec<String> = std::thread::scope(|scope| {
        let handles: Vec<_> = chunks
            .iter()
            .enumerate()
            .map(|(w, chunk)| {
                let out = &out;
                scope.spawn(move || {
                    let mut failures = Vec::new();
                    for path in chunk {
                        let name = path.file_name().unwrap().to_str().unwrap();
                        let check = avocet().arg("check").arg(path).output().unwrap();
                        if !check.status.success() {
                            continue;
                        }
                        for flags in [&[][..], &["--release"][..]] {
                            let build = avocet()
                                .args(["build", "--emit-obj"])
                                .args(flags)
                                .arg("-o")
                                .arg(out.join(format!("w{w}.obj")))
                                .arg(path)
                                .output()
                                .unwrap();
                            if !build.status.success() {
                                failures.push(format!("{name} {flags:?}: {}", text(&build)));
                            }
                        }
                    }
                    failures
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    });
    assert!(
        failures.is_empty(),
        "`check` accepted these fixtures, but code generation failed:\n{}",
        failures.join("\n")
    );
}

#[test]
fn known_mismatches_stay_pinned_to_their_week() {
    let dir = scratch("known");
    for (fixture, week, error) in KNOWN_MISMATCHES {
        let path = repo().join("tests/ui/parity").join(fixture);
        let check = avocet().arg("check").arg(&path).output().unwrap();
        assert!(check.status.success(), "{fixture}: {}", text(&check));
        let build = avocet()
            .args(["build", "--emit-obj", "-o"])
            .arg(dir.join("known.obj"))
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            !build.status.success() && text(&build).contains(error),
            "{fixture} builds now; remove it from KNOWN_MISMATCHES ({week}) and test it: {}",
            text(&build)
        );
    }
}

const GENERICS_MAIN_OUTPUT: &str = "\
2 ann 2
rename bob
k set 7
3
11
hello
eve
inc
";

#[test]
fn generics_of_sibling_modules_run_in_every_backend() {
    let main = repo().join("tests/ui/modules/generics_main.avo");
    let check = avocet().arg("check").arg(&main).output().unwrap();
    assert!(check.status.success(), "{}", text(&check));

    let test = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&main)
        .output()
        .unwrap();
    assert!(test.status.success(), "{}", text(&test));
    assert!(
        text(&test).contains("2 passed; 0 failed"),
        "{}",
        text(&test)
    );

    let dir = scratch("siblings");
    for (profile, stdout) in run_native(&[main.as_os_str()], &dir) {
        assert_eq!(stdout, GENERICS_MAIN_OUTPUT, "{profile}");
    }
}

#[test]
fn generic_impl_methods_specialize_for_float_and_string_receivers() {
    let fixture = repo().join("tests/ui/parity/generic_impl_values.avo");
    let test = avocet().arg("test").arg(&fixture).output().unwrap();
    assert!(test.status.success(), "{}", text(&test));
    let dir = scratch("generic_impl");
    for (profile, stdout) in run_native(&[fixture.as_os_str()], &dir) {
        assert_eq!(stdout, "5\n3\n7 seven\n1.5 true\n", "{profile}");
    }
}

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

#[test]
fn generics_of_dependency_packages_run_in_every_backend() {
    let root = scratch("packages");
    write(
        &root.join("Avocet.toml"),
        "[workspace]\nmembers = [\"core\", \"widgets\", \"app\"]\ndefault-member = \"app\"\n",
    );
    write(
        &root.join("core/Avocet.toml"),
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    );
    write(
        &root.join("core/src/lib.avo"),
        r#"pub enum Node<M> {
    Text(str)
    Button(str, M)
}

pub fn text<M>(s: str) -> Node<M> {
    return Node.Text(s)
}

pub fn button<M>(label: str, msg: M) -> Node<M> {
    return Node.Button(label, msg)
}
"#,
    );
    // A package between the app and `core` instantiates `core`'s generics with its own parameter.
    write(
        &root.join("widgets/Avocet.toml"),
        "[package]\nname = \"widgets\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ncore = { path = \"../core\" }\n",
    );
    write(
        &root.join("widgets/src/lib.avo"),
        r#"use core

pub fn labeled<M>(label: str, msg: M) -> [core.Node<M>] {
    return [core.text<M>(label), core.button<M>(label, msg)]
}
"#,
    );
    write(
        &root.join("app/Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\ncore = { path = \"../core\" }\nwidgets = { path = \"../widgets\" }\n",
    );
    write(
        &root.join("app/src/main.avo"),
        r#"use core
use widgets

enum Msg {
    Inc
    Dec
}

fn show(n: core.Node<Msg>) -> str {
    match n {
        core.Node.Text(s) => "text {s}",
        core.Node.Button(s, m) => match m {
            Msg.Inc => "button {s} inc",
            Msg.Dec => "button {s} dec",
        },
    }
}

fn main() {
    let nodes = widgets.labeled<Msg>("+", Msg.Inc)
    println(nodes.len())
    println(show(nodes[0]))
    println(show(nodes[1]))
    println(show(core.button<Msg>("-", Msg.Dec)))
}
"#,
    );
    let manifest = root.join("Avocet.toml");
    let check = avocet()
        .arg("check")
        .arg("--manifest-path")
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(check.status.success(), "{}", text(&check));
    let out = scratch("packages_out");
    for (profile, stdout) in run_native(&["--manifest-path".as_ref(), manifest.as_os_str()], &out) {
        assert_eq!(
            stdout, "2\ntext +\nbutton + inc\nbutton - dec\n",
            "{profile}"
        );
    }
}
