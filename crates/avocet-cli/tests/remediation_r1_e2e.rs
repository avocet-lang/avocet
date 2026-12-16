use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn report(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "invalid AI-JSON ({e}):\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

/// `tests/ui/pass` fixtures that also serve parser, HIR or MIR suites, with the error the CLI
/// reports for them. Pinned so a previously runnable fixture cannot silently fall out of the
/// strict execution gate.
const CHECK_DIAGNOSTICS: [(&str, &str); 10] = [
    ("async_await_and_defer_user.avo", "E4017"),
    ("async_scope_dashboard.avo", "E4017"),
    ("bank_alias.avo", "E2041"),
    ("calls_fields_indices.avo", "E4001"),
    ("collections_and_optional_coalesce.avo", "E4017"),
    ("ebnf_full_coverage.avo", "E4017"),
    ("for_and_defer_control_flow.avo", "E4017"),
    ("let_mut_and_types.avo", "E4001"),
    ("mvs_disjoint_field_and_index.avo", "E4017"),
    ("newline_disambiguation.avo", "E4001"),
];

/// The number of `checked_ui_fixtures_execute_inline_tests_*` tests the fixtures are dealt to.
const UI_SHARDS: usize = 4;

fn ui_pass_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/ui/pass")
}

fn run_ui_fixture(command: &str, name: &str) -> Output {
    // This fixture deliberately exercises structural equality in the tree emitter.
    let strict = if name == "structural_eq_conditions.avo" {
        "0"
    } else {
        "1"
    };
    avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", strict)
        .args([command, "--error-format", "ai-json"])
        .arg(ui_pass_dir().join(name))
        .output()
        .unwrap()
}

#[test]
fn ui_fixtures_of_other_suites_keep_their_check_diagnostics() {
    for (name, expected) in CHECK_DIAGNOSTICS {
        assert!(ui_pass_dir().join(name).is_file(), "{name} is missing");
        let check = run_ui_fixture("check", name);
        let checked = report(&check);
        assert_eq!(check.status.code(), Some(1), "{name}: {checked}");
        assert!(
            checked["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| { d["severity"] == "error" && d["code"] == expected }),
            "{name}: {checked}"
        );
    }
}

#[test]
fn checked_ui_fixtures_execute_inline_tests_1_of_4() {
    assert_ui_shard_executes(0);
}

#[test]
fn checked_ui_fixtures_execute_inline_tests_2_of_4() {
    assert_ui_shard_executes(1);
}

#[test]
fn checked_ui_fixtures_execute_inline_tests_3_of_4() {
    assert_ui_shard_executes(2);
}

#[test]
fn checked_ui_fixtures_execute_inline_tests_4_of_4() {
    assert_ui_shard_executes(3);
}

/// Runs the inline tests of every `UI_SHARDS`th fixture, starting at `shard`. The shards together
/// cover the whole directory, so a new fixture needs no registration.
fn assert_ui_shard_executes(shard: usize) {
    let mut names: Vec<String> = fs::read_dir(ui_pass_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| {
            // These three require system headers or a Python installation. The FFI suites
            // exercise equivalent fixtures when those dependencies are available.
            name.ends_with(".avo")
                && !matches!(
                    name.as_str(),
                    "ffi_sqlite_pinning.avo" | "jit_ffi_libc.avo" | "jit_ffi_python.avo"
                )
                && !CHECK_DIAGNOSTICS.iter().any(|(pinned, _)| pinned == name)
        })
        .collect();
    names.sort();
    for name in names.iter().skip(shard).step_by(UI_SHARDS) {
        let check = run_ui_fixture("check", name);
        let checked = report(&check);
        assert!(check.status.success(), "{name}: {checked}");

        let test = run_ui_fixture("test", name);
        let tested = report(&test);
        if name == "bank_contract.avo" {
            assert_eq!(test.status.code(), Some(1), "{tested}");
            assert_eq!(tested["diagnostics"][0]["code"], "E3012", "{tested}");
        } else {
            assert!(test.status.success(), "{name}: {tested}");
        }
    }
}

#[test]
fn strict_check_diagnoses_heap_values_in_u64_tree_bodies() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/ui/pass/structural_eq_conditions.avo");
    let checked = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .args(["check", "--error-format", "ai-json"])
        .arg(source)
        .output()
        .unwrap();
    let report = report(&checked);
    assert_eq!(checked.status.code(), Some(1), "{report}");
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 4, "{report}");
    assert!(
        diagnostics.iter().all(|diagnostic| {
            diagnostic["code"] == "E4017"
                && diagnostic["spans"][0]["role"] == "primary"
                && diagnostic["message"]
                    == "Strict allocation auditing cannot track heap values in a body with u64 bindings."
                && diagnostic["patches"][0]["safe_auto_apply"] == false
                && diagnostic["patches"][0]["edits"].is_null()
        }),
        "{report}"
    );
}

