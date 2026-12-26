//! Week 88 (FN-2, FN-4, D1, P12, P13): function values stored in records, enums and
//! collections, field calls, enum payloads, implicit `T?` and the Elm-style acceptance example.
//!
//! - Function values stored in record fields (also of a generic record), enum payloads, list
//!   elements, map values, tuples and optionals are called under the strict allocation audit and
//!   in Debug and Release, with the same output.
//! - A method named like a function value field of its type is `E4004` (D1).
//! - `E4017` names the unsupported value or operation, its location and the target; a
//!   `wasm32-wasip2` build reports function values at their source spans; function value
//!   equality and printing are rejected by `check` (FN-4).
//! - Enums with enum payloads and lists of themselves run natively (P12); a `T` is converted to
//!   `T?` where one is expected (P13).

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
    let dir = std::env::temp_dir().join(format!("avocet_w88_{name}_{}", std::process::id()));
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
fn stored_function_values_run_in_every_backend() {
    let fixture = repo().join("tests/ui/pass/function_values_storage.avo");
    let dir = scratch("storage");
    for (backend, stdout) in every_backend(&[fixture.as_os_str()], &dir, "6 passed; 0 failed") {
        assert_eq!(
            stdout, "count=5 log=hi!\nstep=42\nhandlers=15\n",
            "{backend}"
        );
    }
}

#[test]
fn enum_payload_enums_run_in_every_backend() {
    let fixture = repo().join("tests/ui/pass/enum_payload_enums.avo");
    let dir = scratch("p12");
    for (backend, stdout) in every_backend(&[fixture.as_os_str()], &dir, "3 passed; 0 failed") {
        assert_eq!(stdout, "wrap=41\ntree=11\n", "{backend}");
    }
}

#[test]
fn plain_values_convert_to_optionals_in_every_backend() {
    let fixture = repo().join("tests/ui/pass/implicit_optional.avo");
    let dir = scratch("p13");
    for (backend, stdout) in every_backend(&[fixture.as_os_str()], &dir, "3 passed; 0 failed") {
        assert_eq!(stdout, "main\nfallback\n", "{backend}");
    }
}

#[test]
fn option_struct_and_str_with_fn_values_run_in_every_backend() {
    let fixture = repo().join("tests/ui/pass/option_struct_and_str_fn_values.avo");
    let dir = scratch("option_struct_str");
    for (backend, stdout) in every_backend(&[fixture.as_os_str()], &dir, "5 passed; 0 failed") {
        assert_eq!(stdout, "24\n14\n3\n15\n23\n", "{backend}");
    }
}

// The Elm acceptance example links a C library since Week 92; `week92_ffi_callbacks_e2e`
// builds it and runs the example in every backend.

fn check_fails(source: &str, name: &str) -> String {
    let dir = scratch(name);
    let path = dir.join("main.avo");
    write(&path, source);
    let check = avocet().arg("check").arg(&path).output().unwrap();
    assert!(!check.status.success(), "{}", text(&check));
    text(&check)
}

#[test]
fn a_method_named_like_a_function_value_field_is_rejected() {
    let out = check_fails(
        "trait Runner {\n    fn run(self) -> i64\n}\n\nstruct App<S> {\n    update: fn(S) -> S\n    run: fn() -> i64\n    state: S\n}\n\nimpl<S> App<S> {\n    fn update(self) -> i64 {\n        return 1\n    }\n}\n\nimpl<S> Runner for App<S> {\n    fn run(self) -> i64 {\n        return 2\n    }\n}\n",
        "d1",
    );
    assert!(out.contains("E4004"), "{out}");
    assert!(
        out.contains("Method 'update' of 'App' has the name of its function value field 'update'."),
        "{out}"
    );
    assert!(
        out.contains("Method 'run' of 'App' has the name of its function value field 'run'."),
        "{out}"
    );
    assert!(
        out.contains("field 'update: fn(S) -> S' is declared here"),
        "{out}"
    );
}

