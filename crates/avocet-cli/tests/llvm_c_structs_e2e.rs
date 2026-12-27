//! Week 96 (FFI-6 on LLVM, C ABI common layer): C structs passed and returned by value, and
//! `ffi.Ptr` values, compile with LLVM through the `avocet-abi` classification that Cranelift
//! shares.
//!
//! - `tests/ffi_data/structs.avo` builds every function with LLVM and prints what Debug prints
//!   on the host ABI (Windows x64, System V AMD64 or AArch64).
//! - `tests/llvm_values/narrow_records.avo`: records with narrow integer and `f32` fields keep
//!   each field at its width and format as Debug formats them.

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
    let dir = std::env::temp_dir().join(format!("avocet_week96_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn exe(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// Builds `args` in Debug, or in Release with `--release`, and returns the build output.
fn build(args: &[&std::ffi::OsStr], release: bool, dest: &Path) -> Output {
    let mut cmd = avocet();
    cmd.arg("build");
    if release {
        cmd.arg("--release");
    }
    let out = cmd.arg("-o").arg(dest).args(args).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    out
}

/// Whether the Release build used LLVM; without an LLVM compiler it must not be required.
fn used_llvm(out: &Output) -> bool {
    if stdout(out).contains("LLVM -O3:") {
        return true;
    }
    assert!(
        std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
        "{}",
        text(out)
    );
    false
}

/// `cmd` with `lib` on the dynamic library search path.
fn with_library(mut cmd: Command, lib: &Path) -> Command {
    let var = if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let mut dirs = vec![lib.to_path_buf()];
    if let Some(old) = std::env::var_os(var) {
        dirs.extend(std::env::split_paths(&old));
    }
    cmd.env(var, std::env::join_paths(dirs).unwrap());
    cmd
}

fn run(path: &Path, lib: Option<&Path>) -> Output {
    let cmd = Command::new(path);
    let mut cmd = match lib {
        Some(lib) => with_library(cmd, lib),
        None => cmd,
    };
    cmd.output().unwrap()
}

/// The `k/n` count after `key=` in the build summary.
fn count(out: &Output, key: &str) -> (usize, usize) {
    let summary = stdout(out);
    let counts = summary
        .split(&format!("{key}="))
        .nth(1)
        .and_then(|rest| rest.split([']', ',', '\n']).next())
        .unwrap_or_else(|| panic!("{}", text(out)));
    let (k, n) = counts.split_once('/').unwrap();
    (k.parse().unwrap(), n.parse().unwrap())
}

fn compiler() -> Option<&'static str> {
    let compiler = if cfg!(windows) { "gcc" } else { "cc" };
    let found = Command::new(compiler)
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    if !found {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_NATIVE").is_none(),
            "missing C compiler"
        );
        return None;
    }
    Some(compiler)
}

/// Builds the shared library `name` from `source` into `dir`, with a MinGW import library on
/// Windows.
fn shared_library(compiler: &str, source: &Path, dir: &Path, name: &str) {
    let mut cc = Command::new(compiler);
    if cfg!(windows) {
        cc.arg("-shared")
            .arg("-o")
            .arg(dir.join(format!("{name}.dll")))
            .arg(format!(
                "-Wl,--out-implib,{}",
                dir.join(format!("lib{name}.a")).display()
            ));
    } else if cfg!(target_os = "macos") {
        cc.args(["-fPIC", "-dynamiclib", "-o"])
            .arg(dir.join(format!("lib{name}.dylib")));
    } else {
        cc.args(["-fPIC", "-shared", "-pthread", "-o"])
            .arg(dir.join(format!("lib{name}.so")));
    }
    let built = cc.arg(source).output().unwrap();
    assert!(built.status.success(), "{}", text(&built));
}

const STRUCTS: &str = "11 18\n3 -4 8\n1.75 42 1\n1.5 2.25 3.125 7009\n255 1\n-2 -1 7 8 0\n255 3 -32768\n503 -4\n118.75 543225 31233 8231\n";

/// Builds `source` in Debug and Release, and checks that Release compiles all `fns` functions
/// with LLVM and prints what Debug prints.
fn debug_and_release(source: &Path, lib: Option<&Path>, dir: &Path, fns: usize, expected: &str) {
    let mut args: Vec<&std::ffi::OsStr> = Vec::new();
    if let Some(lib) = lib {
        args.extend([
            "-L".as_ref(),
            lib.as_os_str(),
            "-l".as_ref(),
            "ffi_data".as_ref(),
        ]);
    }
    args.push(source.as_os_str());
    let debug_exe = exe(dir, "debug");
    build(&args, false, &debug_exe);
    let debug = run(&debug_exe, lib);
    assert_eq!(stdout(&debug), expected, "{}", text(&debug));

    let release_exe = exe(dir, "release");
    let out = build(&args, true, &release_exe);
    if used_llvm(&out) {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("leaves"), "{}", text(&out));
        assert_eq!(count(&out, "llvm-fns"), (fns, fns), "{}", text(&out));
        assert_eq!(count(&out, "llvm-modules"), (1, 1), "{}", text(&out));
        let release = run(&release_exe, lib);
        assert_eq!(stdout(&release), expected, "{}", text(&release));
    }
}

#[test]
fn c_structs_by_value_compile_with_llvm_and_match_debug() {
    let Some(compiler) = compiler() else {
        return;
    };
    let dir = scratch("structs");
    let fixtures = repo().join("tests/ffi_data");
    shared_library(compiler, &fixtures.join("ffi_data.c"), &dir, "ffi_data");
    debug_and_release(&fixtures.join("structs.avo"), Some(&dir), &dir, 10, STRUCTS);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn narrow_record_fields_keep_their_width_with_llvm() {
    let dir = scratch("records");
    let expected = "250 -3 -1200 0.75 -7 4000000000 true\n255 -4 -2400 1.5 -6 4000000001 false\n";
    let source = repo().join("tests/llvm_values/narrow_records.avo");
    debug_and_release(&source, None, &dir, 3, expected);
    let _ = fs::remove_dir_all(&dir);
}
