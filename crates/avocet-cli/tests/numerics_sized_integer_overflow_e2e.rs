//! Conversions, record fields and tuple elements of sized integers trap on overflow in Debug and
//! Release. `numerics_integer_boundary_matrix_e2e` covers the arithmetic operators of every type.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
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

const OVERFLOW_HELPERS: &str =
    "fn narrow(n: i64) -> i8 {\n    i8(n)\n}\n\nstruct Px {\n    x: u8\n}\n\n";

#[test]
fn sized_integer_conversion_and_field_overflow_trap_in_executables() {
    assert_sized_integer_traps("conversion_and_fields", &["print(\"{narrow(200)}\")"]);
}

#[test]
fn sized_integer_conversion_and_field_overflow_trap_in_executables_for_record_fields() {
    assert_sized_integer_traps(
        "record_fields",
        &["let mut p = Px { x: 250 }\n    p.x += 10\n    let v = p.x\n    print(\"{v}\")"],
    );
}

#[test]
fn sized_integer_conversion_and_field_overflow_trap_in_executables_for_tuple_elements() {
    assert_sized_integer_traps(
        "tuple_elements",
        &["let mut t: (u8, i64) = (250, 1)\n    t.0 += 10\n    let v = t.0\n    print(\"{v}\")"],
    );
}

fn assert_sized_integer_traps(group: &str, bodies: &[&str]) {
    let dir = scratch(group);
    let source = dir.join("main.avo");
    for body in bodies {
        fs::write(
            &source,
            format!("{OVERFLOW_HELPERS}fn main() {{\n    {body}\n}}\n"),
        )
        .unwrap();
        for (profile, run) in run_native(&source, &dir) {
            let stderr = String::from_utf8_lossy(&run.stderr);
            assert_eq!(run.status.code(), Some(101), "{body} ({profile}): {stderr}");
            assert!(stderr.contains("E3021"), "{body} ({profile}): {stderr}");
        }
    }

    fs::remove_dir_all(dir).unwrap();
}
