//! Week 52 (remediation R3-2): modules and test isolation.
//!
//! - LANG-5: a single-file build resolves `use a.b` to the sibling file `a/b.avo`.
//! - LANG-16: records, enums, constants and methods of another module or package compile.
//! - LANG-10: a test that does not compile fails alone; the other tests still run.
//! - TOOL-3: `Avocet.lock` records a path dependency relative to the workspace root.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn modules_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/ui/modules")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_r3m_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Builds the program `args` select (a file, or `--manifest-path`) in Debug and in Release
/// and runs both executables.
fn run_native(args: &[&std::ffi::OsStr], dir: &Path) -> Vec<(&'static str, Output)> {
    let executable = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
    let mut runs = Vec::new();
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
        runs.push((profile, Command::new(&executable).output().unwrap()));
    }
    runs
}

#[test]
fn main_ok_checks_and_tests_with_its_sibling_module() {
    let main_ok = modules_dir().join("main_ok.avo");
    let check = avocet().arg("check").arg(&main_ok).output().unwrap();
    assert!(check.status.success(), "{}", text(&check));
    let test = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&main_ok)
        .output()
        .unwrap();
    assert!(test.status.success(), "{}", text(&test));
    assert!(
        text(&test).contains("1 passed; 0 failed"),
        "{}",
        text(&test)
    );
}

#[test]
fn sibling_modules_run_the_same_in_debug_and_release() {
    let app = modules_dir().join("app.avo");
    let dir = scratch("siblings");
    for (profile, run) in run_native(&[app.as_os_str()], &dir) {
        assert!(run.status.success(), "{profile}: {}", text(&run));
        let stdout = String::from_utf8_lossy(&run.stdout);
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(
            lines,
            [
                "xs n=3 total=12 mean=4",
                "trend 7 -7 0",
                "scaled 90 direct 12",
                "kelvin 273.15 width 8",
            ],
            "{profile}"
        );
    }
    let test = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&app)
        .output()
        .unwrap();
    assert!(test.status.success(), "{}", text(&test));
    assert!(
        text(&test).contains("3 passed; 0 failed"),
        "{}",
        text(&test)
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sibling_module_calls_preserve_float_literal_width() {
    let dir = scratch("float_width");
    let entry = dir.join("main.avo");
    fs::write(
        dir.join("sample.avo"),
        r#"pub struct Sample {
    pub value: f32
}

pub fn make(value: f32) -> Sample {
    return Sample { value: value }
}

pub fn wide(value: f64) -> f64 {
    return value
}
"#,
    )
    .unwrap();
    let source = r#"use sample

pub fn main() -> i32 {
    let result = sample.make(1.0000000596046448)
    let wide = sample.wide(1.0000000596046448)
    if result.value == 1.0000001192092896 and wide == 1.0000000596046448 {
        return 0
    }
    return 1
}
"#;
    fs::write(&entry, source).unwrap();
    for (profile, run) in run_native(&[entry.as_os_str()], &dir) {
        assert!(run.status.success(), "{profile}: {}", text(&run));
    }

    fs::write(
        &entry,
        source.replace(
            "sample.make(1.0000000596046448)",
            "sample.make(f64(1.0000000596046448))",
        ),
    )
    .unwrap();
    let rejected = avocet()
        .args(["run", "--error-format", "ai-json"])
        .arg(&entry)
        .output()
        .unwrap();
    assert_eq!(rejected.status.code(), Some(1), "{}", text(&rejected));
    let report: serde_json::Value = serde_json::from_slice(&rejected.stdout).unwrap();
    let diag = &report["diagnostics"][0];
    assert_eq!(diag["code"], "E4001", "{report}");
    assert_eq!(diag["spans"][0]["line"], 4, "{report}");
    assert_eq!(diag["spans"][0]["col_start"], 30, "{report}");
    fs::remove_dir_all(dir).unwrap();
}

