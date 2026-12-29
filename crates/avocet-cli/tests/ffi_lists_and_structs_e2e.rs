//! Week 91 (FFI-5, FFI-6): lists and by-value structs cross the C ABI of the host the same way
//! on the JIT (`test`), `run`, Debug (`build`) and Release (`build --release`), against the
//! test library in `tests/ffi_data`.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const LISTS: &str = "\
read_back() = 299999
literal() = 18
floats() = 0.875
bools() = 3
write_back() = 255 255 0 3 -4
empty_is_not_null() = 0
copy_on_write() = -20002
pinned_update_copies() = 6100
";
/// What C reads from the pinned buffer, then the updated list (hotfix 11l).
const PINNED_LISTS: &str = "\
i8_elements = 6 100 3
i16_elements = 6 100 3
i64_elements = 6 100 3
u8_elements = 6 100 3
u16_elements = 6 100 3
u32_elements = 6 100 3
u64_elements = 6 100 3
f32_elements = 6 100 3
f64_elements = 6 100 3
bool_elements = 2 false false
compound = 6 100 3
in_a_loop = 6 100 101 102
mut_argument = 6 101 3
after_push = 6 100 4 4
after_pop = 6 100 3 2
shared = 6 1 200 100 2
pinned_twice = 6 100 200
parallel_map = 6 100 20
record_field = 6 100 200
after_release = 6 100 200 3
text_elements = c! b! d!
";
/// Same list variable passed as read-only and `mut` arguments to C (hotfix 11p).
const ALIASED_LISTS: &str = "\
avocet_same_var = 1 100 2
i8_read_first = 1 100 2
i16_read_first = 1 100 2
i32_read_first = 1 100 2
i64_read_first = 1 100 2
u8_read_first = 1 100 2
u16_read_first = 1 100 2
u32_read_first = 1 100 2
u64_read_first = 1 100 2
f32_read_first = 1.5 100 2.5
f64_read_first = 1.5 100 2.5
bool_read_first = 1 false true
mut_first = 1 100 2
two_reads_then_mut = 11 100 2
mut_then_two_reads = 11 100 2
const_void_read = 1 100 2
const_void_and_void_mut = 1 100 2
other_var_read = 1 100 1
struct_field_read = 1 100 1
via_mut_param = 1 100 2
while_pinned = 1 3 100
with_cstr = 3001 3100 100 hi!
dead_after_call = 1
no_copy_when_disjoint = true true true 1 57
";
const STRUCTS: &str = "11 18\n3 -4 8\n1.75 42 1\n1.5 2.25 3.125 7009\n255 1\n-2 -1 7 8 0\n255 3 -32768\n503 -4\n118.75 543225 31233 8231\n";

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn text(out: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/ffi_data")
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

/// Builds the `ffi_data` shared library into a fresh directory.
fn library(compiler: &str, case: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_week91_{case}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut cc = Command::new(compiler);
    if cfg!(windows) {
        cc.arg("-shared")
            .arg("-Wl,--export-all-symbols")
            .arg("-o")
            .arg(dir.join("ffi_data.dll"))
            .arg(format!(
                "-Wl,--out-implib,{}",
                dir.join("libffi_data.a").display()
            ));
    } else if cfg!(target_os = "macos") {
        cc.args(["-fPIC", "-dynamiclib", "-o"])
            .arg(dir.join("libffi_data.dylib"));
    } else {
        cc.args(["-fPIC", "-shared", "-o"])
            .arg(dir.join("libffi_data.so"));
    }
    let built = cc
        .arg(fixtures().join("ffi_data.c"))
        .arg(fixtures().join("field_read.c"))
        .output()
        .unwrap();
    assert!(built.status.success(), "{}", text(&built));
    dir
}

/// `cmd` with the library directory on the dynamic library search path.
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

fn avocet_with(lib: &Path, args: &[&str], file: &Path) -> Output {
    let mut cmd = avocet();
    cmd.env("AVOCET_STRICT_ALLOC_AUDIT", "1");
    cmd.arg("-L")
        .arg(lib)
        .args(["-l", "ffi_data"])
        .args(args)
        .arg(file);
    cmd.output().unwrap()
}

#[test]
fn lists_and_structs_agree_on_every_path() {
    agree_on_every_path("lists", LISTS);
}

#[test]
fn lists_and_structs_agree_on_every_path_for_structs() {
    agree_on_every_path("structs", STRUCTS);
}

#[test]
fn c_pointer_fields_agree_on_every_path() {
    agree_on_every_path(
        "field_read",
        "-128 255 -32768 65535 -2147483648 4294967295 -9223372036854775808 18446744073709551615 1.5 2.25 true 42 -1 123 246\n127 0 32767 0 2147483647 0 9223372036854775807 0 -1.5 -2.25 false 42\n",
    );
}

#[test]
fn updating_a_pinned_list_keeps_the_buffer_c_reads() {
    agree_on_every_path("pinned_lists", PINNED_LISTS);
}

#[test]
fn aliased_read_and_mut_c_list_arguments_preserve_read_values() {
    agree_on_every_path("aliased_lists", ALIASED_LISTS);
}

#[test]
fn c_str_view_len_agrees_on_every_path() {
    agree_on_every_path("c_str_view", "5:hello\n");
}

fn agree_on_every_path(name: &str, expected: &str) {
    let Some(compiler) = compiler() else {
        return;
    };
    let lib = library(compiler, name);
    let file = fixtures().join(format!("{name}.avo"));
    let test = avocet_with(&lib, &["test"], &file);
    assert!(test.status.success(), "{name} test: {}", text(&test));

    let run = avocet_with(&lib, &["run"], &file);
    assert!(run.status.success(), "{name} run: {}", text(&run));
    assert_eq!(String::from_utf8_lossy(&run.stdout), expected, "{name} run");
    if name == "field_read" {
        let run = avocet_with(&lib, &["run", "--release"], &file);
        assert!(run.status.success(), "{name} run --release: {}", text(&run));
        assert_eq!(String::from_utf8_lossy(&run.stdout), expected);
    }

    for profile in [&[][..], &["--release"][..]] {
        let exe = lib.join(format!(
            "{name}{}{}",
            if profile.is_empty() { "" } else { "_release" },
            std::env::consts::EXE_SUFFIX
        ));
        let mut args = vec!["build"];
        args.extend_from_slice(profile);
        let ir = lib.join("field_read.ll");
        if name == "field_read" && !profile.is_empty() {
            args.extend(["--emit-llvm-ir", ir.to_str().unwrap()]);
        }
        args.extend(["-o", exe.to_str().unwrap()]);
        let built = avocet_with(&lib, &args, &file);
        assert!(
            built.status.success(),
            "{name} build {profile:?}: {}",
            text(&built)
        );
        if name == "field_read" && !profile.is_empty() {
            let llvm = fs::read_to_string(ir).unwrap();
            let loads: Vec<_> = llvm
                .lines()
                .filter(|line| line.contains("load ") && line.contains("%c_field_addr"))
                .collect();
            assert!(loads.len() >= 20, "{llvm}");
            for line in loads {
                assert!(
                    line.contains("align 1")
                        && !line.contains("!tbaa")
                        && !line.contains("!invariant.load")
                        && !line.contains("!alias.scope")
                        && !line.contains("!noalias"),
                    "{line}"
                );
            }
            assert!(
                !String::from_utf8_lossy(&built.stderr)
                    .to_lowercase()
                    .contains("fallback"),
                "{}",
                text(&built)
            );
        }
        let ran = with_library(Command::new(&exe), &lib).output().unwrap();
        assert!(ran.status.success(), "{name} {profile:?}: {}", text(&ran));
        assert_eq!(
            String::from_utf8_lossy(&ran.stdout),
            expected,
            "{name} {profile:?}"
        );
    }
    let _ = fs::remove_dir_all(&lib);
}

#[test]
fn list_and_struct_arguments_are_diagnosed() {
    let out = avocet()
        .args(["check", "--error-format", "ai-json"])
        .arg(fixtures().join("diagnostics.avo"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let diagnostics = report["diagnostics"].as_array().unwrap();
    let has = |code: &str, needle: &str| {
        diagnostics
            .iter()
            .any(|d| d["code"] == code && d["message"].as_str().is_some_and(|m| m.contains(needle)))
    };
    // The element type must match the C element type exactly.
    assert!(has("E4001", "takes [i32], found '[i64]'"), "{report:#}");
    // `T *` is a `mut` parameter: only a `let mut` list may be passed.
    assert!(has("E2042", "'frozen'"), "{report:#}");
    // Bitfields, fixed-length arrays and unions cannot cross by value.
    assert!(has("E4001", "has a bitfield"), "{report:#}");
    assert!(has("E4002", "fixed-length array field 'xs'"), "{report:#}");
    assert!(has("E4001", "has a union member"), "{report:#}");
    // One `mut` and one read-only use of the same list is not an alias error.
    assert!(
        !diagnostics.iter().any(|d| d["code"] == "E2041"),
        "{report:#}"
    );
}
