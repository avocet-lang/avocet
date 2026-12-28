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
const CHECK_DIAGNOSTICS: [(&str, &str); 4] = [
    ("bank_alias.avo", "E2041"),
    ("calls_fields_indices.avo", "E4001"),
    ("let_mut_and_types.avo", "E4001"),
    ("newline_disambiguation.avo", "E4001"),
];

/// The number of `checked_ui_fixtures_execute_inline_tests_*` tests the fixtures are dealt to.
const UI_SHARDS: usize = 8;

fn ui_pass_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/ui/pass")
}

fn run_ui_fixture(command: &str, name: &str) -> Output {
    avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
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
fn checked_ui_fixtures_execute_inline_tests_1_of_4_second_half() {
    assert_ui_shard_executes(4);
}

#[test]
fn checked_ui_fixtures_execute_inline_tests_2_of_4() {
    assert_ui_shard_executes(1);
}

#[test]
fn checked_ui_fixtures_execute_inline_tests_2_of_4_second_half() {
    assert_ui_shard_executes(5);
}

#[test]
fn checked_ui_fixtures_execute_inline_tests_3_of_4() {
    assert_ui_shard_executes(2);
}

#[test]
fn checked_ui_fixtures_execute_inline_tests_3_of_4_second_half() {
    assert_ui_shard_executes(6);
}

#[test]
fn checked_ui_fixtures_execute_inline_tests_4_of_4() {
    assert_ui_shard_executes(3);
}

#[test]
fn checked_ui_fixtures_execute_inline_tests_4_of_4_second_half() {
    assert_ui_shard_executes(7);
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
        for diagnostic in checked["diagnostics"].as_array().unwrap() {
            assert!(
                !matches!(diagnostic["code"].as_str(), Some("E4017" | "W4019")),
                "{name}: {diagnostic}"
            );
        }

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
fn structural_comparisons_with_u64_bindings_pass_strict_audit() {
    for command in ["check", "test"] {
        let output = run_ui_fixture(command, "structural_eq_conditions.avo");
        let report = report(&output);
        assert!(output.status.success(), "{report}");
        assert_eq!(report["diagnostics"], serde_json::json!([]), "{report}");
    }

    let root = std::env::temp_dir().join(format!("avocet_structural_eq_{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let executable = root.join(if cfg!(windows) { "eq.exe" } else { "eq" });
    let source = ui_pass_dir().join("structural_eq_conditions.avo");
    for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let build = avocet()
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&executable)
            .arg(&source)
            .output()
            .unwrap();
        assert!(build.status.success(), "{profile}: {}", report(&build));
        let run = Command::new(&executable).output().unwrap();
        assert!(run.status.success(), "{profile}: {run:?}");
        assert_eq!(String::from_utf8_lossy(&run.stdout), "structural-eq-ok");
    }
    fs::remove_dir_all(root).ok();
}

#[test]
fn u64_arguments_returns_and_heap_values_share_the_ownership_path() {
    let dir = std::env::temp_dir().join(format!("avocet_u64_ownership_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("ownership.avo");
    fs::write(
        &source,
        r#"
const MAX: u64 = 0xffff_ffff_ffff_ffff

fn choose(n: u64, early: bool) -> u64 {
    let message = "value {n}"
    let values: [u64] = [MAX, n]
    if early and message.len() > 0 {
        return values[0]
    }
    let mut result = values[1]
    result += 1
    return result
}

test "unsigned values survive both exits under the allocation audit" {
    assert choose(10, true) == MAX
    assert choose(10, false) == 11
    assert choose(MAX - 1, false) == MAX
    let values: [u64] = [MAX, 1]
    let sorted = values.sorted()
    assert sorted[0] == 1
    assert sorted[1] == MAX
}

pub fn main() {
    println(choose(10, true))
    println(choose(10, false))
}
"#,
    )
    .unwrap();
    for command in ["check", "test"] {
        let output = avocet()
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .args([command, "--error-format", "ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        let report = report(&output);
        assert!(output.status.success(), "{report}");
        assert_eq!(report["diagnostics"], serde_json::json!([]), "{report}");
    }
    for flags in [&[][..], &["--release"][..]] {
        let output = avocet()
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .arg("run")
            .args(flags)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout)
            .unwrap()
            .replace("\r\n", "\n");
        assert_eq!(stdout, "18446744073709551615\n11\n");
    }
    fs::remove_dir_all(dir).unwrap();
}

/// Runs `fixture` with `run` under the strict audit and as Debug and Release executables, and
/// asserts each prints `expected`.
fn assert_fixture_output_in_every_backend(fixture: &str, expected: &str) {
    let source = ui_pass_dir().join(fixture);
    let stdout = |output: &Output| String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    let run = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(stdout(&run), expected, "run");
    let dir = std::env::temp_dir().join(format!(
        "avocet_cor5_{}_{}",
        fixture.trim_end_matches(".avo"),
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let executable = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
    for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&executable)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{profile}: {}",
            String::from_utf8_lossy(&build.stderr)
        );
        let output = Command::new(&executable).output().unwrap();
        assert!(
            output.status.success(),
            "{profile}: status={:?}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(stdout(&output), expected, "{profile}");
    }
    fs::remove_dir_all(dir).unwrap();
}

/// COR-5: literal patterns of every integer width and of floats lower to explicit CFG tests,
/// which the native path compiles; they no longer depend on the removed tree emitter.
#[test]
fn literal_patterns_of_every_width_run_natively() {
    assert_fixture_output_in_every_backend(
        "literal_patterns_all_widths.avo",
        "a-min b-min c-min d-zero e-max f-max\na-max b-max c-max d-max e f-five\nminus one\nunknown\nzero\nseven\nsecond\nthree\nnegative\none and a half\n",
    );
}

/// COR-5: optionals and `Result`s nested in each other, in record fields, tuple elements,
/// list elements and enum payloads, generic enum payloads such as `[Msg]`, and copies of
/// small records run natively under the strict audit.
#[test]
fn nested_tagged_values_run_natively() {
    assert_fixture_output_in_every_backend(
        "nested_tagged_values.avo",
        "text 2\nnone\nresize 2x4\nsome none\nnegative\nok 6\nno number\n2\n3 true 0.5 unset one 2 2 2 2 2 2 2\ntrue\n",
    );
}

#[test]
fn heap_bodies_can_divide_by_a_runtime_value_under_strict_audit() {
    let dir = std::env::temp_dir().join(format!("avocet_strict_coverage_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("coverage.avo");
    fs::write(
        &file,
        "fn divide(d: i64) -> i64 {\n    let value = \"number {d}\"\n    return value.len() / d\n}\n\ntest \"division releases the string\" {\n    assert divide(2) == 4\n}\n",
    )
    .unwrap();
    for command in ["check", "test"] {
        let output = avocet()
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .args([command, "--error-format", "ai-json"])
            .arg(&file)
            .output()
            .unwrap();
        let report = report(&output);
        assert!(output.status.success(), "{report}");
        assert_eq!(report["diagnostics"], serde_json::json!([]), "{report}");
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

macro_rules! native_trap_tests {
    ($($name:ident: $code:literal, $body:literal;)*) => {$(
        #[test]
        fn $name() {
            assert_native_trap(stringify!($name), $code, $body);
        }
    )*};
}

native_trap_tests! {
    native_executables_report_zero_divisors_in_division:
        "E3020", "let x = 10 / zero()\n    print(x)";
    native_executables_report_zero_divisors_in_remainder:
        "E3020", "let x = 10 % zero()\n    print(x)";
    native_executables_report_zero_divisors_in_compound_division:
        "E3020", "let mut x = 10\n    x /= zero()\n    print(x)";
    native_executables_report_invalid_struct_literals:
        "E3014", "let x = Gauge { level: -1 }\n    print(x.level)";
    native_executables_report_invalid_struct_field_writes:
        "E3014", "let mut x = Gauge { level: 1 }\n    x.level = -1";
    native_executables_report_invalid_struct_results:
        "E3014", "let x = Gauge { level: 1 }\n    let y = update(x)\n    print(y.level)";
}

/// An invariant over `name.len` reads the field, not the local of the function that builds the
/// record: LLVM Release once checked the first parameter and trapped on a valid record.
#[test]
fn native_executables_read_the_field_in_an_invariant_length() {
    let dir = std::env::temp_dir().join(format!("avocet_invariant_len_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.avo");
    let executable = dir.join(format!("main{}", std::env::consts::EXE_SUFFIX));
    fs::write(
        &path,
        r#"struct User {
    age: i64
    name: str
    invariant name.len > 0
}

fn make(name: str, other: str) -> User { return User { age: other.len, name: name } }

pub fn main() {
    println(make("bob", "").name)
    println(make("", "x").age)
}
"#,
    )
    .unwrap();
    for flags in [&[][..], &["--release"][..]] {
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&executable)
            .arg(&path)
            .output()
            .unwrap();
        assert!(build.status.success(), "{flags:?}: {build:?}");
        let run = Command::new(&executable).output().unwrap();
        assert_eq!(run.status.code(), Some(101), "{flags:?}: {run:?}");
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim_end(),
            "bob",
            "{flags:?}: {run:?}"
        );
        assert!(
            String::from_utf8_lossy(&run.stderr).contains("E3014"),
            "{flags:?}: {run:?}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

/// Debug and Release executables of a `main` with `body` stop with `code`.
fn assert_native_trap(name: &str, code: &str, body: &str) {
    let dir = std::env::temp_dir().join(format!("avocet_r1_aot_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.avo");
    let executable = dir.join(if cfg!(windows) { "main.exe" } else { "main" });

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
    fs::remove_dir_all(dir).unwrap();
}
