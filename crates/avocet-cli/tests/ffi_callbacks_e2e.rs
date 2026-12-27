//! Week 92 (FFI-7, FFI-8, FFI-9, D3): C calls Avocet functions back.
//!
//! - Synchronous callbacks take functions and lambdas whose C signature uses scalars and
//!   pointers; the user data goes first, last or where `ffi.callback(f, user_data: N)` says.
//! - `ffi.callback(f)` keeps a function for C. Calls from other threads run in order on the
//!   registering thread when it calls `ffi.poll_callbacks()`; captured values pass the strict
//!   audit; a call after `release()` traps with `E3022`.
//! - `check` diagnoses callbacks without user data, ambiguous user data, unsupported callback
//!   parameters, variadic functions, the C++ ABI and a missing `defer cb.release()` (`W6030`).
//! - The Elm acceptance example links its C device through `[native]` and updates its model
//!   from the events the device thread sends.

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
    let dir = std::env::temp_dir().join(format!("avocet_week92_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn fixtures() -> PathBuf {
    repo().join("tests/ffi_callbacks")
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

/// Runs `test` under the strict audit, `run`, and Debug and Release builds of `args`, and
/// returns the stdout of each program. `lib` holds the C library the programs load.
fn every_backend(args: &[&std::ffi::OsStr], lib: &Path, passed: &str) -> Vec<(String, String)> {
    let test = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .args(args)
        .output()
        .unwrap();
    assert!(test.status.success(), "test: {}", text(&test));
    assert!(text(&test).contains(passed), "{}", text(&test));

    let run = avocet().arg("run").args(args).output().unwrap();
    assert!(run.status.success(), "run: {}", text(&run));
    let mut runs = vec![("run".to_string(), stdout(&run))];
    for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let exe = lib.join(format!("prog_{profile}{}", std::env::consts::EXE_SUFFIX));
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&exe)
            .args(args)
            .output()
            .unwrap();
        assert!(build.status.success(), "{profile} build: {}", text(&build));
        let ran = with_library(Command::new(&exe), lib).output().unwrap();
        assert!(ran.status.success(), "{profile}: {}", text(&ran));
        runs.push((profile.to_string(), stdout(&ran)));
    }
    runs
}

const SYNC: &str = "12\n10.25\nalpha false\nbeta false\ngamma true\n57\n142\n247\n";
const RETAINED: &str = "event one 1\nqueued\nevent one 10\nevent two 11\nevent zero 12\n3\n221\n";

/// The test library in a fresh directory.
fn callbacks_library(case: &str) -> Option<PathBuf> {
    let compiler = compiler()?;
    let lib = scratch(case);
    shared_library(
        compiler,
        &fixtures().join("ffi_callbacks.c"),
        &lib,
        "ffi_callbacks",
    );
    Some(lib)
}

fn assert_callbacks_agree(name: &str, expected: &str) {
    let Some(lib) = callbacks_library(name) else {
        return;
    };
    let file = fixtures().join(format!("{name}.avo"));
    let args = [
        "-L".as_ref(),
        lib.as_os_str(),
        "-l".as_ref(),
        "ffi_callbacks".as_ref(),
        file.as_os_str(),
    ];
    for (backend, out) in every_backend(&args, &lib, "1 passed; 0 failed") {
        assert_eq!(out, expected, "{name} {backend}");
    }
    let _ = fs::remove_dir_all(&lib);
}

#[test]
fn callbacks_agree_on_every_path() {
    assert_callbacks_agree("sync", SYNC);
}

#[test]
fn callbacks_agree_on_every_path_when_retained() {
    assert_callbacks_agree("retained", RETAINED);
}

/// FFI-8: C calling a released callback traps instead of running a freed function.
#[test]
fn callbacks_agree_on_every_path_after_release() {
    let Some(lib) = callbacks_library("released") else {
        return;
    };
    let file = fixtures().join("released.avo");
    let flags = |cmd: &mut Command| {
        cmd.arg("-L")
            .arg(&lib)
            .args(["-l", "ffi_callbacks"])
            .arg(&file);
    };
    let mut cmd = avocet();
    cmd.arg("test");
    flags(&mut cmd);
    let test = cmd.output().unwrap();
    assert!(!test.status.success(), "{}", text(&test));
    assert!(
        text(&test).contains("error[E3022]: C called a callback after its 'release()'."),
        "{}",
        text(&test)
    );
    let mut cmd = avocet();
    cmd.arg("run");
    flags(&mut cmd);
    let run = cmd.output().unwrap();
    assert_eq!(run.status.code(), Some(101), "{}", text(&run));
    assert_eq!(stdout(&run), "event 1\n");
    assert!(text(&run).contains("E3022"), "{}", text(&run));
    let _ = fs::remove_dir_all(&lib);
}

#[test]
fn check_diagnoses_callbacks_variadic_functions_and_cpp() {
    let file = fixtures().join("diagnostics.avo");
    let check = avocet().arg("check").arg(&file).output().unwrap();
    assert!(!check.status.success(), "{}", text(&check));
    let out = text(&check);
    for expected in [
        "C function 'dx_no_context' has no 'void *' user-data parameter next to its callback 'f'.",
        "the callback 'f' has 'void *' first and last parameters; choose the one that receives the user data with 'ffi.callback(f, user_data: 0)' or 'ffi.callback(f, user_data: 1)'.",
        "the callback 'f' has 2 parameter(s); user_data: 5 names none (it counts from 0).",
        "its C type 'uint64_t' cannot cross into an Avocet function.",
        "C function 'dx_printf' is variadic; Avocet cannot call C functions that take '...'.",
        "warning[W6030]: Callback 'leaked' from 'ffi.callback' is never released with 'defer'",
        "C function 'dx_ref' uses the C++ ABI (a C++ reference); Avocet calls only C functions.",
        "C function 'dx_scoped' uses the C++ ABI (a namespace); Avocet calls only C functions.",
        "error[E4003]: Named argument 'x' is not accepted here; only 'ffi.callback(f, user_data: N)' takes a named argument.",
    ] {
        assert!(out.contains(expected), "missing {expected:?} in\n{out}");
    }
    assert!(out.contains("summary: 8 error(s), 1 warning(s)"), "{out}");

    let json = avocet()
        .args(["check", "--error-format", "ai-json"])
        .arg(&file)
        .output()
        .unwrap();
    let json = text(&json);
    assert!(
        json.contains("\"W6030\"") && json.contains("defer leaked.release()"),
        "{json}"
    );
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

#[test]
fn elm_acceptance_example_updates_its_model_from_c_events() {
    let Some(compiler) = compiler() else {
        return;
    };
    let dir = scratch("elm");
    copy_dir(&repo().join("examples/elm"), &dir);
    let build = dir.join("device/build");
    shared_library(
        compiler,
        &dir.join("device/native/device.c"),
        &build,
        "elm_device",
    );
    let manifest = dir.join("Avocet.toml");
    let check = avocet()
        .arg("check")
        .arg("--manifest-path")
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(check.status.success(), "{}", text(&check));
    for (backend, out) in every_backend(
        &["--manifest-path".as_ref(), manifest.as_os_str()],
        &build,
        "3 passed; 0 failed",
    ) {
        assert_eq!(
            out,
            "model: total = 42\nafter device: total = 11\ncolumn\n  total: 11\n  [*+1*]\n  [* +5 *]\n  [!reset!]\n",
            "{backend}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}
