//! Week 97 (LLVM-1/2 carry-over): `std.arena` pools and `Id<T>` handles, maps and nested
//! lists compile with LLVM and print what Debug prints.
//!
//! - `tests/ui/pass/remediation_r2_arena.avo` builds every function with LLVM.
//! - `tests/llvm_values/id_boundary.avo` passes `Id<T>` and `Id<T>?` between LLVM and the
//!   functions Cranelift keeps (`str.lines`), so each host checks Cranelift's `i128` ABI.
//! - `tests/llvm_values/maps_nested.avo` builds every function with LLVM.
//! - `tests/llvm_values/map_iteration.avo` and `map_iteration_kinds.avo` iterate Maps with
//!   LLVM through `Map.keys` and keyed reads.
//! - `tests/llvm_values/str_split_join.avo` calls `str.chars`, `str.split` and `[str].join`
//!   with LLVM.
//! - `tests/llvm_values/len_interpolation.avo` interpolates `str`, list and Map `.len` fields.
//! - `tests/llvm_values/fbip_receiver_reuse.avo` keeps a removed pool value alive past FBIP.
//! - W6 sort_by coverage checks LLVM list slicing, stable duplicate ordering, empty and sorted
//!   inputs, and that sorting leaves its source list unchanged.
//! - RFC-0011 sort_by coverage checks borrowed comparator parameters and their owned uses.
//! - RFC-0013 sort_by coverage checks unchecked element moves for every length up to 33 and for
//!   comparators that define no order.
//! - Scalar-list sort_by coverage checks that `[i64]`, `[f64]`, `[bool]`, `[i32]` and `[u8]`
//!   work lists are sliced with LLVM.
//! - The `tests/ui/pass` functions Release still leaves to Cranelift are pinned with their
//!   reasons (async functions, `str` iteration and slicing, `std.path`/`time`/`fs`/`env`/`io`
//!   and dynamic value methods).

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

fn build_with_fallback(
    source: &Path,
    release: bool,
    allow_fallback: bool,
    cranelift_fns: &[&str],
    dest: &Path,
) -> Output {
    let mut cmd = avocet();
    cmd.arg("build");
    if release {
        // `--verbose` lists each function left to Cranelift as `'f' (reason)`.
        cmd.args(["--release", "--verbose"]);
        if allow_fallback {
            cmd.arg("--allow-cranelift-fallback");
        }
        if !cranelift_fns.is_empty() {
            cmd.env("AVOCET_TEST_CRANELIFT_FNS", cranelift_fns.join(","));
        }
    }
    let out = cmd.arg("-o").arg(dest).arg(source).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    out
}

