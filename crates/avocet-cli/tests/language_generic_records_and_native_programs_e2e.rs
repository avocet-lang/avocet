//! Whole programs with optionals, tuples and generic records, and the invariants of generic
//! records, in the JIT, Debug and Release.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/ui/pass")
        .join(name)
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_r3_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Builds `source` in Debug and in Release and runs both executables.
fn run_native(source: &Path, dir: &Path) -> Vec<(&'static str, Output)> {
    let executable = dir.join(if cfg!(windows) { "main.exe" } else { "main" });
    let mut runs = Vec::new();
    for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&executable)
            .arg(source)
            .output()
            .unwrap();
        assert!(build.status.success(), "{profile} build: {}", text(&build));
        runs.push((profile, Command::new(&executable).output().unwrap()));
    }
    runs
}

#[test]
fn week51_programs_print_the_same_lines_in_debug_and_release() {
    let cases: [(&str, &[&str]); 2] = [
        (
            "remediation_r3_lang.avo",
            &[
                "maybe 5 5",
                "either 41 3",
                "u8 255",
                "range -2 9",
                "nested 1 deep 5",
                "keys 13 0",
                "tuple 2 two 1 one",
            ],
        ),
        (
            "remediation_r3_generic_struct.avo",
            &["boxed 4 1 x", "small", "value 42", "checked 4"],
        ),
    ];
    let dir = scratch("native");
    for (name, expected) in cases {
        for (profile, run) in run_native(&fixture(name), &dir) {
            assert!(run.status.success(), "{name} ({profile}): {}", text(&run));
            let stdout = String::from_utf8_lossy(&run.stdout);
            let lines: Vec<&str> = stdout.lines().collect();
            assert_eq!(lines, expected, "{name} ({profile})");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn week51_inline_tests_pass_on_the_jit() {
    for name in [
        "remediation_r3_lang.avo",
        "remediation_r3_generic_struct.avo",
    ] {
        let output = avocet()
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .arg("test")
            .arg(fixture(name))
            .output()
            .unwrap();
        assert!(output.status.success(), "{name}: {}", text(&output));
        assert!(!text(&output).contains("memory audit failed"), "{name}");
    }
}

#[test]
fn generic_record_invariants_trap_on_construction_and_assignment() {
    let dir = scratch("generic_invariants");
    let source = dir.join("main.avo");
    let header = "struct Checked<T> {\n    value: T\n    count: i64\n    invariant count >= 0\n}\n";
    for body in [
        "let x = Checked<str> { value: \"x\", count: -1 }",
        "let mut x = Checked<str> { value: \"x\", count: 1 }\n    x.count = -1",
    ] {
        fs::write(
            &source,
            format!("{header}fn main() {{\n    {body}\n}}\ntest \"invalid\" {{\n    {body}\n}}\n"),
        )
        .unwrap();
        let jit = avocet()
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .arg("test")
            .arg(&source)
            .output()
            .unwrap();
        assert_eq!(jit.status.code(), Some(1), "{}", text(&jit));
        assert!(text(&jit).contains("E3014"), "{}", text(&jit));
        for (profile, run) in run_native(&source, &dir) {
            assert_eq!(run.status.code(), Some(101), "{profile}: {}", text(&run));
            assert!(text(&run).contains("E3014"), "{profile}: {}", text(&run));
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
