//! Mutable value semantics on every execution path: the JIT (native Perceus CFG bodies and the
//! tree translator), the debug AOT executable, the `--release` executable and WebAssembly. An
//! in-place update reaches only the binding it names, however the value was shared, and a
//! record that stores itself holds its old value (no pointer cycle).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives under <root>/crates/avocet-cli")
        .to_path_buf()
}

fn temp_path(name: &str, ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!("avocet_mvs_{name}_{}{ext}", std::process::id()))
}

/// What `main` of `tests/ui/pass/mvs_value_independence.avo` prints, one value per line.
const EXPECTED: [&str; 16] = [
    "12", "az", "19", "15", "15", "19", "17", "23", "1101", "1251", "1497", "10099", "18", "2103",
    "212", "3",
];

fn output_lines(output: &std::process::Output) -> Vec<String> {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|l| l.trim().to_string())
        .collect()
}

#[test]
fn updates_reach_only_the_binding_they_name_on_every_native_path() {
    let avocet = env!("CARGO_BIN_EXE_avocet");
    let fixture = workspace_root().join("tests/ui/pass/mvs_value_independence.avo");

    // Every body is native, so the strict audit sees each heap value released (MEM-8-1).
    let tests = Command::new(avocet)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&fixture)
        .output()
        .unwrap();
    let report = output_lines(&tests).join("\n");
    assert!(report.contains("2 passed; 0 failed"), "{report}");

    let jit = Command::new(avocet)
        .arg("run")
        .arg(&fixture)
        .output()
        .unwrap();
    assert_eq!(output_lines(&jit), EXPECTED);

    let exe = temp_path("independence", std::env::consts::EXE_SUFFIX);
    for flags in [&[][..], &["--release"][..]] {
        let build = Command::new(avocet)
            .arg("build")
            .args(flags)
            .arg(&fixture)
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{flags:?}: {}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = Command::new(&exe).output().unwrap();
        fs::remove_file(&exe).unwrap();
        assert_eq!(output_lines(&run), EXPECTED, "{flags:?}");
    }
}

#[test]
fn release_llvm_ir_copies_shared_values_through_the_runtime() {
    let avocet = env!("CARGO_BIN_EXE_avocet");
    let fixture = workspace_root().join("tests/ui/pass/mvs_value_independence.avo");
    let exe = temp_path("release_ir", std::env::consts::EXE_SUFFIX);
    let ll = temp_path("release_ir", ".ll");
    let build = Command::new(avocet)
        .args(["build", "--release"])
        .arg(&fixture)
        .arg("-o")
        .arg(&exe)
        .arg("--emit-llvm-ir")
        .arg(&ll)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let ir = fs::read_to_string(&ll).unwrap();
    assert!(ir.contains("call ptr @avocet_cow_list("), "{ir}");
    // Cranelift compiles the record functions of a Release build (Week 93); the analysis IR
    // of a Debug build covers them.
    let debug = Command::new(avocet)
        .arg("build")
        .arg(&fixture)
        .arg("-o")
        .arg(&exe)
        .arg("--emit-llvm-ir")
        .arg(&ll)
        .output()
        .unwrap();
    assert!(
        debug.status.success(),
        "{}",
        String::from_utf8_lossy(&debug.stderr)
    );
    let ir = fs::read_to_string(&ll).unwrap();
    let _ = fs::remove_file(&exe);
    let _ = fs::remove_file(&ll);
    assert!(
        ir.contains("declare ptr @avocet_cow_record(ptr, i64, i64)"),
        "{ir}"
    );
    assert!(ir.contains("call ptr @avocet_cow_record("), "{ir}");
    assert!(ir.contains("call ptr @avocet_cow_list("), "{ir}");
}

/// Builds `fixture` for WebAssembly and prints `expression` over its exports `e` with Node.js.
/// `None` without Node.js, which CI must have.
fn node_output(name: &str, fixture: &str, expression: &str) -> Option<Vec<String>> {
    let wasm = temp_path(name, ".wasm");
    let build = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&wasm)
        .arg(workspace_root().join(fixture))
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let node_ok = Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    assert!(
        node_ok || std::env::var("CI").is_err(),
        "node.js runtime expected for WASM host verification"
    );
    let lines = node_ok.then(|| {
        let script = format!(
            "import fs from 'node:fs';
             // Exports are called without `main`, so the WASI imports only have to exist.
             const wasi_snapshot_preview1 = new Proxy({{}}, {{ get: () => () => 0 }});
             const {{ instance }} = await WebAssembly.instantiate(
                 fs.readFileSync(process.argv[1]), {{ wasi_snapshot_preview1 }});
             const e = instance.exports;
             console.log({expression});"
        );
        let run = Command::new("node")
            .args(["--input-type=module", "-e", &script])
            .arg(&wasm)
            .output()
            .unwrap();
        output_lines(&run)
    });
    for ext in ["wasm", "wit", "component.wasm"] {
        let _ = fs::remove_file(wasm.with_extension(ext));
    }
    lines
}

#[test]
fn webassembly_copies_a_shared_record_before_updating_it() {
    let lines = node_output(
        "cow",
        "tests/wasm/mvs_cow.avo",
        "`${e.shared_update(7n)} ${e.unique_update(7n)}`",
    );
    // `a` keeps x = 7 while its copy `b` takes x = 10; the unique record changes in place.
    if let Some(lines) = lines {
        assert_eq!(lines, ["710 82"]);
    }
}

