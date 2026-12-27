//! Week 86 (GEN-2): declared defaults of functions, methods and fields.
//!
//! - Another module's or package's defaults resolve names in the defining module and run on
//!   every call or construction, under `test`, Debug and Release.
//! - Field defaults are ordinary expressions (P5), and a default at the same byte position in
//!   two files keeps its own value.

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
    let dir = std::env::temp_dir().join(format!("avocet_w86_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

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

/// `tally()` prints once per evaluation of its default, so it appears twice.
const DEFAULTS_MAIN_OUTPUT: &str = "\
1 2
a:12:false
b:3:false
default evaluated
1
default evaluated
1
1
z
t10 2 11
0 12
24
13
2 a 999
";

#[test]
fn defaults_of_a_sibling_module_run_in_every_backend() {
    let main = repo().join("tests/ui/modules/defaults_main.avo");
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
        text(&test).contains("1 passed; 0 failed"),
        "{}",
        text(&test)
    );

    let dir = scratch("siblings");
    for (profile, stdout) in run_native(&[main.as_os_str()], &dir) {
        assert_eq!(stdout, DEFAULTS_MAIN_OUTPUT, "{profile}");
    }
}

#[test]
fn list_field_defaults_build_and_run() {
    let fixture = repo().join("tests/ui/parity/field_default_list.avo");
    let dir = scratch("field_list");
    for (profile, stdout) in run_native(&[fixture.as_os_str()], &dir) {
        assert_eq!(stdout, "2\n", "{profile}");
    }
}

#[test]
fn defaults_of_dependency_packages_run_in_every_backend() {
    let root = scratch("packages");
    write(
        &root.join("Avocet.toml"),
        "[workspace]\nmembers = [\"ui\", \"app\"]\ndefault-member = \"app\"\n",
    );
    write(
        &root.join("ui/Avocet.toml"),
        "[package]\nname = \"ui\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    );
    write(
        &root.join("ui/src/lib.avo"),
        r#"const GAP: i64 = 4

fn default_gap() -> i64 {
    return GAP * 2
}

pub enum Node<M> {
    Text(str)
    Button(str, M)
}

pub struct Style {
    pub gap: i64 = default_gap()
    pub tags: [str] = ["base"]
}

pub fn text<M>(s: str, style: Style = Style {}) -> Node<M> {
    return Node.Text("{s}/{style.gap}/{style.tags.len()}")
}

pub fn button<M>(label: str, msg: M, extra: [M] = []) -> [Node<M>] {
    let mut out = [Node.Button(label, msg)]
    for m in extra {
        out.push(Node.Button(label, m))
    }
    return out
}
"#,
    );
    write(
        &root.join("app/Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nui = { path = \"../ui\" }\n",
    );
    write(
        &root.join("app/src/main.avo"),
        r#"use ui

enum Msg {
    Inc
    Dec
}

fn default_gap() -> i64 {
    return -1
}

fn show(n: ui.Node<Msg>) -> str {
    match n {
        ui.Node.Text(s) => "text {s}",
        ui.Node.Button(s, m) => match m {
            Msg.Inc => "button {s} inc",
            Msg.Dec => "button {s} dec",
        },
    }
}

fn main() {
    println(show(ui.text<Msg>("a")))
    println(show(ui.text<Msg>("b", ui.Style { gap: 1 })))
    let one = ui.button<Msg>("+", Msg.Inc)
    println(one.len())
    let two = ui.button<Msg>("+", Msg.Inc, [Msg.Dec])
    println(show(two[1]))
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
            stdout, "text a/8/1\ntext b/1/1\n1\nbutton + dec\n",
            "{profile}"
        );
    }
}