/// A struct variant of another module's enum, built directly in a module that declares an
/// enum of its own, keeps its fields. Cranelift once looked the variant's fields up by the
/// other module's enum id, which named the local enum, and stored none of them.
#[test]
fn imported_struct_variants_keep_their_fields_next_to_local_enums() {
    let entry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/enum/main.avo");
    let expected = "Direct construction: 2 stops\nConstruction in shape module: 2 stops\n";
    let run = avocet().arg("run").arg(&entry).output().unwrap();
    assert!(run.status.success(), "run: {}", text(&run));
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
        expected,
        "run: {}",
        text(&run)
    );
    let dir = scratch("enum_variant_fields");
    for (profile, out) in run_native(&[entry.as_os_str()], &dir) {
        assert!(out.status.success(), "{profile}: {}", text(&out));
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
            expected,
            "{profile}: {}",
            text(&out)
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_use_without_a_module_file_is_e4002() {
    let dir = scratch("missing");
    let source = dir.join("main.avo");
    fs::write(
        &source,
        "use helpers.math as m\n\npub fn main() {\n    println(\"{m.double(2)}\")\n}\n",
    )
    .unwrap();
    let check = avocet()
        .args(["check", "--error-format", "ai-json"])
        .arg(&source)
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(report["diagnostics"][0]["code"], "E4002", "{report}");
    let message = report["diagnostics"][0]["message"].as_str().unwrap();
    assert!(message.contains("'helpers/math.avo'"), "{message}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn standard_library_imports_must_name_existing_modules() {
    let dir = scratch("stdlib_imports");
    let source = dir.join("main.avo");
    let manifest = dir.join("Avocet.toml");
    fs::write(
        &manifest,
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"main.avo\"\n",
    )
    .unwrap();
    for (import, succeeds) in [
        ("std.fs as fs", true),
        ("std.env", true),
        ("std.regex as rx", false),
    ] {
        fs::write(&source, format!("use {import}\npub fn main() {{}}\n")).unwrap();
        for args in [
            vec![source.as_os_str()],
            vec!["--manifest-path".as_ref(), manifest.as_os_str()],
        ] {
            let check = avocet()
                .args(["check", "--error-format", "ai-json"])
                .args(args)
                .output()
                .unwrap();
            assert_eq!(check.status.success(), succeeds, "{}", text(&check));
            let report: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
            if !succeeds {
                assert_eq!(report["diagnostics"][0]["code"], "E4002", "{report}");
                assert!(
                    report["diagnostics"][0]["message"]
                        .as_str()
                        .unwrap()
                        .contains("std.regex")
                );
            }
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn records_of_a_dependency_package_compile_and_the_lock_is_relative() {
    let dir = scratch("packages");
    for args in [&["init", "app"][..], &["init", "--lib", "shared"][..]] {
        let init = avocet()
            .arg("pkg")
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(init.status.success(), "{}", text(&init));
    }
    fs::write(
        dir.join("shared/src/lib.avo"),
        "pub struct Acc {\n    pub hits: i64\n    pub name: str\n}\n\nimpl Acc {\n    pub fn bumped(self) -> i64 {\n        return self.hits + 1\n    }\n}\n\npub fn make(n: i64) -> Acc {\n    return Acc { hits: n, name: \"acc\" }\n}\n",
    )
    .unwrap();
    fs::write(
        dir.join("app/src/main.avo"),
        "use shared\n\nfn total(a: shared.Acc) -> i64 {\n    return a.hits + a.bumped()\n}\n\npub fn main() {\n    let a = shared.make(20)\n    let b = shared.Acc { hits: 1, name: \"b\" }\n    let t = total(a)\n    println(\"{t} {b.hits} {b.name}\")\n}\n\ntest \"fields across packages\" {\n    let a = shared.make(2)\n    assert total(a) == 5\n}\n",
    )
    .unwrap();
    let add = avocet()
        .args(["pkg", "add", "shared", "--path", "../shared"])
        .current_dir(dir.join("app"))
        .output()
        .unwrap();
    assert!(add.status.success(), "{}", text(&add));

    let manifest = dir.join("app/Avocet.toml");
    let args = [
        std::ffi::OsStr::new("--manifest-path"),
        manifest.as_os_str(),
    ];
    for (profile, run) in run_native(&args, &dir) {
        assert!(run.status.success(), "{profile}: {}", text(&run));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            "41 1 b",
            "{profile}"
        );
    }
    let test = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg("--manifest-path")
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(test.status.success(), "{}", text(&test));

    let lock = fs::read_to_string(dir.join("app/Avocet.lock")).unwrap();
    assert!(lock.contains("source = \"path:../shared\""), "{lock}");
    assert!(
        !lock.contains(&*dir.to_string_lossy().replace('\\', "/")),
        "{lock}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_test_that_does_not_compile_fails_alone() {
    let dir = scratch("isolation");
    let source = dir.join("iso.avo");
    fs::write(
        &source,
        r#"fn double(n: i64) -> i64 {
    return n * 2
}

test "first works" {
    assert double(2) == 4
}

test "captures a mutable binding" {
    let mut base = 1
    let f = |x: i64| x + base
    assert f(1) == 2
}

test "type error" {
    let s: str = 5
    assert s == "5"
}

test "last works" {
    assert double(5) == 10
}
"#,
    )
    .unwrap();

    let human = avocet().arg("test").arg(&source).output().unwrap();
    let out = text(&human);
    assert_eq!(human.status.code(), Some(1), "{out}");
    assert!(out.contains("test \"first works\" ... ok"), "{out}");
    assert!(out.contains("test \"last works\" ... ok"), "{out}");
    assert!(
        out.contains("test \"captures a mutable binding\" ... FAILED"),
        "{out}"
    );
    assert!(out.contains("test \"type error\" ... FAILED"), "{out}");
    assert!(out.contains("2 passed; 2 failed"), "{out}");

    let json = avocet()
        .args(["test", "--error-format", "ai-json"])
        .arg(&source)
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    let codes: Vec<&str> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["code"].as_str())
        .collect();
    assert!(
        codes.contains(&"E4017") && codes.contains(&"E4001"),
        "{report}"
    );

    // `--filter` leaves the broken tests out entirely.
    let filtered = avocet()
        .args(["test", "--filter", "works"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(filtered.status.success(), "{}", text(&filtered));

    // An error outside every test still stops the run.
    fs::write(
        &source,
        "fn broken() -> i64 {\n    let s: str = 1\n    return 0\n}\n\ntest \"ok\" {\n    assert 1 == 1\n}\n",
    )
    .unwrap();
    let stopped = avocet().arg("test").arg(&source).output().unwrap();
    assert_eq!(stopped.status.code(), Some(1), "{}", text(&stopped));
    assert!(
        !text(&stopped).contains("test \"ok\""),
        "{}",
        text(&stopped)
    );
    fs::remove_dir_all(dir).unwrap();
}