#[test]
fn function_value_equality_and_printing_are_rejected() {
    let out = check_fails(
        "struct C {\n    f: fn(i64) -> i64\n}\n\nfn inc(x: i64) -> i64 {\n    return x + 1\n}\n\nfn main() {\n    let f = inc\n    println(f == inc)\n    println(f)\n    println(\"{f}\")\n    println(C { f: inc } == C { f: inc })\n    println([inc] == [inc])\n}\n",
        "fn_eq",
    );
    assert!(
        out.contains("Equality operator '==' is not supported: type 'fn(i64) -> i64' does not support value equality."),
        "{out}"
    );
    assert!(
        out.contains("Cannot print value of type 'fn(i64) -> i64' in print output"),
        "{out}"
    );
    assert!(
        out.contains("Cannot print value of type 'fn(i64) -> i64' in string interpolation"),
        "{out}"
    );
    assert!(
        out.contains("type 'fn(i64) -> i64' does not support value equality through C.f."),
        "{out}"
    );
    assert!(
        out.contains("type 'fn(i64) -> i64' does not support value equality through list element."),
        "{out}"
    );
}

#[test]
fn unsupported_native_bodies_name_the_value_location_and_target() {
    let source = "enum Wrap {\n    One(fn({u8: i64}) -> ())\n}\n\nfn inc(x: i64) -> i64 {\n    return x + 1\n}\n\ntest \"unsupported map value\" {\n    let f = inc\n    let m: {i64: Wrap} = {:}\n    assert f(1) == 2\n}\n";
    let out = check_fails(source, "e4017");
    assert!(out.contains("E4017"), "{out}");
    assert!(
        out.contains("does not support the binding 'm' of type '{i64: Wrap}' (fn({u8: i64}): function signature is not supported by the native callable ABI) in this body yet"),
        "{out}"
    );
    assert!(out.contains("main.avo:11:5"), "{out}");
    assert!(!out.contains("cross-module"), "{out}");
    let dir = scratch("e4017_json");
    let path = dir.join("main.avo");
    write(&path, source);
    let json = avocet()
        .args(["check", "--error-format", "ai-json"])
        .arg(&path)
        .output()
        .unwrap();
    let json = text(&json);
    assert!(
        json.contains("\"E4017\"") && json.contains("Review the unsupported operation"),
        "{json}"
    );
    let test = avocet().arg("test").arg(&path).output().unwrap();
    let test = text(&test);
    assert!(
        test.contains("does not support the binding 'm' of type '{i64: Wrap}' (fn({u8: i64}): function signature is not supported by the native callable ABI) in this test yet"),
        "{test}"
    );
    assert!(!test.contains("cross-module"), "{test}");
}

/// `wasm32-wasip2` lowers the list methods the checker expands into loops, but not function
/// values: the build reports each one at its source span before emission.
#[test]
fn wasi_builds_report_function_values_at_their_spans() {
    let dir = scratch("wasi");
    let source = dir.join("apply.avo");
    write(
        &source,
        "fn inc(x: i64) -> i64 {\n    return x + 1\n}\n\nfn apply(f: fn(i64) -> i64, x: i64) -> i64 {\n    return f(x)\n}\n\nfn main() {\n    println([1, 2].map(|x| x + 1).len())\n    println(apply(inc, 1))\n}\n",
    );
    let build = avocet()
        .args(["build", "--target", "wasm32-wasip2", "-o"])
        .arg(dir.join("apply.wasm"))
        .arg(&source)
        .output()
        .unwrap();
    let out = text(&build);
    assert!(!build.status.success(), "{out}");
    assert!(
        out.contains(
            "Target 'wasm32-wasip2' does not support a call through a function value yet."
        ),
        "{out}"
    );
    assert!(out.contains("apply.avo:6:12"), "{out}");
    assert!(
        out.contains(
            "Target 'wasm32-wasip2' does not support a function value of type 'fn(i64) -> i64' yet."
        ),
        "{out}"
    );
    assert!(out.contains("apply.avo:11:19"), "{out}");
    assert!(
        !out.contains("unsupported wasm32-wasip2 operations"),
        "{out}"
    );
}
