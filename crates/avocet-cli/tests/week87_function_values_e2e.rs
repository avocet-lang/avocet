//! Week 87 (FN-1, FN-3, P8, P9): function values of every value type and source.
//!
//! - Function values take, return and capture records, enums, tuples, optionals, results,
//!   generic record instances, lists, maps and other function values, with the results of
//!   direct calls, under the strict allocation audit and in Debug and Release.
//! - Functions, instantiated generics (`ident<i64>`, `ui.text<Msg>`), lambdas with captures and
//!   tuple variant constructors become function values, also from another module or package.
//! - Lists of payload enums and generic record instances are released natively (P8, P9).
//! - `wasm32-wasip2` builds report function values as unsupported operations.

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
    let dir = std::env::temp_dir().join(format!("avocet_w87_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

/// Checks `args`, runs its tests under the strict audit and returns the stdout of `run`, a
/// Debug build and a Release build.
fn every_backend(
    args: &[&std::ffi::OsStr],
    dir: &Path,
    passed: &str,
) -> Vec<(&'static str, String)> {
    let check = avocet().arg("check").args(args).output().unwrap();
    assert!(check.status.success(), "{}", text(&check));
    let test = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .args(args)
        .output()
        .unwrap();
    assert!(test.status.success(), "{}", text(&test));
    assert!(text(&test).contains(passed), "{}", text(&test));

    let stdout = |output: &Output| String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    let run = avocet().arg("run").args(args).output().unwrap();
    assert!(run.status.success(), "run: {}", text(&run));
    let mut runs = vec![("run", stdout(&run))];
    let executable = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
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
        runs.push((profile, stdout(&run)));
    }
    runs
}

#[test]
fn function_values_of_every_type_match_direct_calls() {
    let fixture = repo().join("tests/ui/pass/function_values_abi.avo");
    let dir = scratch("abi");
    for (backend, stdout) in every_backend(&[fixture.as_os_str()], &dir, "6 passed; 0 failed") {
        assert_eq!(stdout, "12 z\n<s>\n3\nx\n2\n2\n2\n14\n7\n4\n", "{backend}");
    }
}

#[test]
fn function_values_of_another_module_run_in_every_backend() {
    let main = repo().join("tests/ui/modules/fnvalues_main.avo");
    let dir = scratch("modules");
    for (backend, stdout) in every_backend(&[main.as_os_str()], &dir, "2 passed; 0 failed") {
        assert_eq!(stdout, "8\n5\n2\n3\ns\n", "{backend}");
    }
}

#[test]
fn function_values_of_a_dependency_package_run_in_every_backend() {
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
        r#"pub fn text<M>(msg: M, s: str) -> [M] {
    let mut out = [msg]
    if s.len() > 1 {
        out.push(msg)
    }
    return out
}

pub fn count(xs: [str]) -> i64 {
    return xs.len()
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
    Set(i64)
}

fn render(view: fn(Msg, str) -> [Msg], m: Msg, s: str) -> i64 {
    return view(m, s).len()
}

fn measure(size: fn([str]) -> i64, xs: [str]) -> i64 {
    return size(xs)
}

test "package function values" {
    assert render(ui.text<Msg>, Msg.Set(1), "ab") == ui.text<Msg>(Msg.Set(1), "ab").len()
    let size = ui.count
    assert measure(size, ["x", "y"]) == 2
}

fn main() {
    println(render(ui.text<Msg>, Msg.Inc, "ab"))
    let extra = ["x", "y", "z"]
    println(render(|m: Msg, s: str| ui.text<Msg>(m, s + extra[0]), Msg.Inc, "a"))
    println(measure(ui.count, extra))
    let view = ui.text<Msg>
    println(view(Msg.Set(2), "q").len())
}
"#,
    );
    let manifest = root.join("Avocet.toml");
    let out = scratch("packages_out");
    for (backend, stdout) in every_backend(
        &["--manifest-path".as_ref(), manifest.as_os_str()],
        &out,
        "1 passed; 0 failed",
    ) {
        assert_eq!(stdout, "2\n2\n3\n1\n", "{backend}");
    }
}

/// `wasm32-wasip2` lowers the list methods the checker expands into loops, but not function
/// values: a build that makes or calls one names the unsupported operation.
#[test]
fn wasi_builds_report_function_values_as_unsupported() {
    let dir = scratch("wasi");
    let source = dir.join("apply.avo");
    write(
        &source,
        "fn inc(x: i64) -> i64 {\n    return x + 1\n}\n\nfn apply(f: fn(i64) -> i64, x: i64) -> i64 {\n    return f(x)\n}\n\nfn main() {\n    println([1, 2].map(|x| x + 1).len())\n    println(apply(inc, 1))\n}\n",
    );
    let build = avocet()
        .arg("build")
        .arg("--target")
        .arg("wasm32-wasip2")
        .arg("-o")
        .arg(dir.join("apply.wasm"))
        .arg(&source)
        .output()
        .unwrap();
    assert!(!build.status.success(), "{}", text(&build));
    assert!(
        text(&build).contains("unsupported wasm32-wasip2 operations"),
        "{}",
        text(&build)
    );
}