#[test]
fn unsupported_map_iteration_has_source_scoped_review_guidance() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/ui/pass/for_and_defer_control_flow.avo");
    let checked = avocet()
        .args(["check", "--error-format", "ai-json"])
        .arg(source)
        .output()
        .unwrap();
    let report = report(&checked);
    assert_eq!(checked.status.code(), Some(1), "{report}");
    assert_eq!(report["summary"]["auto_fixable"], 0, "{report}");
    let diag = &report["diagnostics"][0];
    assert_eq!(diag["code"], "E4017", "{report}");
    assert!(
        diag["spans"][0]["snippet"]
            .as_str()
            .unwrap()
            .contains("for (label, weight) in weights"),
        "{report}"
    );
    let guidance = &diag["patches"][0];
    assert_eq!(guidance["safe_auto_apply"], false, "{report}");
    assert!(guidance["edits"].is_null(), "{report}");
    assert!(
        guidance["hint"].as_str().unwrap().contains("list of keys"),
        "{report}"
    );
}

#[test]
fn strict_check_reports_other_heap_bodies_selected_for_the_tree_emitter() {
    let dir = std::env::temp_dir().join(format!("avocet_strict_coverage_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("coverage.avo");
    fs::write(
        &file,
        "fn legacy(d: i64) -> i64 {\n    let value = \"number {d}\"\n    return value.len() / d\n}\n\nfn native(n: i64) -> str {\n    return \"number {n}\"\n}\n",
    )
    .unwrap();
    for (strict, count) in [("1", 1), ("0", 0)] {
        let checked = avocet()
            .env("AVOCET_STRICT_ALLOC_AUDIT", strict)
            .args(["check", "--error-format", "ai-json"])
            .arg(&file)
            .output()
            .unwrap();
        let report = report(&checked);
        assert!(checked.status.success(), "{report}");
        let diagnostics = report["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), count, "{report}");
        if let Some(diagnostic) = diagnostics.first() {
            assert_eq!(diagnostic["code"], "W4019", "{report}");
            assert_eq!(diagnostic["severity"], "warning", "{report}");
            assert_eq!(diagnostic["spans"][0]["line"], 1, "{report}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn methods_on_locals_named_like_builtin_callees_run_natively() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/ui/pass/locals_named_value_task_py.avo");
    let dir = std::env::temp_dir().join(format!("avocet_r1_names_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let executable = dir.join(format!("main{}", std::env::consts::EXE_SUFFIX));
    for flags in [&[][..], &["--release"][..]] {
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&executable)
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{flags:?}: {}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = Command::new(&executable).output().unwrap();
        assert!(run.status.success(), "{flags:?}: {run:?}");
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
            "     255 11111111 000000ff\n3\n3\n  42|2a\n3\n",
            "{flags:?}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn check_accepts_std_par_kernels_that_run_reduces() {
    let dir = std::env::temp_dir().join(format!("avocet_r1_par_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.avo");
    fs::write(
        &path,
        "pub fn main() {\n    let xs: [f32] = [1.0, 2.0]\n    let ys: [f32] = [3.0, 4.0]\n    let p = std.par.zip_map(xs, ys, |x, y| x * y)\n    let z: f32 = 0.0\n    println(\"{p.fold(z, |a, b| a + b)}\")\n    let q = std.par.map(xs, |x| x * 2.0)\n    println(q.len)\n}\n",
    )
    .unwrap();
    let check = avocet().arg("check").arg(&path).output().unwrap();
    assert!(check.status.success(), "{check:?}");
    let run = avocet().arg("run").arg(&path).output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
        "11\n2\n"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn native_executables_report_zero_divisors() {
    assert_native_traps(
        "E3020",
        &[
            "let x = 10 / zero()\n    print(x)",
            "let x = 10 % zero()\n    print(x)",
            "let mut x = 10\n    x /= zero()\n    print(x)",
        ],
    );
}

#[test]
fn native_executables_report_invalid_structs() {
    assert_native_traps(
        "E3014",
        &[
            "let x = Gauge { level: -1 }\n    print(x.level)",
            "let mut x = Gauge { level: 1 }\n    x.level = -1",
            "let x = Gauge { level: 1 }\n    let y = update(x)\n    print(y.level)",
        ],
    );
}

fn assert_native_traps(code: &str, bodies: &[&str]) {
    let dir = std::env::temp_dir().join(format!("avocet_r1_aot_{code}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.avo");
    let executable = dir.join(if cfg!(windows) { "main.exe" } else { "main" });

    for body in bodies {
        fs::write(
            &path,
            format!("fn zero() -> i64 {{ return 0 }}\nstruct Gauge {{\n    pub level: i64\n    invariant level >= 0\n}}\nfn update(g: Gauge) -> Gauge {{ return Gauge {{ level: g.level - 2 }} }}\npub fn main() {{\n    {body}\n}}\n"),
        ).unwrap();
        for flags in [&[][..], &["--release"][..]] {
            let build = avocet()
                .arg("build")
                .args(flags)
                .arg("-o")
                .arg(&executable)
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                build.status.success(),
                "build {body}: {}",
                String::from_utf8_lossy(&build.stderr)
            );
            let run = Command::new(&executable).output().unwrap();
            let stderr = String::from_utf8_lossy(&run.stderr);
            assert_eq!(run.status.code(), Some(101), "{body}: {stderr}");
            assert!(stderr.contains(code), "{body}: {stderr}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
