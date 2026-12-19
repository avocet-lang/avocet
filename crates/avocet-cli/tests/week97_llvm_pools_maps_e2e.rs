//! Week 97 (LLVM-1/2 carry-over): `std.arena` pools and `Id<T>` handles, maps and nested
//! lists compile with LLVM and print what Debug prints.
//!
//! - `tests/ui/pass/remediation_r2_arena.avo` builds every function with LLVM.
//! - `tests/llvm_values/id_boundary.avo` passes `Id<T>` and `Id<T>?` between LLVM and the
//!   functions Cranelift keeps (`str.split`), so each host checks Cranelift's `i128` ABI.
//! - `tests/llvm_values/maps_nested.avo` builds every function with LLVM.
//! - `tests/llvm_values/fbip_receiver_reuse.avo` keeps a removed pool value alive past FBIP.
//! - W6 sort_by coverage checks LLVM list slicing, stable duplicate ordering, empty and sorted
//!   inputs, and that sorting leaves its source list unchanged.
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
fn map_lookup_preserves_owned_values_and_scalar_bits() {
    let source = repo().join("tests/llvm_values/map_reads.avo");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    debug_and_release(
        "map_reads",
        &source,
        2,
        2,
        &[],
        Some("0\n123\ntrue\n3.25\n1.5\n3\nab\n9\nword 5\n"),
    );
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
            assert!(ir.contains("call i64 @avocet_map_get("), "{name}");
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

/// The functions of the runnable `tests/ui/pass` programs that Release leaves to Cranelift
/// after Week 97, with the reason the build reports; every other function of those programs
/// compiles with LLVM. `llvm` 0 means no function has an LLVM lowering, so the whole build
/// falls back.
const UI_PASS_FALLBACKS: &[(&str, usize, usize, &[&str])] = &[
    (
        "locals_named_value_task_py",
        6,
        2,
        &[
            "'formatting' (operation 'value.__fmt')",
            "'searching' (operation 'value.__find')",
            "'reversing' (operation 'value.__reversed')",
            "'task_named' (operation 'task.__fmt')",
        ],
    ),
    // Streaming character loops keep both vowels and reverse in LLVM.
    ("remediation_r2_checked", 6, 6, &[]),
    (
        "remediation_r2_collections",
        5,
        2,
        &[
            "'summary' (operation 'line.split')",
            "'cheapest' (operation 'items.__slice')",
            "'parsed' (operation 'text.lines')",
        ],
    ),
    (
        "remediation_r2_sys",
        4,
        1,
        &[
            "'route' (operation 'std.path.join')",
            "'budget' (operation 'std.time.ms')",
            "'main' (operation 'std.fs.temp_dir')",
        ],
    ),
    (
        "remediation_r4_async_poll",
        3,
        0,
        &[
            "'delayed' (async function)",
            "'combined' (async function)",
            "'main' (async function)",
        ],
    ),
    (
        "remediation_r4_threads",
        7,
        3,
        &[
            "'share' (async function)",
            "'$spawn$4' (async function)",
            "'$spawn$5' (async function)",
            "'$scope$6' (async function)",
        ],
    ),
    (
        "std_env_io",
        3,
        0,
        &[
            "'program_name' (operation 'std.env.args')",
            "'report' (operation 'std.io.eprint')",
            "'main' (operation 'std.env.args')",
        ],
    ),
    (
        "std_fs_no_replace",
        3,
        1,
        &[
            "'status' (operation 'e.split')",
            "'run' (operation 'std.fs.temp_dir')",
        ],
    ),
];

#[test]
fn remaining_ui_pass_fallbacks_are_pinned_with_their_reasons() {
    let dir = scratch("fallbacks");
    for &(name, fns, llvm, leaves) in UI_PASS_FALLBACKS {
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
            continue;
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
    }
    let _ = fs::remove_dir_all(&dir);
}