#[test]
fn push_changes_only_the_list_it_names_natively_and_in_webassembly() {
    let fixture = "tests/wasm/list_push_cow.avo";
    let native = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(workspace_root().join(fixture))
        .output()
        .unwrap();
    let report = output_lines(&native).join("\n");
    assert!(report.contains("1 passed; 0 failed"), "{report}");

    // The values the native test asserts.
    let expected = [
        ("scalar_list", 102),
        ("spare_capacity", 203),
        ("string_list", 103),
        ("narrow_list", 304),
        ("record_field", 102),
        ("list_moved_into_a_record", 102),
        ("nested_record_field", 102),
        ("tuple_element", 102),
        ("borrowed_parameter", 102),
        ("mutable_parameter", 102),
        ("loop_growth", 109),
    ];
    let calls: Vec<String> = expected
        .iter()
        .map(|(name, _)| format!("`{name} ${{e.{name}()}}`"))
        .collect();
    let lines = node_output(
        "push",
        fixture,
        &format!("[{}].join('\\n')", calls.join(", ")),
    );
    if let Some(lines) = lines {
        let expected: Vec<String> = expected
            .iter()
            .map(|(name, value)| format!("{name} {value}"))
            .collect();
        assert_eq!(lines, expected);
    }
}

#[test]
fn copies_made_by_shared_container_updates_are_released() {
    let avocet = env!("CARGO_BIN_EXE_avocet");
    let fixture = workspace_root().join("tests/ui/pass/shared_container_updates_release.avo");
    let tests = Command::new(avocet)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&fixture)
        .output()
        .unwrap();
    let report = output_lines(&tests).join("\n");
    assert!(report.contains("5 passed; 0 failed"), "{report}");

    for flags in [&["run"][..], &["run", "--release"][..]] {
        let run = Command::new(avocet)
            .args(flags)
            .arg(&fixture)
            .output()
            .unwrap();
        assert_eq!(output_lines(&run), ["112 2"], "{flags:?}");
    }
}

fn verify_shadowed_fixture(fixture: &str, expected: &[&str]) {
    let avocet = env!("CARGO_BIN_EXE_avocet");
    let tests = Command::new(avocet)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(workspace_root().join(fixture))
        .output()
        .unwrap();
    let report = output_lines(&tests).join("\n");
    assert!(report.contains("1 passed; 0 failed"), "{report}");

    // Executables, because a receiver released twice crashed only there.
    for flags in [&["run"][..], &["run", "--release"][..]] {
        let run = Command::new(avocet)
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .args(flags)
            .arg(workspace_root().join(fixture))
            .output()
            .unwrap();
        assert_eq!(output_lines(&run), expected, "{flags:?} {fixture}");
    }
}

#[test]
fn a_shadowed_binding_is_updated_on_its_own() {
    let values = "tests/wasm/shadowed_bindings.avo";
    verify_shadowed_fixture(values, &["232 124 151 36", "1224 124 4"]);
    let lines = node_output(
        "shadowed",
        values,
        "`${e.record_field()} ${e.same_block()} ${e.nested_loops()} ${e.early_return()} \
          ${e.index_name()} ${e.another_type()} ${e.contract_parameter()}`",
    );
    if let Some(lines) = lines {
        assert_eq!(lines, ["232 124 151 36 1224 124 4"]);
    }
}

#[test]
fn a_shadowed_binding_is_released_on_its_own() {
    verify_shadowed_fixture(
        "tests/ui/pass/shadowed_bindings_release.avo",
        &["inner 3", "outer 2", "3", "213"],
    );
}

#[test]
fn borrowed_call_args_and_loop_slot_reuse_stay_sound_across_backends() {
    let fixture = "tests/ui/pass/escape_borrowed_call_args.avo";
    // rect_sum = (1+2)+(10+20)+(5+6)+(7+8)+(9+10) + (100+200)+(101+201)+(102+202)+(103+203)
    //          = 3 + 30 + 11 + 15 + 19 + 300 + 302 + 304 + 306 = 1290
    // list_sum = 11 + 22 + 33 = 66
    // loop_val = 614, method_val = 231, ret_val = 72
    verify_shadowed_fixture(fixture, &["2 1290 66", "614 231 72"]);
    if let Some(lines) = node_output(
        "escape_soundness",
        fixture,
        "`${e.verify_escape_soundness()}`",
    ) {
        // 2*1_000_000 + 1290*1000 + 66 + 614 + 231 + 72 = 3_290_983
        assert_eq!(lines, ["3290983"]);
    }
}

/// 64 words is the most that the copy with a word mask covers. `--release` rejects a function
/// that LLVM cannot lower, so a passing run also shows that no wider record is left out.
#[test]
fn records_and_tuples_of_more_than_64_words_are_copied_on_every_backend() {
    let fixture = "tests/ui/pass/wide_record_cow.avo";
    let expected = [
        "1307",
        "1347",
        "1307",
        "7222321112",
        "2111272223",
        "72223",
        "112277",
    ];
    verify_shadowed_fixture(fixture, &expected);
    if let Some(lines) = node_output(
        "wide_record",
        fixture,
        "[e.mask64_update(), e.first65_update(), e.last65_update(), \
          e.mixed_copy_dropped_first(5n), e.mixed_original_dropped_first(5n), \
          e.unique_update(5n), e.tuple_update(5n)].join('\\n')",
    ) {
        assert_eq!(lines, expected);
    }
}
