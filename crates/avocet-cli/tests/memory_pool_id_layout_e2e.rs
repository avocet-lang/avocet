//! `Pool<T>` stores elements through their `ValueDescriptorV1` (RFC-0025 stage 3), so two-word
//! `Id<T>` and `Id<T>?` and every other releasable value work in the JIT, Debug and Release.
//!
//! - `tests/llvm_values/pool_id_values.avo`: handles as elements, in local, field, parameter
//!   and return positions, with copies, stale handles and `none` elements.
//! - `tests/llvm_values/pool_value_kinds.avo`: narrow scalars, containers, optionals, enums and
//!   pools inside pools, whose release re-enters the runtime.
//! - `tests/llvm_values/discarded_results.avo`: pool, Map and list results that the program
//!   discards. Their calls, checks and releases still run.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const ID_VALUES: &str = "30368\nroot, parent 1, parent 1, root, gone, true\n1261385750\n";
const VALUE_KINDS: &str = "250 255 -5 -2147483648 1 1.5 true false\n\
    z1 a1 2 1 0 pair1 text1 none\n\
    t4/0 empty circle 2.5 s4/3 gone s4/3 false\n\
    6\n\
    37820\n";

fn avocet() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
    command.env("AVOCET_STRICT_ALLOC_AUDIT", "1");
    command
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/llvm_values")
        .join(name)
}

fn text(output: &Output) -> String {
    format!(
        "{:?}\n{}{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn assert_prints(output: &Output, expected: &str) {
    assert!(output.status.success(), "{}", text(output));
    let stdout = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    assert_eq!(stdout, expected, "{}", text(output));
}

/// Runs `source` under the strict allocation audit: as a Release executable, which must leave
/// exactly `fallbacks` functions to Cranelift, or with the JIT (also with slot canaries) and as
/// a Debug executable.
fn check_program(
    name: &str,
    source: &Path,
    expected: &str,
    fallbacks: usize,
    cranelift_fns: Option<&str>,
    release: bool,
) {
    let dir = std::env::temp_dir().join(format!(
        "avocet_pool_{name}_{release}_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let canaries: &[bool] = if release { &[] } else { &[false, true] };
    for &canary in canaries {
        let mut run = avocet();
        if canary {
            run.env("AVOCET_MAP_SLOT_CANARY", "1");
        }
        assert_prints(&run.arg("run").arg(source).output().unwrap(), expected);
    }
    let exe = dir.join(format!("{release}{}", std::env::consts::EXE_SUFFIX));
    let mut build = avocet();
    build.arg("build");
    if release {
        build.args(["--release", "--verbose"]);
        if fallbacks > 0 {
            build.arg("--allow-cranelift-fallback");
        }
        if let Some(fns) = cranelift_fns {
            build.env("AVOCET_TEST_CRANELIFT_FNS", fns);
        }
    }
    let out = build.arg("-o").arg(&exe).arg(source).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    if release {
        if text(&out).contains("LLVM -O3:") {
            let left = text(&out)
                .lines()
                .filter(|l| l.trim_start().starts_with('\'') && l.contains("' ("))
                .count();
            assert_eq!(left, fallbacks, "{}", text(&out));
        } else {
            assert!(
                std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
                "{}",
                text(&out)
            );
        }
    }
    let run = Command::new(&exe)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap();
    assert_prints(&run, expected);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn pools_of_ids_and_optional_ids_work_in_every_native_mode() {
    check_program(
        "ids",
        &fixture("pool_id_values.avo"),
        ID_VALUES,
        0,
        None,
        false,
    );
}

#[test]
fn pools_of_ids_and_optional_ids_work_in_every_native_mode_in_llvm_release() {
    check_program(
        "ids",
        &fixture("pool_id_values.avo"),
        ID_VALUES,
        0,
        None,
        true,
    );
}

#[test]
fn pools_of_every_storage_class_work_in_every_native_mode() {
    check_program(
        "kinds",
        &fixture("pool_value_kinds.avo"),
        VALUE_KINDS,
        0,
        None,
        false,
    );
}

#[test]
fn pools_of_every_storage_class_work_in_every_native_mode_in_llvm_release() {
    check_program(
        "kinds",
        &fixture("pool_value_kinds.avo"),
        VALUE_KINDS,
        0,
        None,
        true,
    );
}

/// Pin `parent` to Cranelift so it reads pools that LLVM code created and filled.
#[test]
fn llvm_and_cranelift_functions_share_a_pool_of_optional_ids() {
    check_program(
        "mixed",
        &fixture("pool_id_values.avo"),
        ID_VALUES,
        1,
        Some("parent"),
        false,
    );
}

#[test]
fn llvm_and_cranelift_functions_share_a_pool_of_optional_ids_in_llvm_release() {
    check_program(
        "mixed",
        &fixture("pool_id_values.avo"),
        ID_VALUES,
        1,
        Some("parent"),
        true,
    );
}

#[test]
fn discarded_results_keep_their_effects_and_releases() {
    check_program(
        "discarded",
        &fixture("discarded_results.avo"),
        "50051\n53\n50050\n",
        0,
        None,
        false,
    );
}

#[test]
fn discarded_results_keep_their_effects_and_releases_in_llvm_release() {
    check_program(
        "discarded",
        &fixture("discarded_results.avo"),
        "50051\n53\n50050\n",
        0,
        None,
        true,
    );
}

/// The read of an unused Map value is dropped, but not the check that its key exists.
#[test]
fn a_discarded_map_read_still_reports_a_missing_key() {
    let dir = std::env::temp_dir().join(format!("avocet_discarded_key_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("missing.avo");
    fs::write(
        &source,
        "pub fn main() {\n    let m: {i64: i64} = {1: 7}\n    m[2]\n    println(m.len)\n}\n",
    )
    .unwrap();
    for release in [false, true] {
        let exe = dir.join(format!("{release}{}", std::env::consts::EXE_SUFFIX));
        let mut build = avocet();
        build.arg("build");
        if release {
            build.arg("--release");
        }
        let out = build.arg("-o").arg(&exe).arg(&source).output().unwrap();
        assert!(out.status.success(), "{}", text(&out));
        let run = Command::new(&exe).output().unwrap();
        assert_eq!(run.status.code(), Some(101), "{}", text(&run));
        assert!(text(&run).contains("E3099"), "{}", text(&run));
    }
    fs::remove_dir_all(&dir).unwrap();
}
