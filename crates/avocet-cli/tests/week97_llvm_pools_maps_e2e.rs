//! Week 97 (LLVM-1/2 carry-over): `std.arena` pools and `Id<T>` handles, maps and nested
//! lists compile with LLVM and print what Debug prints.
//!
//! - `tests/ui/pass/remediation_r2_arena.avo` builds every function with LLVM.
//! - `tests/llvm_values/id_boundary.avo` passes `Id<T>` and `Id<T>?` between LLVM and the
//!   functions Cranelift keeps (`str.split`), so each host checks Cranelift's `i128` ABI.
//! - `tests/llvm_values/maps_nested.avo` builds every function with LLVM.
//! - `tests/llvm_values/fbip_receiver_reuse.avo` keeps a removed pool value alive past FBIP.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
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
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_week97_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn exe(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn build(source: &Path, release: bool, dest: &Path) -> Output {
    let mut cmd = avocet();
    cmd.arg("build");
    if release {
        cmd.arg("--release");
    }
    let out = cmd.arg("-o").arg(dest).arg(source).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    out
}

/// Whether the Release build used LLVM; without an LLVM compiler it must not be required.
fn used_llvm(out: &Output) -> bool {
    if stdout(out).contains("[LLVM -O3:") {
        return true;
    }
    assert!(
        std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
        "{}",
        text(out)
    );
    false
}

/// The `k/n` count after `key=` in the build summary.
fn count(out: &Output, key: &str) -> (usize, usize) {
    let summary = stdout(out);
    let counts = summary
        .split(&format!("{key}="))
        .nth(1)
        .and_then(|rest| rest.split([']', ',']).next())
        .unwrap_or_else(|| panic!("{}", text(out)));
    let (k, n) = counts.split_once('/').unwrap();
    (k.parse().unwrap(), n.parse().unwrap())
}

/// Builds `source` in Debug and Release, checks that Release compiles `llvm` of `fns`
/// functions with LLVM, leaving exactly `clif` to Cranelift, and that both print what Debug
/// prints (`expected`, when given).
fn debug_and_release(
    name: &str,
    source: &Path,
    fns: usize,
    llvm: usize,
    clif: &[&str],
    expected: Option<&str>,
) {
    let dir = scratch(name);
    let debug_exe = exe(&dir, "debug");
    build(source, false, &debug_exe);
    let debug = Command::new(&debug_exe).output().unwrap();
    assert!(debug.status.success(), "{}", text(&debug));
    if let Some(expected) = expected {
        assert_eq!(stdout(&debug), expected, "{}", text(&debug));
    }

    let release_exe = exe(&dir, "release");
    let out = build(source, true, &release_exe);
    if used_llvm(&out) {
        assert_eq!(count(&out, "llvm-fns"), (llvm, fns), "{}", text(&out));
        let stderr = String::from_utf8_lossy(&out.stderr);
        for f in clif {
            assert!(
                stderr.contains(&format!("'{f}' (operation ")),
                "{}",
                text(&out)
            );
        }
        if clif.is_empty() {
            assert!(!stderr.contains("leaves"), "{}", text(&out));
        }
        let release = Command::new(&release_exe).output().unwrap();
        assert_eq!(stdout(&release), stdout(&debug), "{}", text(&release));
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn arena_pools_compile_with_llvm_and_match_debug() {
    let source = repo().join("tests/ui/pass/remediation_r2_arena.avo");
    debug_and_release("arena", &source, 7, 7, &[], None);
}

#[test]
fn id_handles_cross_the_cranelift_boundary_with_llvm() {
    let source = repo().join("tests/llvm_values/id_boundary.avo");
    let expected = "clif 10 0\nclif 20 1001\n1020\n10201\n3 0 1\n1 1 1\n";
    let clif = ["clif_mix", "clif_echo", "clif_apply", "clif_pick"];
    debug_and_release("ids", &source, 10, 6, &clif, Some(expected));
}

#[test]
fn maps_and_nested_lists_compile_with_llvm_and_match_debug() {
    let source = repo().join("tests/llvm_values/maps_nested.avo");
    debug_and_release("maps", &source, 4, 4, &[], Some("280 9 11 5\n"));
}

/// FBIP once recycled a removed pool value for the record passed to `set` while
/// `c.name.len()` still read it, a use-after-free that crashed on Linux in Debug and Release.
#[test]
fn fbip_keeps_values_read_by_receiver_methods_alive() {
    let source = repo().join("tests/llvm_values/fbip_receiver_reuse.avo");
    let expected = "3088890\n3088890\n";
    debug_and_release("fbip_receiver", &source, 3, 3, &[], Some(expected));
}
