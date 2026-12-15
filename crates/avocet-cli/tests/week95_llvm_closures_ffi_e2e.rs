//! Week 95 (LLVM-1, LLVM-2, LLVM-4): Release builds compile function values, generic enums,
//! lists of narrow scalars, C calls and callbacks with LLVM.
//!
//! - `tests/llvm_values/closures_lists.avo` builds with no function left to Cranelift and
//!   prints what the Debug build prints.
//! - The Week 92 callback fixtures call C, pass lists and keep callbacks from LLVM functions;
//!   only the functions with `ffi.Ptr` values stay on Cranelift (the pinned fallback list).
//! - The Elm acceptance example builds every module with LLVM and prints what Debug prints.
//! - The build summary reports how many modules LLVM compiled entirely (`llvm-modules`).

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
    let dir = std::env::temp_dir().join(format!("avocet_week95_{name}_{}", std::process::id()));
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
        .and_then(|rest| rest.split([']', ',']).next())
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

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn closures_generic_enums_and_narrow_lists_compile_with_llvm_and_match_debug() {
    let dir = scratch("values");
    let source = repo().join("tests/llvm_values/closures_lists.avo");
    let args = [source.as_os_str()];
    let expected = "apply 4 adder 18 19\nmaybe 8 -1\nnarrow 15 -2 453 3.75 true 7\npushed 2 -10 14\nshared 2043 2\n";
    let debug_exe = exe(&dir, "cl_debug");
    build(&args, false, &debug_exe);
    assert_eq!(stdout(&run(&debug_exe, None)), expected);

    let release_exe = exe(&dir, "cl_release");
    let out = build(&args, true, &release_exe);
    if used_llvm(&out) {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("leaves"), "{}", text(&out));
        assert_eq!(count(&out, "llvm-fns"), (15, 15), "{}", text(&out));
        assert_eq!(count(&out, "llvm-modules"), (1, 1), "{}", text(&out));
        assert_eq!(stdout(&run(&release_exe, None)), expected);
    }
    let _ = fs::remove_dir_all(&dir);
}

/// A fixture, its output, the functions it leaves to Cranelift and its `llvm-fns` count.
type Case = (
    &'static str,
    &'static str,
    &'static [&'static str],
    (usize, usize),
);

#[test]
fn c_calls_and_callbacks_compile_with_llvm_and_pin_the_fallback_list() {
    let Some(compiler) = compiler() else {
        return;
    };
    let lib = scratch("callbacks");
    let fixtures = repo().join("tests/ffi_callbacks");
    shared_library(
        compiler,
        &fixtures.join("ffi_callbacks.c"),
        &lib,
        "ffi_callbacks",
    );
    // The functions each fixture leaves to Cranelift, and its LLVM function count.
    let cases: [Case; 3] = [
        (
            "sync",
            "12\n10.25\nalpha false\nbeta false\ngamma true\n57\n142\n247\n",
            &[
                "'print_word' (parameter 'word: ffi.Ptr<i8>?')",
                "'pair' (parameter 'a: ffi.Ptr<u8>?')",
            ],
            (7, 9),
        ),
        (
            "retained",
            "event one 1\nqueued\nevent one 10\nevent two 11\nevent zero 12\n3\n221\n",
            &[],
            (6, 6),
        ),
        ("released", "event 1\n", &[], (3, 3)),
    ];
    for (name, expected, left, fns) in cases {
        let file = fixtures.join(format!("{name}.avo"));
        let args = [
            "-L".as_ref(),
            lib.as_os_str(),
            "-l".as_ref(),
            "ffi_callbacks".as_ref(),
            file.as_os_str(),
        ];
        let release_exe = exe(&lib, &format!("{name}_release"));
        let out = build(&args, true, &release_exe);
        if !used_llvm(&out) {
            continue;
        }
        assert_eq!(count(&out, "llvm-fns"), fns, "{name}: {}", text(&out));
        let stderr = String::from_utf8_lossy(&out.stderr);
        for function in left {
            assert!(stderr.contains(function), "{name}: {}", text(&out));
        }
        assert_eq!(
            stderr.contains("leaves"),
            !left.is_empty(),
            "{name}: {}",
            text(&out)
        );
        let ran = run(&release_exe, Some(&lib));
        assert_eq!(stdout(&ran), expected, "{name}: {}", text(&ran));
        if name == "released" {
            // FFI-8: C calling a released callback traps instead of running a freed function.
            assert_eq!(ran.status.code(), Some(101), "{}", text(&ran));
            assert!(text(&ran).contains("E3022"), "{}", text(&ran));
        } else {
            assert!(ran.status.success(), "{name}: {}", text(&ran));
        }
    }
    let _ = fs::remove_dir_all(&lib);
}

#[test]
fn elm_acceptance_example_builds_every_module_with_llvm() {
    let Some(compiler) = compiler() else {
        return;
    };
    let dir = scratch("elm");
    copy_dir(&repo().join("docs/examples/elm"), &dir);
    let lib = dir.join("device/build");
    shared_library(
        compiler,
        &dir.join("device/native/device.c"),
        &lib,
        "elm_device",
    );
    let manifest = dir.join("Avocet.toml");
    let args = ["--manifest-path".as_ref(), manifest.as_os_str()];
    let expected = "model: total = 42\nafter device: total = 11\ncolumn\n  total: 11\n  [*+1*]\n  [* +5 *]\n  [!reset!]\n";
    let debug_exe = exe(&dir, "elm_debug");
    build(&args, false, &debug_exe);
    let debug = run(&debug_exe, Some(&lib));
    assert_eq!(stdout(&debug), expected, "{}", text(&debug));

    let release_exe = exe(&dir, "elm_release");
    let out = build(&args, true, &release_exe);
    if used_llvm(&out) {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("leaves"), "{}", text(&out));
        assert_eq!(count(&out, "llvm-modules"), (3, 3), "{}", text(&out));
        let (k, n) = count(&out, "llvm-fns");
        assert_eq!(k, n, "{}", text(&out));
        let release = run(&release_exe, Some(&lib));
        assert_eq!(stdout(&release), expected, "{}", text(&release));
    }
    let _ = fs::remove_dir_all(&dir);
}