fn build(source: &Path, release: bool, dest: &Path) -> Output {
    build_with_fallback(source, release, false, &[], dest)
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
    let out = build_with_fallback(source, true, !clif.is_empty(), clif, &release_exe);
    if used_llvm(&out) {
        assert_eq!(count(&out, "llvm-fns"), (llvm, fns), "{}", text(&out));
        let stderr = String::from_utf8_lossy(&out.stderr);
        for f in clif {
            assert!(stderr.contains(&format!("'{f}' (")), "{}", text(&out));
        }
        if clif.is_empty() {
            assert!(!stderr.contains("leaves"), "{}", text(&out));
        }
        let release = Command::new(&release_exe).output().unwrap();
        assert!(release.status.success(), "{}", text(&release));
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
    debug_and_release("maps", &source, 4, 4, &[], Some("472 9 11 18\n"));
}

#[test]
fn map_assignment_accepts_field_expression_keys() {
    let dir = scratch("map_field_key");
    let source = dir.join("map_field_key.avo");
    fs::write(
        &source,
        r#"struct Key { value: i64 }
fn main() {
    let lines = ["a", "b"]
    let key = Key { value: 3 }
    let indices = [4, 5]
    let keys = [Key { value: 6 }, Key { value: 7 }]
    let lookup = {1: 8}
    let mut values = {2: 10}
    let snapshot = values
    values[lines.len] = 20
    values[key.value] = 30
    values[indices[0]] = 40
    values[keys[1].value] = 50
    values[lookup[1]] = 60
    println("{values[2]} {values[3]} {values[4]} {values[7]} {values[8]} {snapshot[2]}")
}

"#,
    )
    .unwrap();
    let check = avocet().arg("check").arg(&source).output().unwrap();
    assert!(check.status.success(), "{}", text(&check));
    let run = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(stdout(&run), "20 30 40 50 60 10\n", "{}", text(&run));
    let executable = exe(&dir, "debug");
    build(&source, false, &executable);
    let run = Command::new(executable).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(stdout(&run), "20 30 40 50 60 10\n", "{}", text(&run));
    let executable = exe(&dir, "release");
    let release = build(&source, true, &executable);
    let _ = used_llvm(&release);
    let run = Command::new(executable).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(stdout(&run), "20 30 40 50 60 10\n", "{}", text(&run));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn maps_store_duration_and_nested_string_lists() {
    let dir = scratch("map_duration_nested_lists");
    let source = dir.join("map_duration_nested_lists.avo");
    fs::write(
        &source,
        r#"use std.time
fn duration_value(first: time.Duration, second: time.Duration) -> time.Duration {
    let mut durations = {1: first}
    let saved = durations
    durations[1] = second
    assert saved[1] == first
    return durations[1]
}
fn list_value() -> str {
    let mut lists = {1: [["a", "b"], ["c"]]}
    let snapshot = lists
    lists[1] = [["new"]]
    let current = lists[1]
    let previous = snapshot[1]
    assert previous[0][1] == "b"
    return current[0][0]
}
fn main() {
    let first = time.ms(5)
    let value = duration_value(first, time.ms(9))
    let text = list_value()
    println("{value.as_millis()} {first.as_millis()} {text}")
}
"#,
    )
    .unwrap();
    let check = avocet().arg("check").arg(&source).output().unwrap();
    assert!(check.status.success(), "{}", text(&check));
    let run = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(stdout(&run), "9 5 new\n", "{}", text(&run));
    let executable = exe(&dir, "debug");
    build(&source, false, &executable);
    let run = Command::new(executable).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(stdout(&run), "9 5 new\n", "{}", text(&run));
    let executable = exe(&dir, "release");
    let release = build(&source, true, &executable);
    if used_llvm(&release) {
        assert_eq!(count(&release, "llvm-fns"), (3, 3), "{}", text(&release));
    }
    let run = Command::new(executable).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(stdout(&run), "9 5 new\n", "{}", text(&run));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn map_optional_generic_record_uses_a_concrete_release_plan() {
    let dir = scratch("map_generic_optional");
    let source = dir.join("map_generic_optional.avo");
    fs::write(
        &source,
        r#"struct Gen<T> { value: T }
fn main() {
    let value: Gen<i64>? = Some(Gen { value: 7 })
    let mut values: {i64: Gen<i64>?} = {1: value}
    let snapshot = values
    values[1] = none
    let found = snapshot[1]
    let name = "name {7}"
    let text: Gen<str>? = Some(Gen { value: name })
    let mut texts: {i64: Gen<str>?} = {1: text}
    let saved = texts
    texts[1] = none
    let saved_text = saved[1]
    let row: Gen<[str]>? = Some(Gen { value: ["item {8}"] })
    let mut rows: {i64: Gen<[str]>?} = {1: row}
    let row_snapshot = rows
    rows[1] = none
    let saved_row = row_snapshot[1]
    println("{found == none} {values[1] == none} {saved_text == none} {texts[1] == none} {saved_row == none}")
}
"#,
    )
    .unwrap();
    let check = avocet().arg("check").arg(&source).output().unwrap();
    assert!(check.status.success(), "{}", text(&check));
    let run = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(
        stdout(&run),
        "false true false true false\n",
        "{}",
        text(&run)
    );
    let executable = exe(&dir, "debug");
    build(&source, false, &executable);
    let run = Command::new(executable).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(
        stdout(&run),
        "false true false true false\n",
        "{}",
        text(&run)
    );
    let executable = exe(&dir, "release");
    let release = build(&source, true, &executable);
    if used_llvm(&release) {
        assert_eq!(count(&release, "llvm-fns"), (1, 1), "{}", text(&release));
    }
    let run = Command::new(executable).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(
        stdout(&run),
        "false true false true false\n",
        "{}",
        text(&run)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn narrow_integer_map_get_and_remove_match_storage_layout() {
    let dir = scratch("map_narrow_integer");
    let source = dir.join("map_narrow_integer.avo");
    fs::write(&source, r#"fn main() {
    let mut values: {i64: u8} = {1: 2, 2: 255}
    let snapshot = values
    let found = values.get(2)
    let removed = values.remove(1)
    let mut signed: {i64: i8} = {0: -3}
    let signed_value = signed[0]
    let signed_found = signed.get(0)
    let signed_removed = signed.remove(0)
    let narrow: i8 = -7
    signed[1] = narrow
    signed[2] = -8
    values[3] = 200
    println("{found == Some(255)} {removed == Some(2)} {snapshot[1]} {signed_value} {signed_found == Some(-3)} {signed_removed == Some(-3)} {signed[1]} {signed[2]} {values[3]}")
}
"#).unwrap();
    let check = avocet().arg("check").arg(&source).output().unwrap();
    assert!(check.status.success(), "{}", text(&check));
    let run = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(
        stdout(&run),
        "true true 2 -3 true true -7 -8 200\n",
        "{}",
        text(&run)
    );
    let executable = exe(&dir, "debug");
    build(&source, false, &executable);
    let run = Command::new(executable).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(
        stdout(&run),
        "true true 2 -3 true true -7 -8 200\n",
        "{}",
        text(&run)
    );
    let executable = exe(&dir, "release");
    let release = build(&source, true, &executable);
    if used_llvm(&release) {
        assert_eq!(count(&release, "llvm-fns"), (3, 3), "{}", text(&release));
    }
    let run = Command::new(executable).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(
        stdout(&run),
        "true true 2 -3 true true -7 -8 200\n",
        "{}",
        text(&run)
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn map_list_of_variable_sized_enum_values_releases_snapshots() {
    let dir = scratch("map_list_enum_sizes");
    let source = dir.join("map_list_enum_sizes.avo");
    fs::write(
        &source,
        r#"enum Event { Empty, Message(str), Pair(i64, str) }
fn main() {
    let message = "message {7}"
    let pair = "pair {8}"
    let mut values: {i64: [Event]} = {1: [Event.Empty, Event.Message(message), Event.Pair(9, pair)]}
    let snapshot = values
    values[1] = [Event.Empty]
    let previous = snapshot[1]
    let current = values[1]
    println("{previous.len} {current.len}")
}
"#,
    )
    .unwrap();
    let check = avocet().arg("check").arg(&source).output().unwrap();
    assert!(check.status.success(), "{}", text(&check));
    let run = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(stdout(&run), "3 1\n", "{}", text(&run));
    let executable = exe(&dir, "debug");
    build(&source, false, &executable);
    let run = Command::new(executable).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(stdout(&run), "3 1\n", "{}", text(&run));
    let executable = exe(&dir, "release");
    let release = build(&source, true, &executable);
    if used_llvm(&release) {
        assert_eq!(count(&release, "llvm-fns"), (1, 1), "{}", text(&release));
    }
    let run = Command::new(executable).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(stdout(&run), "3 1\n", "{}", text(&run));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unsupported_map_value_reports_its_structural_reason() {
    let dir = scratch("map_unsupported_value");
    let source = dir.join("map_unsupported_value.avo");
    fs::write(
        &source,
        "enum Wrap {\n    One(fn({u8: i64}) -> ())\n}\nfn main() {\n    let values: {i64: Wrap} = {:}\n    println(\"{values.len}\")\n}\n",
    )
    .unwrap();
    for command in ["check", "run", "build"] {
        let mut cmd = avocet();
        cmd.arg(command);
        if command == "build" {
            cmd.arg("-o").arg(exe(&dir, "unsupported"));
        }
        let out = cmd.arg(&source).output().unwrap();
        assert!(!out.status.success(), "{}", text(&out));
        let diagnostic = format!("{}{}", stdout(&out), String::from_utf8_lossy(&out.stderr));
        assert!(diagnostic.contains("E4017"), "{diagnostic}");
        assert!(
            diagnostic.contains("function signature is not supported by the native callable ABI"),
            "{diagnostic}"
        );
        assert!(diagnostic.contains("let values:"), "{diagnostic}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn optional_string_map_values_use_the_v1_descriptor_in_llvm() {
    let source = repo().join("tests/llvm_values/map_optional_str.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    debug_and_release("map_optional_str", &source, 2, 2, &[], Some("13\n"));

    let dir = scratch("map_optional_str_ir");
    let ir = dir.join("map.ll");
    let release = exe(&dir, "release");
    let out = avocet()
        .arg("build")
        .arg("--release")
        .arg(&source)
        .arg("--emit-llvm-ir")
        .arg(&ir)
        .arg("-o")
        .arg(&release)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(count(&out, "llvm-fns"), (2, 2), "{}", text(&out));
    let ir = std::fs::read_to_string(ir).unwrap();
    for call in [
        "@avocet.map.descriptor.0 = internal constant { i32, i32, i64, i64, ptr, ptr }",
        "ptr @avocet.map.clone.0",
        "ptr @avocet.map.drop.0",
        "call i32 @avocet_map_new_v1(",
        "call i32 @avocet_map_insert_owned_v1(",
        "call i32 @avocet_map_get_owned_v1(",
        "call i32 @avocet_map_remove_owned_v1(",
        "call i64 @avocet_map_contains_v1(",
        "call void @avocet_map_drop_v1(",
    ] {
        assert!(ir.contains(call), "missing LLVM IR call {call}\n{ir}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn maps_cross_cranelift_and_llvm_function_boundaries_both_ways() {
    let source = repo().join("tests/llvm_values/map_mixed.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    debug_and_release(
        "map_mixed",
        &source,
        5,
        3,
        &["clif_make", "clif_use"],
        Some("9\n"),
    );
}

#[test]
fn narrow_maps_cross_mixed_function_boundaries() {
    let source = repo().join("tests/llvm_values/map_narrow_mixed.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    debug_and_release(
        "map_narrow_mixed",
        &source,
        9,
        5,
        &[
            "clif_make_bool",
            "clif_check_bool",
            "clif_make_float",
            "clif_check_float",
        ],
        Some("true\ntrue\ntrue\ntrue\n"),
    );
}

#[test]
fn narrow_json_maps_and_operations_match_llvm() {
    let source = repo().join("tests/llvm_values/map_narrow_json.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    debug_and_release("map_narrow_json", &source, 6, 6, &[], Some("true\ntrue\n"));
}

#[test]
fn llvm_map_remove_preserves_scalar_payload_bits() {
    let source = repo().join("tests/llvm_values/map_remove_scalars.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    debug_and_release("map_remove_scalars", &source, 2, 2, &[], Some("16\n"));
}

#[test]
fn llvm_maps_store_and_remove_two_word_ids_with_cow() {
    let source = repo().join("tests/llvm_values/map_id_values.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    debug_and_release("map_id_values", &source, 3, 3, &[], Some("84\n"));

    let dir = scratch("map_id_values_ir");
    let ir = dir.join("map.ll");
    let release = exe(&dir, "release");
    let out = avocet()
        .arg("build")
        .arg("--release")
        .arg(&source)
        .arg("--emit-llvm-ir")
        .arg(&ir)
        .arg("-o")
        .arg(&release)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(count(&out, "llvm-fns"), (3, 3), "{}", text(&out));
    let ir = std::fs::read_to_string(ir).unwrap();
    for call in [
        "@avocet.map.descriptor.0 = internal constant { i32, i32, i64, i64, ptr, ptr }",
        "call i32 @avocet_map_new_v1(",
        "call i32 @avocet_map_insert_owned_v1(",
        "call i32 @avocet_map_get_owned_v1(",
        "call i32 @avocet_map_remove_owned_v1(",
    ] {
        assert!(ir.contains(call), "missing LLVM IR call {call}\n{ir}");
    }
    assert!(ir.contains("store i128 "), "{ir}");
    assert!(ir.contains("load i128, ptr "), "{ir}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn llvm_maps_use_generated_descriptors_for_composite_values() {
    let source = repo().join("tests/llvm_values/map_composites.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    debug_and_release("map_composites", &source, 8, 8, &[], Some("147\n"));

    let dir = scratch("map_composites_ir");
    let ir = dir.join("map.ll");
    let release = exe(&dir, "release");
    let out = avocet()
        .arg("build")
        .arg("--release")
        .arg(&source)
        .arg("--emit-llvm-ir")
        .arg(&ir)
        .arg("-o")
        .arg(&release)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(count(&out, "llvm-fns"), (8, 8), "{}", text(&out));
    let ir = std::fs::read_to_string(ir).unwrap();
    assert!(ir.contains("@avocet.map.descriptor."), "{ir}");
    assert!(ir.contains("@avocet.map.clone."), "{ir}");
    assert!(ir.contains("@avocet.map.drop."), "{ir}");
    assert!(ir.contains("@avocet.scan."), "{ir}");
    assert!(ir.contains("@avocet_map_get_owned_v1("), "{ir}");
    assert!(ir.contains("@avocet_tagged_new1("), "{ir}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn nested_optional_id_map_get_and_remove_distinguish_all_three_states() {
    let dir = scratch("nested_optional_id_src");
    let source = dir.join("nested_optional_id_get.avo");
    fs::write(
        &source,
        r#"struct Item { value: i64 }

fn classify(pool: Pool<Item>, opt: (Id<Item>?)?) -> i64 {
    match opt {
        none => return 0,
        Some(inner) => match inner {
            none => return 1,
            Some(id) => {
                let item = pool.get(id) ?? Item { value: -1 }
                return item.value
            }
        }
    }
}

fn check_i64_map() -> i64 {
    let mut pool = Pool.new<Item>()
    let id1 = pool.insert(Item { value: 42 })
    let id2 = pool.insert(Item { value: 99 })
    let mut values: {i64: Id<Item>?} = {1: Some(id1), 2: none}
    let snapshot = values
    let g_missing = values.get(3)
    let g_none = values.get(2)
    let g_some = values.get(1)
    assert g_missing == none
    assert g_none == Some(none)
    assert g_none != none
    assert g_none != Some(Some(id1))
    assert g_some == Some(Some(id1))
    assert g_some != Some(Some(id2))
    let c0 = classify(pool, g_missing)
    let c1 = classify(pool, g_none)
    let c2 = classify(pool, g_some)
    let r_missing = values.remove(3)
    let r_none = values.remove(2)
    let r_some = values.remove(1)
    assert r_missing == none
    assert r_none == Some(none)
    assert r_some == Some(Some(id1))
    assert values.len == 0
    // COW snapshot stays intact.
    assert snapshot.get(1) == Some(Some(id1))
    assert snapshot.get(2) == Some(none)
    return c0 * 1000 + c1 * 100 + c2
}

fn check_str_map() -> i64 {
    let mut pool = Pool.new<Item>()
    let id = pool.insert(Item { value: 77 })
    let mut values: {str: Id<Item>?} = {"hit": Some(id), "empty": none}
    let hit = values.get("hit")
    let empty = values.get("empty")
    let miss = values.get("miss")
    assert hit == Some(Some(id))
    assert empty == Some(none)
    assert miss == none
    let rem_empty = values.remove("empty")
    let rem_hit = values.remove("hit")
    assert rem_empty == Some(none)
    assert rem_hit == Some(Some(id))
    return classify(pool, rem_hit) * 10 + classify(pool, rem_empty)
}

fn one_word_optional_box(flag: bool) -> i64? {
    if flag {
        return Some(5)
    }
    return none
}

test "nested optional id map get and remove" {
    assert check_i64_map() == 142
    assert check_str_map() == 771
    assert one_word_optional_box(true) == Some(5)
}

fn main() {
    let a = check_i64_map()
    let b = check_str_map()
    let c = one_word_optional_box(true) ?? 0
    println(a * 10000 + b * 10 + c)
}
"#,
    )
    .unwrap();

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));

    debug_and_release(
        "nested_optional_id_get",
        &source,
        7,
        7,
        &[],
        Some("1427715\n"),
    );

    let ir_path = dir.join("nested_optional_id.ll");
    let release = exe(&dir, "release_ir");
    let out = avocet()
        .args(["build", "--release", "--emit-llvm-ir"])
        .arg(&ir_path)
        .arg("-o")
        .arg(&release)
        .arg(&source)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    if used_llvm(&out) {
        let ir = fs::read_to_string(&ir_path).unwrap();
        // Two-word `Id<Item>??` uses 24-byte boxes (`avocet_tagged_alloc(1, 2)` and drop size 24).
        assert!(ir.contains("@avocet_tagged_alloc(i64 1, i64 2)"), "{ir}");
        assert!(ir.contains("i64 24, i64 8"), "{ir}");
        // Existing 1-word `i64?` still uses the 16-byte `avocet_tagged_new1` fast path.
        assert!(ir.contains("@avocet_tagged_new1(i64 1,"), "{ir}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_map_holds_enums_with_two_word_payloads() {
    let dir = scratch("multi_word_enum");
    let source = dir.join("multi_word_enum.avo");
    fs::write(
        &source,
        "struct Item { value: i64 }\nenum Entry {\n    Empty\n    Handle(Id<Item>)\n}\nfn main() {\n    let mut pool = Pool.new<Item>()\n    let id = pool.insert(Item { value: 7 })\n    let values: {i64: Entry} = {1: Entry.Handle(id), 2: Entry.Empty}\n    let found = match values[1] {\n        Entry.Handle(at) => (pool.get(at) ?? Item { value: -1 }).value,\n        Entry.Empty => 0,\n    }\n    println(\"{values.len} {found}\")\n}\n",
    )
    .unwrap();
    let run = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert_eq!(stdout(&run), "2 7\n", "{}", text(&run));
    for release in [false, true] {
        let executable = exe(&dir, if release { "release" } else { "debug" });
        let out = build(&source, release, &executable);
        assert!(out.status.success(), "{}", text(&out));
        let run = Command::new(executable)
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .output()
            .unwrap();
        assert_eq!(stdout(&run), "2 7\n", "{}", text(&run));
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cranelift_drops_owned_record_lookup_after_field_projection() {
    let source = repo().join("tests/llvm_values/map_record_projection.avo");
    let output = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", text(&output));
}

#[test]
fn map_lookup_preserves_owned_values_and_scalar_bits() {
    let source = repo().join("tests/llvm_values/map_reads.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    // `i64?`, `str?` and `str??` compare through their generated equality functions
    // (DESIGN-FE-003), and `x == none` is a native null test, so every function stays in LLVM.
    debug_and_release(
        "map_reads",
        &source,
        6,
        6,
        &[],
        Some(
            "0\n123\ntrue\n3.25\n1.5\n3\nab\n9\nword 5\ntrue\ntrue\ntrue\n1\n17\ntrue\ntrue\ntrue\ntrue\n1\n3\n",
        ),
    );
}

#[test]
fn map_iteration_compiles_with_llvm_and_matches_debug() {
    let source = repo().join("tests/llvm_values/map_iteration.avo");
    debug_and_release("map_iteration", &source, 1, 1, &[], Some("2\n3\n"));
}

#[test]
fn range_iteration_compiles_with_llvm_and_matches_debug() {
    let source = repo().join("tests/llvm_values/range_iteration.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    debug_and_release(
        "range_iteration",
        &source,
        22,
        22,
        &[],
        Some(
            "15\n9\n9223372036854775806\n-9223372036854775807\n6\n9\n9\nM8\nSEP9\n6\n0\n0\n9\n27\n0\n",
        ),
    );
}

#[test]
fn identity_map_iteration_uses_the_source_plan_across_backends() {
    let source = repo().join("tests/llvm_values/iteration_identity_adapter.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    debug_and_release(
        "iteration_identity_adapter",
        &source,
        2,
        2,
        &[],
        Some("10\n"),
    );
}

#[test]
fn dynamic_zero_range_step_traps_in_debug_and_release() {
    let dir = scratch("range_zero_step");
    let source = dir.join("main.avo");
    for (case, body) in [
        ("for", "for i in 0..3 by step { print(i) }"),
        ("enumerate", "let values = (0..3 by step).enumerate()"),
    ] {
        fs::write(
            &source,
            format!("fn run(step: i64) {{ {body} }}\nfn main() {{ run(0) }}\n"),
        )
        .unwrap();
        for (profile, release) in [("debug", false), ("release", true)] {
            let executable = exe(&dir, &format!("{case}_{profile}"));
            let mut command = avocet();
            command.arg("build");
            if release {
                command.args(["--release", "--verbose"]);
            }
            let build = command
                .arg("-o")
                .arg(&executable)
                .arg(&source)
                .output()
                .unwrap();
            assert!(build.status.success(), "{}", text(&build));
            let run = Command::new(&executable).output().unwrap();
            assert_eq!(run.status.code(), Some(101), "{}", text(&run));
            assert!(
                String::from_utf8_lossy(&run.stderr).contains("contract or assertion failed"),
                "{}",
                text(&run)
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn enumerate_index_advance_uses_checked_i64_arithmetic() {
    let dir = scratch("enumerate_index_checked");
    let source = dir.join("main.avo");
    fs::write(
        &source,
        "fn sum_indices(values: [i64]) -> i64 {\n    let mut sum = 0\n    for (index, _) in values.enumerate() { sum += index }\n    sum\n}\nfn main() { println(sum_indices([7, 8, 9])) }\n",
    )
    .unwrap();
    let executable = exe(&dir, "release");
    let ir_path = dir.join("main.ll");
    let build = avocet()
        .args(["build", "--release", "--emit-llvm-ir"])
        .arg(&ir_path)
        .arg("-o")
        .arg(&executable)
        .arg(&source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", text(&build));
    if used_llvm(&build) {
        assert_eq!(count(&build, "llvm-fns"), (2, 2), "{}", text(&build));
        let ir = fs::read_to_string(ir_path).unwrap();
        assert!(
            ir.contains("@llvm.sadd.with.overflow.i64"),
            "enumerate's i64 index advance must use checked arithmetic"
        );
    }
    let run = Command::new(executable).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(stdout(&run), "3\n", "{}", text(&run));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn invalid_range_steps_are_compile_time_diagnostics() {
    let dir = scratch("range_invalid_step");
    let source = dir.join("main.avo");
    for body in [
        "for i in 0..4 by 0 { print(i) }",
        "let items = (0..4 by 0).enumerate()",
        "let step: u8 = 1\n    for i in 0..4 by -step { print(i) }",
    ] {
        fs::write(&source, format!("fn main() {{ {body} }}\n")).unwrap();
        let out = avocet()
            .args(["check", "--error-format=ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{}", text(&out));
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["diagnostics"][0]["code"], "E4001", "{report}");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// Bounds that are not integers are reported once and do not reach the later passes.
#[test]
fn ranges_without_integer_bounds_are_compile_time_diagnostics() {
    let dir = scratch("range_invalid_bounds");
    let source = dir.join("main.avo");
    for (range, code) in [
        ("0.0..3.0", "E4001"),
        ("0.0..3.0 by 1.0", "E4001"),
        ("\"a\"..\"b\"", "E4001"),
        ("missing..3", "E4002"),
        ("0..missing", "E4002"),
    ] {
        for body in [
            format!("for i in {range} {{ println(\"{{i}}\") }}"),
            format!("for (n, i) in ({range}).enumerate() {{ println(\"{{n}} {{i}}\") }}"),
        ] {
            fs::write(&source, format!("fn main() {{ {body} }}\n")).unwrap();
            let out = avocet()
                .args(["check", "--error-format=ai-json"])
                .arg(&source)
                .output()
                .unwrap();
            assert!(!out.status.success(), "{}", text(&out));
            let report: serde_json::Value =
                serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", text(&out)));
            let codes: Vec<_> = report["diagnostics"].as_array().unwrap().iter().collect();
            assert_eq!(codes.len(), 1, "{body}: {report}");
            assert_eq!(codes[0]["code"], code, "{body}: {report}");
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn range_endpoints_remain_live_across_async_suspension() {
    let source = repo().join("tests/llvm_values/range_async_liveness.avo");
    let out = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
}

#[test]
fn map_iteration_key_and_value_kinds_compile_with_llvm() {
    let source = repo().join("tests/llvm_values/map_iteration_kinds.avo");
    debug_and_release(
        "map_iteration_kinds",
        &source,
        3,
        3,
        &[],
        Some("50\n8\n3\n6\n6\n8\n0\n35\n"),
    );
}

#[test]
fn list_mutation_matches_debug_and_preserves_cow_ownership() {
    let source = repo().join("tests/llvm_values/list_mutation.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    // `i64?` and `str?` compare through their generated equality functions (DESIGN-FE-003).
    debug_and_release(
        "list_mutation",
        &source,
        3,
        3,
        &[],
        Some("true\ntrue\ntrue\ntrue\n2\n4\n6\ntrue\n2\nfirst\nlast\n0\n"),
    );
}

#[test]
fn list_mutation_preserves_negative_narrow_values() {
    let dir = scratch("list_mutation_signed_source");
    let source = dir.join("signed.avo");
    fs::write(&source, "fn main() {\n let mut xs: [i16] = [i16(-32000), i16(-1)]\n println(i64(xs.remove(0) ?? 0))\n println(i64(xs.pop() ?? 0))\n}\n").unwrap();
    let jit = avocet().arg("run").arg(&source).output().unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    assert_eq!(stdout(&jit), "-32000\n-1\n");
    debug_and_release(
        "list_mutation_signed",
        &source,
        1,
        1,
        &[],
        Some("-32000\n-1\n"),
    );
    let _ = fs::remove_dir_all(&dir);
}

/// 0.1.4-w10: LANG-1 Map API and iteration, LANG-3 List mutation, LANG-4 shifts and
/// `clamp`, LANG-5 Range and `enumerate` and LANG-6 attributes in one program. The
/// attributed functions warn but compile, and every function stays in LLVM.
#[test]
fn lang_features_compose_across_jit_debug_and_llvm() {
    let source = repo().join("tests/llvm_values/lang_integration.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    let warnings = stdout(&jit);
    assert!(
        warnings.contains("W4025") && warnings.contains("W4026"),
        "{}",
        text(&jit)
    );
    let expected = "1945810880\n10\n21\n6\n6\n2\n22\n6\ntrue\n16\n4\n2\n16\n15\n0\n255\n0\n42\n0\n";
    let run = avocet().arg("run").arg(&source).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(stdout(&run), expected, "{}", text(&run));
    debug_and_release("lang_integration", &source, 7, 7, &[], Some(expected));
}

#[test]
fn list_insert_out_of_bounds_traps_in_debug_and_release() {
    let dir = scratch("list_insert_bounds");
    let source = dir.join("list_insert_bounds.avo");
    fs::write(
        &source,
        "fn main() {\n    let mut values = [1]\n    values.insert(2, 3)\n}\n",
    )
    .unwrap();

    for (name, release) in [("debug", false), ("release", true)] {
        let executable = exe(&dir, name);
        let build_out = build(&source, release, &executable);
        if release {
            let _ = used_llvm(&build_out);
        }
        let run = Command::new(&executable).output().unwrap();
        assert!(!run.status.success(), "{}", text(&run));
        let diagnostic = format!("{}{}", stdout(&run), String::from_utf8_lossy(&run.stderr));
        assert!(
            diagnostic.contains("E3023 index_out_of_bounds"),
            "{diagnostic}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn str_chars_split_and_join_compile_with_llvm_and_match_debug() {
    let source = repo().join("tests/llvm_values/str_split_join.avo");
    let expected = "6\n0\n3\nccc-bb-a\n\nü\n\nx,y,z\n[]\n3\n4\na,,b,\n15\n";
    debug_and_release("str_split_join", &source, 6, 6, &[], Some(expected));
}

#[test]
fn len_fields_interpolate_with_llvm_and_match_debug() {
    let source = repo().join("tests/llvm_values/len_interpolation.avo");
    let expected = "héllo: 6 bytes, 3 items, 2 keys\n: 0 bytes, 0 items, 0 keys\nkim (2) 3\n";
    debug_and_release("len_interpolation", &source, 3, 3, &[], Some(expected));
}

#[test]
fn sort_by_uses_llvm_for_empty_duplicate_and_sorted_inputs() {
    let dir = scratch("sort_by");
    let source = dir.join("sort_by.avo");
    fs::write(
        &source,
        r#"struct Item {
    pub key: i64
    pub tag: i64
}
fn main() {
    let empty: [Item] = []
    println(empty.sort_by(|a, b| a.key < b.key).len)

    let duplicates = [Item { key: 2, tag: 0 }, Item { key: 1, tag: 1 },
        Item { key: 2, tag: 2 }, Item { key: 1, tag: 3 }]
    let stable = duplicates.sort_by(|a, b| a.key < b.key)
    println(stable[0].tag)
    println(stable[1].tag)
    println(stable[2].tag)
    println(stable[3].tag)

    let sorted = [Item { key: 1, tag: 4 }, Item { key: 2, tag: 5 }, Item { key: 3, tag: 6 }]
    let result = sorted.sort_by(|a, b| a.key < b.key)
    println(result[0].key)
    println(result[2].key)
    println(sorted[0].tag)
}
"#,
    )
    .unwrap();

    let expected = "0\n1\n3\n0\n2\n1\n3\n4\n";
    let debug_exe = exe(&dir, "debug");
    build(&source, false, &debug_exe);
    let debug = Command::new(&debug_exe).output().unwrap();
    assert!(debug.status.success(), "{}", text(&debug));
    assert_eq!(stdout(&debug), expected, "{}", text(&debug));

    let release_exe = exe(&dir, "release");
    let release_build = build(&source, true, &release_exe);
    if used_llvm(&release_build) {
        assert_eq!(
            count(&release_build, "llvm-fns"),
            (1, 1),
            "{}",
            text(&release_build)
        );
    }
    let release = Command::new(&release_exe).output().unwrap();
    assert!(release.status.success(), "{}", text(&release));
    assert_eq!(stdout(&release), expected, "{}", text(&release));
    let _ = fs::remove_dir_all(&dir);
}

/// RFC-0013: `sort_by` moves its elements without bounds checks. For every length up to 33 and
/// for comparators that define no order, the JIT (strict allocation audit), Debug and Release
/// return each element once, and the LLVM IR has no check for a move.
#[test]
fn sort_by_moves_stay_in_bounds_for_every_comparator() {
    let dir = scratch("sort_by_moves");
    let source = dir.join("sort_by_moves.avo");
    fs::write(
        &source,
        r#"struct Rec {
    pub key: i64
    pub tag: i64
    pub name: str
}
fn records(n: i64) -> [Rec] {
    let mut xs: [Rec] = []
    let mut i = 0
    while i < n {
        xs.push(Rec { key: (i * 7 + 3) % 5, tag: i, name: "r${i}" })
        i += 1
    }
    return xs
}
fn by_key(xs: [Rec]) -> [Rec] {
    return xs.sort_by(|a, b| a.key < b.key)
}
fn always(xs: [Rec]) -> [Rec] {
    return xs.sort_by(|a, b| true)
}
fn never(xs: [Rec]) -> [Rec] {
    return xs.sort_by(|a, b| false)
}
fn no_order(xs: [Rec]) -> [Rec] {
    let mut calls = 0
    return xs.sort_by(|a, b| {
        calls += 1
        (a.tag * 31 + b.tag * 17 + calls) % 3 == 0
    })
}
fn by_loop(xs: [Rec]) -> [Rec] {
    return xs.sort_by(|a, b| {
        let mut i = 0
        while i < a.key {
            i += 1
        }
        i < b.key
    })
}
fn is_stable(xs: [Rec]) -> bool {
    let mut i = 1
    while i < xs.len() {
        let p = xs[i - 1]
        let q = xs[i]
        if p.key > q.key or (p.key == q.key and p.tag > q.tag) {
            return false
        }
        i += 1
    }
    return true
}
fn has_each_once(xs: [Rec], n: i64) -> bool {
    let mut seen: [i64] = []
    let mut i = 0
    while i < n {
        seen.push(0)
        i += 1
    }
    for x in xs {
        if x.name != "r${x.tag}" {
            return false
        }
        seen[x.tag] += 1
    }
    for count in seen {
        if count != 1 {
            return false
        }
    }
    return xs.len() == n
}
fn failures() -> i64 {
    let mut failed = 0
    let mut n = 0
    while n <= 33 {
        let xs = records(n)
        for ys in [by_key(xs), always(xs), never(xs), no_order(xs), by_loop(xs), xs] {
            if not has_each_once(ys, n) {
                failed += 1
            }
        }
        if not is_stable(by_key(xs)) or not is_stable(by_loop(xs)) {
            failed += 1
        }
        n += 1
    }
    return failed
}
fn main() {
    println(failures())
    println(no_order(records(9)).map(|r| r.name).join(","))
}
test "sort_by keeps every element" {
    assert(failures() == 0)
}
"#,
    )
    .unwrap();

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));

    let debug_exe = exe(&dir, "debug");
    build(&source, false, &debug_exe);
    let debug = Command::new(&debug_exe).output().unwrap();
    assert!(debug.status.success(), "{}", text(&debug));
    assert!(stdout(&debug).starts_with("0\n"), "{}", text(&debug));

    let release_exe = exe(&dir, "release");
    let ir = dir.join("release.ll");
    let release_build = avocet()
        .args(["build", "--release", "--emit-llvm-ir"])
        .arg(&ir)
        .arg("-o")
        .arg(&release_exe)
        .arg(&source)
        .output()
        .unwrap();
    assert!(release_build.status.success(), "{}", text(&release_build));
    if used_llvm(&release_build) {
        let ir = fs::read_to_string(&ir).unwrap();
        assert!(ir.contains("%move_dst_data"), "{ir}");
        assert!(!ir.contains("%move_bounds"), "{ir}");
    }
    let release = Command::new(&release_exe).output().unwrap();
    assert!(release.status.success(), "{}", text(&release));
    assert_eq!(stdout(&release), stdout(&debug), "{}", text(&release));
    let _ = fs::remove_dir_all(&dir);
}

/// `sort_by` on lists of scalars stored at their natural size (`[i64]`, `[f64]`, `[bool]`,
/// `[i32]`, `[u8]`) and on a list of lists slices its work lists with LLVM: every sorting
/// function is LLVM, and the JIT (strict allocation audit), Debug and Release agree on stable
/// order, empty and one-element inputs and an unchanged source.
#[test]
fn sort_by_scalar_lists_use_llvm() {
    let dir = scratch("sort_by_scalars");
    let source = dir.join("sort_by_scalars.avo");
    fs::write(
        &source,
        r#"fn ints(xs: [i64]) -> [i64] {
    return xs.sort_by(|a, b| a > b)
}
fn parity(xs: [i64]) -> [i64] {
    return xs.sort_by(|a, b| a % 2 < b % 2)
}
fn floats(xs: [f64]) -> [f64] {
    return xs.sort_by(|a, b| a < b)
}
fn flags(xs: [bool]) -> [bool] {
    return xs.sort_by(|a, b| a and not b)
}
fn narrow(xs: [i32]) -> [i32] {
    return xs.sort_by(|a, b| a < b)
}
fn bytes(xs: [u8]) -> [u8] {
    return xs.sort_by(|a, b| a > b)
}
fn rows() -> i64 {
    let grid = [[1, 2, 3], [4], [5, 6]].sort_by(|a, b| a.len < b.len)
    return grid[0][0] * 100 + grid[2][2]
}
fn report() -> i64 {
    let xs = [3, 1, 4, 1, 5, 9, 2, 6]
    let s = ints(xs)
    let p = parity([5, 2, 3, 8, 1, 4])
    let e: [i64] = []
    let f = floats([2.5, -1.0, 0.5])
    let g = flags([false, true, false, true])
    let n = narrow([i32(30), i32(-2), i32(7)])
    let b = bytes([u8(1), u8(200), u8(7)])
    let mut total = s[0] * 100 + s[7] * 10 + xs[0]
    total = total * 1000 + p[0] * 100 + p[2] * 10 + p[3]
    total = total * 1000 + ints(e).len + ints([7]).len * 10 + ints([7])[0] * 100
    if f[0] + f[2] == 1.5 {
        total += 1
    }
    if g[0] and g[1] and not g[2] {
        total += 2
    }
    return total * 10000 + i64(n[0]) + i64(n[2]) * 10 + i64(b[0]) + i64(b[2]) + rows()
}
fn main() {
    println(report())
}
test "scalar sort_by" {
    assert(report() == 9132457130000 + 298 + 201 + 403)
}
"#,
    )
    .unwrap();

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));

    let expected = format!("{}\n", 9_132_457_130_000_i64 + 298 + 201 + 403);
    let debug_exe = exe(&dir, "debug");
    build(&source, false, &debug_exe);
    let debug = Command::new(&debug_exe).output().unwrap();
    assert!(debug.status.success(), "{}", text(&debug));
    assert_eq!(stdout(&debug), expected, "{}", text(&debug));

    let release_exe = exe(&dir, "release");
    let release_build = build(&source, true, &release_exe);
    if used_llvm(&release_build) {
        assert_eq!(
            count(&release_build, "llvm-fns"),
            (9, 9),
            "{}",
            text(&release_build)
        );
    }
    let release = Command::new(&release_exe).output().unwrap();
    assert!(release.status.success(), "{}", text(&release));
    assert_eq!(stdout(&release), expected, "{}", text(&release));
    let _ = fs::remove_dir_all(&dir);
}

/// RFC-0011: immutable comparator parameters borrow their elements. Field, nested field and
/// borrowed-argument reads, owned uses (`let saved = a`, `push`), a `mut` parameter's copy, and
/// empty and one-element inputs agree in the JIT (strict allocation audit), Debug and Release.
#[test]
fn sort_by_borrowed_comparator_parameters_keep_ownership() {
    let dir = scratch("sort_by_borrowed");
    let source = dir.join("sort_by_borrowed.avo");
    fs::write(
        &source,
        r#"struct Inner {
    pub rank: i64
}
struct Rec {
    pub key: i64
    pub name: str
    pub inner: Inner
}
fn rank_of(r: Rec) -> i64 {
    return r.inner.rank
}
fn records() -> [Rec] {
    return [Rec { key: 2, name: "b0", inner: Inner { rank: 3 } },
        Rec { key: 1, name: "a1", inner: Inner { rank: 1 } },
        Rec { key: 2, name: "b2", inner: Inner { rank: 2 } },
        Rec { key: 1, name: "a3", inner: Inner { rank: 0 } }]
}
fn names(xs: [Rec]) -> str {
    return xs.map(|r| r.name).join(",")
}
fn kept_names(xs: [Rec]) -> str {
    let mut kept: [Rec] = []
    let sorted = xs.sort_by(|a, b| {
        let saved = a
        kept.push(b)
        saved.key < b.key
    })
    return names(sorted) + " " + kept[0].name
}
fn scaled(xs: [Rec]) -> str {
    return names(xs.sort_by(|a: mut Rec, b| {
        a.key = 0 - a.inner.rank
        a.key < 0 - b.inner.rank
    }))
}
fn report() -> str {
    let xs = records()
    let one = [Rec { key: 5, name: "x", inner: Inner { rank: 0 } }]
    let empty: [Rec] = []
    return names(xs.sort_by(|a, b| a.key < b.key)) + "|"
        + names(xs.sort_by(|a, b| a.name > b.name)) + "|"
        + names(xs.sort_by(|a, b| rank_of(a) < rank_of(b))) + "|"
        + names(xs.sort_by(|a, b| a.inner.rank > b.inner.rank)) + "|"
        + kept_names(xs) + "|" + scaled(xs) + "|" + names(xs) + "|"
        + names(one.sort_by(|a, b| a.key < b.key)) + "|"
        + names(empty.sort_by(|a, b| a.key < b.key))
}
fn main() {
    println(report())
}
test "borrowed comparator parameters" {
    assert(report() == "a1,a3,b0,b2|b2,b0,a3,a1|a3,a1,b2,b0|b0,b2,a1,a3|a1,a3,b0,b2 b0|b0,b2,a1,a3|b0,a1,b2,a3|x|")
}
"#,
    )
    .unwrap();

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));

    let expected = "a1,a3,b0,b2|b2,b0,a3,a1|a3,a1,b2,b0|b0,b2,a1,a3|a1,a3,b0,b2 b0|b0,b2,a1,a3|b0,a1,b2,a3|x|\n";
    let debug_exe = exe(&dir, "debug");
    build(&source, false, &debug_exe);
    let debug = Command::new(&debug_exe).output().unwrap();
    assert!(debug.status.success(), "{}", text(&debug));
    assert_eq!(stdout(&debug), expected, "{}", text(&debug));

    let release_exe = exe(&dir, "release");
    let release_build = build(&source, true, &release_exe);
    if used_llvm(&release_build) {
        // Every function, including `names`, which joins strings, compiles with LLVM.
        assert_eq!(
            count(&release_build, "llvm-fns"),
            (7, 7),
            "{}",
            text(&release_build)
        );
    }
    let release = Command::new(&release_exe).output().unwrap();
    assert!(release.status.success(), "{}", text(&release));
    assert_eq!(stdout(&release), expected, "{}", text(&release));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn missing_map_keys_trap_in_jit_debug_and_llvm() {
    let dir = scratch("map_missing");
    for (name, key, missing) in [("int", "1", "2"), ("str", "\"a\"", "\"b\"")] {
        let source = dir.join(format!("{name}.avo"));
        fs::write(
            &source,
            format!(
                r#"fn miss() -> i64 {{
    let m = {{{key}: 0}}
    return m[{missing}]
}}
fn main() {{ println(miss()) }}
test "missing" {{ println(miss()) }}
"#
            ),
        )
        .unwrap();
        let jit = avocet()
            .args(["test", "--error-format=ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&jit.stdout).unwrap();
        assert!(!jit.status.success(), "{report}");
        let diag = &report["diagnostics"][0];
        assert_eq!(diag["code"], "E3099", "{report}");
        assert!(
            diag["message"]
                .as_str()
                .unwrap()
                .contains("map key not found"),
            "{report}"
        );
        for release in [false, true] {
            let bin = exe(&dir, &format!("{name}_{release}"));
            let out = build(&source, release, &bin);
            if release && used_llvm(&out) {
                assert_eq!(count(&out, "llvm-fns"), (2, 2), "{}", text(&out));
            }
            let run = Command::new(bin).output().unwrap();
            assert_eq!(run.status.code(), Some(101), "{}", text(&run));
            assert!(
                run.stdout.is_empty()
                    && String::from_utf8_lossy(&run.stderr).contains("E3099: map key not found"),
                "{}",
                text(&run)
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn map_benchmarks_run_the_lookup_loop_in_llvm() {
    let dir = scratch("map_bench");
    for name in ["map_int_insert_lookup", "map_str_insert_lookup"] {
        let template = repo().join(format!("tests/benchmarks/language_features/{name}.avo"));
        let source = dir.join(format!("{name}.avo"));
        fs::write(
            &source,
            fs::read_to_string(template)
                .unwrap()
                .replace("SIZE", "1000"),
        )
        .unwrap();
        let dest = exe(&dir, name);
        let ir = dir.join(format!("{name}.ll"));
        let out = avocet()
            .args(["build", "--release", "--emit-llvm-ir"])
            .arg(&ir)
            .arg("-o")
            .arg(&dest)
            .arg(&source)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", text(&out));
        if used_llvm(&out) {
            assert_eq!(count(&out, "llvm-fns"), (2, 2), "{}", text(&out));
            let ir = fs::read_to_string(ir).unwrap();
            assert!(ir.contains("call i32 @avocet_map_get_owned_v1("), "{name}");
        }
        let run = Command::new(dest).output().unwrap();
        assert!(run.status.success(), "{}", text(&run));
        assert_eq!(stdout(&run), "499500\n", "{name}");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// FBIP once recycled a removed pool value for the record passed to `set` while
/// `c.name.len()` still read it, a use-after-free that crashed on Linux in Debug and Release.
#[test]
fn fbip_keeps_values_read_by_receiver_methods_alive() {
    let source = repo().join("tests/llvm_values/fbip_receiver_reuse.avo");
    let expected = "3088890\n3088890\n";
    debug_and_release("fbip_receiver", &source, 3, 3, &[], Some(expected));
}

/// Every runnable `tests/ui/pass` program now compiles 100% with LLVM under strict `--release`
/// after `0.1.7-w9` (LLVM-1 Stage 2), including `async` coroutines and structured concurrency
/// (`remediation_r4_async_poll`, `remediation_r4_threads`), with zero Cranelift fallbacks.
const UI_PASS_FALLBACKS: &[(&str, usize, usize, &[&str])] = &[
    ("locals_named_value_task_py", 6, 6, &[]),
    // Streaming character loops keep both vowels and reverse in LLVM.
    // One more function: the `invariant` of `Meter`, `Meter$invariant$0` (DESIGN-MIR-005).
    ("remediation_r2_checked", 7, 7, &[]),
    // One more function: the generated equality function of a compared type (DESIGN-FE-003).
    ("remediation_r2_collections", 6, 6, &[]),
    ("remediation_r2_sys", 4, 4, &[]),
    ("remediation_r4_async_poll", 3, 3, &[]),
    ("remediation_r4_threads", 7, 7, &[]),
    ("std_env_io", 3, 3, &[]),
    ("std_fs_no_replace", 3, 3, &[]),
];

/// Without `--verbose`, functions left to Cranelift are grouped by cause, with a count, at most
/// three functions and a pointer to `--verbose`. Strict `--release` fails closed with the same
/// grouped summary; `--allow-cranelift-fallback` emits it as a warning and links mixed objects.
#[test]
fn fallback_warning_groups_functions_by_cause() {
    let dir = scratch("fallback_groups");
    let source = dir.join("groups.avo");
    fs::write(
        &source,
        "fn rows(table: str) -> i64\n    ensures result == old(table.len)\n{\n    return table.len\n}\n\nfn paragraphs(text: str) -> i64\n    ensures result == old(text.len)\n{\n    return text.len\n}\n\nfn main() {\n    println(rows(\"a\\nb\") + paragraphs(\"c\"))\n}\n",
    )
    .unwrap();
    let strict_out = avocet()
        .env("AVOCET_TEST_CRANELIFT_FNS", "rows,paragraphs")
        .args(["build", "--release", "-o"])
        .arg(exe(&dir, "groups_strict"))
        .arg(&source)
        .output()
        .unwrap();
    assert_eq!(strict_out.status.code(), Some(2), "{}", text(&strict_out));
    assert!(!exe(&dir, "groups_strict").exists());
    let strict_stderr = String::from_utf8_lossy(&strict_out.stderr).replace("\r\n", "\n");
    assert!(
        strict_stderr.contains(
            "LLVM Release cannot lower 2 of 3 functions:\n  2  forced to Cranelift by AVOCET_TEST_CRANELIFT_FNS: rows, paragraphs\n  = note: pass --verbose to list every function with its reason\n"
        ) && strict_stderr.contains("--allow-cranelift-fallback"),
        "{}",
        text(&strict_out)
    );

    let out = avocet()
        .env("AVOCET_TEST_CRANELIFT_FNS", "rows,paragraphs")
        .args(["build", "--release", "--allow-cranelift-fallback", "-o"])
        .arg(exe(&dir, "groups"))
        .arg(&source)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    if used_llvm(&out) {
        let stderr = String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n");
        assert!(
            stderr.contains(
                "warning: LLVM Release leaves 2 of 3 functions to Cranelift:\n  2  forced to Cranelift by AVOCET_TEST_CRANELIFT_FNS: rows, paragraphs\n  = note: pass --verbose to list every function with its reason\n"
            ),
            "{}",
            text(&out)
        );
        assert!(!stderr.contains("(operation "), "{}", text(&out));
    }

    // More than 3 functions with the same cause truncate to `+N more`.
    let many = dir.join("many.avo");
    fs::write(
        &many,
        "fn f1(x: i64) -> i64\n    ensures result == old(x)\n{\n    return x\n}\n\
         fn f2(x: i64) -> i64\n    ensures result == old(x)\n{\n    return x\n}\n\
         fn f3(x: i64) -> i64\n    ensures result == old(x)\n{\n    return x\n}\n\
         fn f4(x: i64) -> i64\n    ensures result == old(x)\n{\n    return x\n}\n\
         fn main() {\n    println(f1(1) + f2(2) + f3(3) + f4(4))\n}\n",
    )
    .unwrap();
    let out = avocet()
        .env("AVOCET_TEST_CRANELIFT_FNS", "f1,f2,f3,f4")
        .args(["build", "--release", "--allow-cranelift-fallback", "-o"])
        .arg(exe(&dir, "many"))
        .arg(&many)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    if used_llvm(&out) {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(
                "  4  forced to Cranelift by AVOCET_TEST_CRANELIFT_FNS: f1, f2, f3, +1 more"
            ),
            "{}",
            text(&out)
        );
    }

    // `remediation_r4_threads.avo` now compiles 100% with LLVM under strict `--release`.
    let threads = repo().join("tests/ui/pass/remediation_r4_threads.avo");
    let out = avocet()
        .args(["build", "--release", "-o"])
        .arg(exe(&dir, "threads"))
        .arg(&threads)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    if used_llvm(&out) {
        assert_eq!(count(&out, "llvm-fns"), (7, 7), "{}", text(&out));
        assert!(
            !String::from_utf8_lossy(&out.stderr).contains("leaves"),
            "{}",
            text(&out)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

fn check_ui_pass_fallback(name: &str) {
    let &(_, fns, llvm, leaves) = UI_PASS_FALLBACKS
        .iter()
        .find(|entry| entry.0 == name)
        .unwrap();
    let dir = scratch(&format!("fallback_{name}"));
    let source = repo().join(format!("tests/ui/pass/{name}.avo"));
    let out = build(&source, true, &exe(&dir, name));
    let stderr = String::from_utf8_lossy(&out.stderr);
    if llvm == 0 && stderr.contains("no function has an executable LLVM lowering") {
        // The whole program falls back for the reasons below.
    } else if llvm == 0 || !used_llvm(&out) {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
            "{name}: {}",
            text(&out)
        );
        let _ = fs::remove_dir_all(&dir);
        return;
    } else {
        assert_eq!(
            count(&out, "llvm-fns"),
            (llvm, fns),
            "{name}: {}",
            text(&out)
        );
        let left = stderr.matches(" (operation ").count() + stderr.matches(" (async ").count();
        assert_eq!(left, leaves.len(), "{name}: {}", text(&out));
    }
    for leaf in leaves {
        assert!(stderr.contains(leaf), "{name}: {leaf}\n{}", text(&out));
    }
    let _ = fs::remove_dir_all(&dir);
}

macro_rules! ui_pass_fallback_tests {
    ($($name:ident)*) => {
        mod remaining_ui_pass_fallbacks_are_pinned_with_their_reasons {
            $(
                #[test]
                fn $name() {
                    super::check_ui_pass_fallback(stringify!($name));
                }
            )*

            #[test]
            fn every_program_has_a_test() {
                let names: Vec<_> = super::UI_PASS_FALLBACKS.iter().map(|entry| entry.0).collect();
                assert_eq!(names, [$(stringify!($name)),*]);
            }
        }
    };
}

ui_pass_fallback_tests! {
    locals_named_value_task_py
    remediation_r2_checked
    remediation_r2_collections
    remediation_r2_sys
    remediation_r4_async_poll
    remediation_r4_threads
    std_env_io
    std_fs_no_replace
}

#[test]
fn cranelift_and_llvm_map_descriptors_match_across_concrete_types() {
    use avocet_diag::SourceFile;
    use avocet_hir::{Ty, ValueLayouts};

    let src = SourceFile::new(
        "map_descriptor_parity.avo",
        r#"
struct Item { id: i64, name: str }
struct Gen<T> { value: T }
struct Node { value: i64, next: Node? }
enum Change { None, Num(i64), Txt(str) }
"#,
    );
    let parsed = avocet_parser::parse(&src);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&src, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);

    let layouts = ValueLayouts::new(&hir.program.structs);
    let enums = &hir.program.enums;
    let named = |name: &str, args: Vec<Ty>| Ty::Named {
        name: name.into(),
        args,
    };
    let item = named("Item", vec![]);
    let id_item = named("std.arena.Id", vec![item.clone()]);
    let cases = vec![
        Ty::Unit,
        Ty::Bool,
        Ty::I8,
        Ty::U8,
        Ty::I16,
        Ty::U16,
        Ty::I32,
        Ty::U32,
        Ty::I64,
        Ty::U64,
        Ty::F32,
        Ty::F64,
        named("std.time.Duration", vec![]),
        Ty::Str,
        Ty::Optional(Box::new(Ty::Str)),
        Ty::Optional(Box::new(Ty::I64)),
        Ty::Optional(Box::new(Ty::Optional(Box::new(Ty::I64)))),
        id_item.clone(),
        Ty::Optional(Box::new(id_item)),
        item.clone(),
        Ty::Optional(Box::new(item)),
        Ty::Tuple(vec![Ty::I64, Ty::Str]),
        named("Change", vec![]),
        Ty::Result {
            ok: Box::new(Ty::I64),
            err: Box::new(Ty::Str),
        },
        Ty::List(Box::new(Ty::I64)),
        Ty::List(Box::new(Ty::Str)),
        Ty::List(Box::new(Ty::List(Box::new(Ty::Str)))),
        Ty::Map {
            key: Box::new(Ty::I64),
            value: Box::new(Ty::Str),
        },
        Ty::Fn {
            params: vec![Ty::I64],
            ret: Box::new(Ty::I64),
        },
        named("Gen", vec![Ty::I64]),
        named("Gen", vec![Ty::Str]),
        named("Node", vec![]),
    ];

    for ty in &cases {
        let clif = avocet_codegen_cranelift::map_descriptor_summary(&layouts, enums, ty)
            .unwrap_or_else(|e| panic!("Cranelift descriptor failed for {ty}: {e}"));
        let llvm = avocet_codegen_mlir::llvm_map_descriptor_summary(&layouts, enums, ty)
            .unwrap_or_else(|| panic!("LLVM descriptor missing for {ty}"));
        assert_eq!(
            (
                clif.abi_version,
                clif.flags,
                clif.size,
                clif.align,
                clif.has_clone,
                clif.has_drop,
            ),
            (
                llvm.abi_version,
                llvm.flags,
                llvm.size,
                llvm.align,
                llvm.has_clone,
                llvm.has_drop,
            ),
            "descriptor mismatch for {ty}"
        );
    }
}

#[test]
fn llvm_map_v1_unifies_descriptors_cow_and_eliminates_legacy_calls() {
    let dir = scratch("map_v1_unified_src");
    let source = dir.join("map_v1_unified.avo");
    fs::write(
        &source,
        r#"
struct Item { id: i64, label: str }

fn build_first() -> {str: Item?} {
    let first: {str: Item?} = {"a": Some(Item { id: 1, label: "one" }), "b": none}
    let second: {str: Item?} = {"c": Some(Item { id: 2, label: "two" })}
    if second.contains("c") {
        return first
    }
    return second
}

fn exercise_maps() -> i64 {
    let mut m = build_first()
    let snap = m
    let third: {str: Item?} = {"x": Some(Item { id: 3, label: "three" })}
    m["a"] = Some(Item { id: 10, label: "updated" })
    m["z"] = none
    let mut score = 0
    match m.get("a") {
        Some(Some(item)) => { score += item.id }
        _ => {}
    }
    match m.get("b") {
        Some(none) => { score += 100 }
        _ => {}
    }
    match m.get("missing") {
        none => { score += 1000 }
        _ => {}
    }
    match snap.get("a") {
        Some(Some(item)) => { score += item.id }
        _ => {}
    }
    match m.remove("a") {
        Some(Some(item)) => { score += item.id }
        _ => {}
    }
    let keys = m.keys()
    score += keys.len + third.len

    let mut units: {i64: ()} = {1: (), 2: ()}
    let unit_snap = units
    units[3] = ()
    let _u = units[1]
    match units.get(2) {
        Some(_) => { score += 10000 }
        none => {}
    }
    match units.get(99) {
        none => { score += 100000 }
        Some(_) => {}
    }
    match units.remove(2) {
        Some(_) => { score += 1000000 }
        none => {}
    }
    score += units.len + unit_snap.len
    return score
}

fn main() {
    println(exercise_maps())
}

test "unified v1 map ops and unit values" {
    assert exercise_maps() == 1111128
}
"#,
    )
    .unwrap();

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));

    debug_and_release("map_v1_unified", &source, 3, 3, &[], Some("1111128\n"));

    let ir_path = dir.join("map_v1_unified.ll");
    let release = exe(&dir, "release_ir");
    let out = avocet()
        .args(["build", "--release", "--emit-llvm-ir"])
        .arg(&ir_path)
        .arg("-o")
        .arg(&release)
        .arg(&source)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    if used_llvm(&out) {
        assert_eq!(count(&out, "llvm-fns"), (3, 3), "{}", text(&out));
        let ir = fs::read_to_string(&ir_path).unwrap();
        for required in [
            "call i32 @avocet_map_new_v1(",
            "call i32 @avocet_map_insert_owned_v1(",
            "call i32 @avocet_map_get_owned_v1(",
            "call i32 @avocet_map_remove_owned_v1(",
            "call i64 @avocet_map_contains_v1(",
            "call ptr @avocet_map_keys_v1(",
            "call i64 @avocet_map_len(",
            "call i32 @avocet_map_cow_owned_v1(",
            "call void @avocet_map_drop_v1(",
            "{ i32 1, i32 0, i64 0, i64 1, ptr null, ptr null }",
        ] {
            assert!(ir.contains(required), "missing {required} in IR\n{ir}");
        }
        for forbidden in [
            "@avocet_cow_map",
            "@avocet_map_new(",
            "@avocet_map_insert(",
            "@avocet_map_get(",
            "@avocet_map_copy(",
            "@avocet_map_drop(",
            "@avocet_value_descriptor_v1_for_",
        ] {
            assert!(
                !ir.contains(forbidden),
                "unexpected legacy {forbidden} in IR\n{ir}"
            );
        }
        // Three `{str: Item?}` literals across two functions share one descriptor and one callback pair.
        assert_eq!(
            ir.matches("= internal constant { i32, i32, i64, i64, ptr, ptr }")
                .count(),
            2,
            "expected exactly two descriptors (Item? and unit)\n{ir}"
        );
        assert_eq!(
            ir.matches("define internal i32 @avocet.map.clone.").count(),
            1,
            "expected one deduplicated clone callback\n{ir}"
        );
        assert_eq!(
            ir.matches("define internal void @avocet.map.drop.").count(),
            1,
            "expected one deduplicated drop callback\n{ir}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn two_word_optional_and_result_boxes_work_across_jit_debug_and_llvm_release() {
    let dir = scratch("two_word_tagged_boxes_src");
    let source = dir.join("two_word_tagged_boxes.avo");
    fs::write(
        &source,
        r#"struct Item { value: i64 }

struct Holder {
    tag: i64
    nested: (Id<Item>?)?
    res: Result<Id<Item>, str>
}

fn fbip_bump(h: Holder, next_nested: (Id<Item>?)?, next_res: Result<Id<Item>, str>) -> Holder {
    return Holder { tag: h.tag + 1, nested: next_nested, res: next_res }
}

fn unwrap_nested(opt: (Id<Item>?)?) -> Id<Item>? {
    let inner = opt?
    return inner
}

fn promote_niche(opt: Id<Item>?) -> (Id<Item>?)? {
    let id = opt?
    return Some(Some(id))
}

fn result_id_to_i64(pool: Pool<Item>, r: Result<Id<Item>, str>) -> Result<i64, str> {
    // Propagates 24-byte `Result<Id<Item>, str>` into 16-byte `Result<i64, str>`.
    let id = r?
    let item = pool.get(id) ?? Item { value: -1 }
    return Ok(item.value)
}

fn result_i64_to_id(r: Result<i64, str>, fallback: Id<Item>) -> Result<Id<Item>, str> {
    // Propagates 16-byte `Result<i64, str>` into 24-byte `Result<Id<Item>, str>`.
    let n = r?
    if n < 0 {
        return Err("neg")
    }
    return Ok(fallback)
}

fn result_id_to_id_opt(r: Result<Id<Item>, str>) -> Result<Id<Item>?, str> {
    // Same-size 24-byte -> 24-byte Result propagation.
    let id = r?
    return Ok(Some(id))
}

fn match_err_id(pool: Pool<Item>, r: Result<str, Id<Item>>) -> i64 {
    match r {
        Ok(s) => return s.len,
        Err(id) => {
            let item = pool.get(id) ?? Item { value: -1 }
            return item.value
        }
    }
}

fn clif_roundtrip_opt(x: (Id<Item>?)?) -> (Id<Item>?)? {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    match x {
        none => return none,
        Some(inner) => return Some(inner),
    }
}

fn clif_roundtrip_res(r: Result<Id<Item>, str>) -> Result<Id<Item>, str> {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    match r {
        Ok(id) => return Ok(id),
        Err(msg) => return Err(msg),
    }
}

fn clif_read_map(m: {i64: Id<Item>?}, k: i64) -> (Id<Item>?)? {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    return m.get(k)
}

fn run_all() -> i64 {
    let mut pool = Pool.new<Item>()
    let id1 = pool.insert(Item { value: 11 })
    let id2 = pool.insert(Item { value: 29 })

    // 1. Standalone (Id<Item>?)? and triple-nested ((Id<Item>?)?)?
    let o_none: (Id<Item>?)? = none
    let o_some_none: (Id<Item>?)? = Some(none)
    let o_some_id: (Id<Item>?)? = Some(Some(id1))
    let o_clone = o_some_id
    assert o_none == none
    assert o_some_none == Some(none)
    assert o_some_none != none
    assert o_some_id == o_clone
    assert o_some_id != Some(Some(id2))
    let triple: ((Id<Item>?)?)? = Some(o_some_id)
    assert triple == Some(Some(Some(id1)))

    // Optional ? across 24B <-> 16B niche representations
    assert unwrap_nested(o_none) == none
    assert unwrap_nested(o_some_none) == none
    assert unwrap_nested(o_some_id) == Some(id1)
    assert promote_niche(none) == none
    assert promote_niche(Some(id2)) == Some(Some(id2))

    // 2. Standalone Result<Id<Item>, str>, Result<str, Id<Item>>, Result<Id<Item>?, str>
    let ok_id: Result<Id<Item>, str> = Ok(id1)
    let err_str: Result<Id<Item>, str> = Err("boom" + "!")
    let err_str_shared = err_str
    assert ok_id == Ok(id1)
    assert ok_id != Ok(id2)
    assert ok_id != err_str
    assert err_str == Err("boom!")

    // Cross-size Result `?` propagation (24B -> 16B, 16B -> 24B, 24B -> 24B), both unique and shared.
    assert result_id_to_i64(pool, ok_id) == Ok(11)
    assert result_id_to_i64(pool, err_str_shared) == Err("boom!")
    assert result_id_to_i64(pool, Err("once" + "!")) == Err("once!")
    let err_16: Result<i64, str> = Err("small" + "!")
    let err_16_shared = err_16
    assert result_i64_to_id(Ok(7), id2) == Ok(id2)
    assert result_i64_to_id(err_16_shared, id2) == Err("small!")
    assert result_i64_to_id(Err("tiny" + "!"), id2) == Err("tiny!")
    assert result_id_to_id_opt(Ok(id1)) == Ok(Some(id1))
    assert result_id_to_id_opt(Err("keep" + "!")) == Err("keep!")
    assert err_str == Err("boom!")
    assert err_16 == Err("small!")

    let r_err_id: Result<str, Id<Item>> = Err(id2)
    let r_ok_str: Result<str, Id<Item>> = Ok("hello")
    assert r_err_id == Err(id2)
    assert r_err_id != r_ok_str
    let e_score = match_err_id(pool, r_err_id) + match_err_id(pool, r_ok_str)

    // 3. Records (FBIP reuse), tuples, and lists with 24B tagged boxes
    let h0 = Holder { tag: 1, nested: Some(none), res: Err("old" + "!") }
    let h1 = fbip_bump(h0, Some(Some(id2)), Ok(id1))
    assert h1.tag == 2
    assert h1.nested == Some(Some(id2))
    assert h1.res == Ok(id1)

    let tup_err: Result<Id<Item>, str> = Err("tup" + "!")
    let pair = (7, o_some_id, tup_err)
    assert pair.1 == Some(Some(id1))
    assert pair.2 == Err("tup!")

    let mut xs: [Id<Item>?] = [Some(id1), none]
    let p1 = xs.pop()
    let p2 = xs.remove(0)
    let p3 = xs.pop()
    assert p1 == Some(none)
    assert p2 == Some(Some(id1))
    assert p3 == none

    let mut boxed_list: [(Id<Item>?)?] = [none, Some(none), Some(Some(id2))]
    boxed_list.push(Some(Some(id1)))
    assert boxed_list.len == 4

    // 4. Maps storing Result<Id<Item>, str> and (Id<Item>?)?
    let mut rmap: {i64: Result<Id<Item>, str>} = {1: Ok(id1), 2: Err("map" + "!")}
    let rmap_snap = rmap
    assert rmap.get(1) == Some(Ok(id1))
    assert rmap.get(2) == Some(Err("map!"))
    assert rmap.get(3) == none
    assert rmap.remove(2) == Some(Err("map!"))
    assert rmap_snap.get(2) == Some(Err("map!"))

    let mut omap: {str: (Id<Item>?)?} = {"a": Some(Some(id1)), "b": Some(none), "c": none}
    assert omap.get("a") == Some(Some(Some(id1)))
    assert omap.get("b") == Some(Some(none))
    assert omap.get("c") == Some(none)
    assert omap.get("d") == none

    // 5. Mixed Cranelift <-> LLVM boundary
    let m_bound: {i64: Id<Item>?} = {1: Some(id1), 2: none}
    assert clif_roundtrip_opt(Some(Some(id1))) == Some(Some(id1))
    assert clif_roundtrip_opt(Some(none)) == Some(none)
    assert clif_roundtrip_opt(none) == none
    assert clif_roundtrip_res(Ok(id2)) == Ok(id2)
    assert clif_roundtrip_res(Err("cross" + "!")) == Err("cross!")
    assert clif_read_map(m_bound, 1) == Some(Some(id1))
    assert clif_read_map(m_bound, 2) == Some(none)
    assert clif_read_map(m_bound, 9) == none

    return e_score * 100 + h1.tag * 10 + boxed_list.len
}

test "two word optional and result boxes" {
    assert run_all() == 3424
}

fn main() {
    println(run_all())
}
"#,
    )
    .unwrap();

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));

    // All 16 non-`str.lines()` functions (including generated `__eq$` functions and `run_all`)
    // compile with LLVM; only the 3 `clif_*` helpers stay on Cranelift so 24-byte
    // `(Id<Item>?)?`, `Result<Id<Item>, str>`, and `{i64: Id<Item>?}` cross both directions of
    // the Cranelift <-> LLVM ABI boundary.
    debug_and_release(
        "two_word_tagged_boxes",
        &source,
        19,
        16,
        &["clif_roundtrip_opt", "clif_roundtrip_res", "clif_read_map"],
        Some("3424\n"),
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn narrow_integer_tuple_record_fields_match_across_cranelift_and_llvm() {
    let dir = scratch("narrow_tuple_fields_src");
    let source = dir.join("narrow_tuple_fields.avo");
    fs::write(
        &source,
        r#"struct S {
    small: (i32, u8)
}

struct Wide {
    tag: u8
    packed: (i8, u16, i32, u8)
    label: str
}

fn llvm_make_s(a: i32, b: u8) -> S {
    return S { small: (a, b) }
}

fn llvm_read_s(s: S) -> i64 {
    return i64(s.small.0) * 1000 + i64(s.small.1)
}

fn clif_make_s(a: i32, b: u8) -> S {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    return S { small: (a, b) }
}

fn clif_read_s(s: S) -> i64 {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    return i64(s.small.0) * 1000 + i64(s.small.1)
}

fn clif_cow_update(w: Wide, next_b: u8) -> Wide {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let mut copy = w
    copy.tag = next_b
    return copy
}

fn llvm_read_wide(w: Wide) -> i64 {
    return i64(w.tag) + i64(w.packed.0) + i64(w.packed.1) + i64(w.packed.2) + i64(w.packed.3) + w.label.len
}

fn run_all() -> i64 {
    // Direct reproducer from technical-debt.md: LLVM Release previously read 255 instead of 200.
    let s0 = S { small: (12, 200) }
    assert i64(s0.small.0) == 12
    assert i64(s0.small.1) == 200

    // Cranelift -> LLVM and LLVM -> Cranelift boundaries in both directions.
    let from_clif = clif_make_s(34, 200)
    assert llvm_read_s(from_clif) == 34200
    assert clif_read_s(from_clif) == 34200

    let from_llvm = llvm_make_s(-5, 250)
    assert clif_read_s(from_llvm) == -4750
    assert llvm_read_s(from_llvm) == -4750

    // Standalone narrow tuple and multi-width tuple inside a COW-copied record.
    let pair: (i32, u8) = (-100, 200)
    assert i64(pair.0) == -100
    assert i64(pair.1) == 200

    let w0 = Wide {
        tag: 201,
        packed: (-7, 40000, -1000, 200),
        label: "ab" + "cd",
    }
    let w1 = clif_cow_update(w0, 202)
    // w0 must keep its original narrow tuple and tag bytes after COW copy.
    assert llvm_read_wide(w0) == 201 - 7 + 40000 - 1000 + 200 + 4
    assert llvm_read_wide(w1) == 202 - 7 + 40000 - 1000 + 200 + 4

    return i64(s0.small.1) * 100000 + llvm_read_wide(w1)
}

test "narrow integer tuple fields" {
    assert run_all() == 20039399
}

fn main() {
    println(run_all())
}
"#,
    )
    .unwrap();

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));

    // Only the three `clif_*` helpers stay on Cranelift (via `u32` interpolation); `llvm_make_s`,
    // `llvm_read_s`, `llvm_read_wide`, `run_all`, and `main` all compile with LLVM.
    debug_and_release(
        "narrow_tuple_fields",
        &source,
        8,
        5,
        &["clif_make_s", "clif_read_s", "clif_cow_update"],
        Some("20039399\n"),
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn map_contracts_borrowed_projections_and_direct_time_compile_with_llvm() {
    let source = repo().join("tests/llvm_values/map_projections_contracts.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    debug_and_release(
        "map_projections_contracts",
        &source,
        4,
        4,
        &[],
        Some("6\n95\n666\n"),
    );

    // Missing-key borrowed projection traps with E3099 and violated Map contract traps with E3012.
    let dir = scratch("map_proj_traps");
    let missing_key = dir.join("missing_key.avo");
    fs::write(
        &missing_key,
        r#"struct Entry { name: str, value: i64 }
fn read_missing() -> i64 {
    let m: {i64: Entry} = {1: Entry { name: "a", value: 1 }}
    return m[99].value
}
pub fn main() {
    println(read_missing())
}
"#,
    )
    .unwrap();
    let missing_exe = exe(&dir, "missing_rel");
    let missing_build = build(&missing_key, true, &missing_exe);
    if used_llvm(&missing_build) {
        assert_eq!(
            count(&missing_build, "llvm-fns"),
            (2, 2),
            "{}",
            text(&missing_build)
        );
        let run = Command::new(&missing_exe).output().unwrap();
        assert!(!run.status.success(), "missing key must trap");
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(stderr.contains("E3099"), "expected E3099: {stderr}");
    }

    let bad_contract = dir.join("bad_contract.avo");
    fs::write(
        &bad_contract,
        r#"fn need_two(m: {i64: i64}) -> i64
    requires m.len == 2
{
    return m.len
}
pub fn main() {
    let m: {i64: i64} = {1: 10}
    println(need_two(m))
}
"#,
    )
    .unwrap();
    let contract_exe = exe(&dir, "contract_rel");
    let contract_build = build(&bad_contract, true, &contract_exe);
    if used_llvm(&contract_build) {
        assert_eq!(
            count(&contract_build, "llvm-fns"),
            (2, 2),
            "{}",
            text(&contract_build)
        );
        let run = Command::new(&contract_exe).output().unwrap();
        assert!(!run.status.success(), "violated map contract must trap");
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(
            stderr.contains("E3012: contract precondition failed"),
            "expected contract trap: {stderr}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

/// Narrow signed/unsigned integers (`i8`..`u32`, including `i32` and `Id.index` / `Id.generation` /
/// `Pool.len` directly in string interpolation) compile 100% with LLVM under strict `--release`
/// (zero Cranelift fallbacks) and match Debug, JIT, and WASM output.
#[test]
fn narrow_integer_and_id_direct_interpolation_compiles_with_llvm() {
    let dir = scratch("narrow_int_interp_src");
    let source = dir.join("narrow_int_interp.avo");
    fs::write(
        &source,
        r#"struct Rec {
    a: i8
    b: u8
    c: i16
    d: u16
    e: i32
    f: u32
}

struct Box<T> {
    v: T
}

struct Holder {
    id: std.arena.Id<i64>
}

fn params(a: i8, b: u8, c: i16, d: u16, e: i32, f: u32) -> str {
    return "{a} {b} {c} {d} {e} {f}"
}

fn mut_params(x: mut i32, y: mut u32) -> str {
    return "{x} {y}"
}

fn arena_fields() -> str {
    let mut p = std.arena.Pool.new<i64>()
    let id0 = p.insert(10)
    let id1 = p.insert(20)
    p.remove(id0)
    let id2 = p.insert(30)
    let holder = Holder { id: id2 }
    let ids: [std.arena.Id<i64>] = [id1, id2]
    return "{id1.index}:{id1.generation}:{id2.index}:{id2.generation}:{holder.id.index}:{ids[1].generation}:{p.len}"
}

fn containers() -> str {
    let r = Rec { a: -128, b: 255, c: -32768, d: 65535, e: -2147483648, f: 4294967295 }
    let b1 = Box { v: i32(-99) }
    let b2 = Box { v: u32(3000000000) }
    let xs: [i32] = [-10, 20]
    let ys: [u32] = [0, 4000000000]
    let t: (i32, u32) = (-7, 3000000000)
    let m1: {str: i32} = {"a": -5}
    let m2: {str: u32} = {"a": 4000000000}
    return "{r.a} {r.b} {r.c} {r.d} {r.e} {r.f} | {b1.v} {b2.v} | {xs[0]} {ys[1]} {t.0} {t.1} | {m1["a"]} {m2["a"]}"
}

fn exprs(x: i32, y: u32) -> str {
    return "{x + 1} {y - 1} {i32(-9)} {x:04} {y:x}"
}

async fn async_interp(x: i32) -> str {
    let mut p = std.arena.Pool.new<i64>()
    let id = p.insert(1)
    return "{x}:{id.index}:{id.generation}:{p.len}"
}

test "narrow integer and id interpolation" {
    let mut a: i32 = -3
    let mut b: u32 = 3000000001
    assert params(-1, 250, -300, 60000, -70000, 3500000000) == "-1 250 -300 60000 -70000 3500000000"
    assert mut_params(a, b) == "-3 3000000001"
    assert arena_fields() == "1:1:0:2:0:2:2"
    assert containers() == "-128 255 -32768 65535 -2147483648 4294967295 | -99 3000000000 | -10 4000000000 -7 3000000000 | -5 4000000000"
    assert exprs(7, 255) == "8 254 -9 0007 ff"
    assert await async_interp(-42) == "-42:0:1:1"
}

async fn main() {
    let mut a: i32 = -3
    let mut b: u32 = 3000000001
    println(params(-1, 250, -300, 60000, -70000, 3500000000))
    println(mut_params(a, b))
    println(arena_fields())
    println(containers())
    println(exprs(7, 255))
    println(await async_interp(-42))
}
"#,
    )
    .unwrap();

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));

    let expected = concat!(
        "-1 250 -300 60000 -70000 3500000000\n",
        "-3 3000000001\n",
        "1:1:0:2:0:2:2\n",
        "-128 255 -32768 65535 -2147483648 4294967295 | -99 3000000000 | -10 4000000000 -7 3000000000 | -5 4000000000\n",
        "8 254 -9 0007 ff\n",
        "-42:0:1:1\n",
    );
    // Strict `--release` with 0 Cranelift fallbacks: all 7 functions compile with LLVM.
    debug_and_release("narrow_int_interp", &source, 7, 7, &[], Some(expected));

    let _ = fs::remove_dir_all(&dir);
}
