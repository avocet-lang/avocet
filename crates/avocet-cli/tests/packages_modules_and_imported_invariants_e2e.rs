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
const PROFILES: [(&str, &[&str]); 2] = [("debug", &[]), ("release", &["--release"])];

fn run_native(args: &[&std::ffi::OsStr], dir: &Path) -> Vec<(&'static str, Output)> {
    PROFILES
        .map(|(profile, flags)| (profile, run_profile(args, dir, flags)))
        .into()
}

/// Builds `args` with `flags` and runs the executable.
fn run_profile(args: &[&std::ffi::OsStr], dir: &Path, flags: &[&str]) -> Output {
    let executable = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
    let build = avocet()
        .arg("build")
        .args(flags)
        .arg("-o")
        .arg(&executable)
        .args(args)
        .output()
        .unwrap();
    assert!(build.status.success(), "{flags:?} build: {}", text(&build));
    Command::new(&executable).output().unwrap()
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

/// `abs`, `sqrt`, `min` and `max` keep their receiver in the callee; a generic function called
/// there must be instantiated too.
#[test]
fn imported_generic_calls_compile_as_receivers_of_float_methods() {
    let dir = scratch("float_receivers");
    fs::write(
        dir.join("util.avo"),
        "pub fn pick<T>(a: T, b: T, first: bool) -> T { return if first { a } else { b } }\n",
    )
    .unwrap();
    let main = dir.join("main.avo");
    fs::write(
        &main,
        r#"use util
fn main() {
    let a = util.pick(-4.0, 1.0, true).abs()
    let b = util.pick(9.0, 1.0, true).sqrt()
    let c = util.pick(9.0, 1.0, false).max(0.5)
    println("{i64(a)} {i64(b)} {i64(c)}")
}
"#,
    )
    .unwrap();
    for (profile, run) in run_native(&[main.as_os_str()], &dir) {
        assert_eq!(text(&run).trim(), "4 3 1", "{profile}");
    }
    let _ = fs::remove_dir_all(&dir);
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

/// Hotfix 13w: the closures and generic instances of a test that does not compile go with it.
#[test]
fn functions_generated_for_a_failing_test_do_not_stop_the_others() {
    let dir = scratch("isolation_generated");
    let write = |name: &str, text: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(
        "Avocet.toml",
        "[package]\nname = \"iso\"\nversion = \"0.1.0\"\n",
    );
    write(
        "src/util.avo",
        r#"pub fn pick<T>(a: T, b: T, first: bool) -> T {
    return if first { a } else { b }
}

test "ok in util" {
    assert pick(1, 2, true) == 1
}

test "bad closure value" {
    let f = |x: i64| x.nope()
    assert pick(f(1), 2, true) == 1
}
"#,
    );
    let tests = r#"
fn wrap<T>(x: T) -> [T] {
    return [x]
}

test "ok with a closure" {
    let k = 3
    assert [1, 2].map(|x| x + k) == [4, 5]
}

test "bad closure result" {
    let items = [1].flat_map(|x| [x])
}

test "bad type argument" {
    assert wrap([1].zork()).len() == 1
}

test "bad capture" {
    let mut n = 1
    let f = || [n].map(|x| x + 1)
    assert f() == [2]
}

test "bad task" {
    let r = await task.scope(|s| {
        let h = s.spawn(zork(1))
        await h
    })
}

test "ok with a generic function" {
    assert wrap("a") == ["a"]
}
"#;
    let imported = r#"
test "bad type argument of another module" {
    assert util.pick([1].zork(), 2, true) == 1
}

test "ok with another module" {
    assert util.pick("a", "b", false) == "b"
}
"#;
    write("src/main.avo", &format!("use util\n{tests}{imported}"));
    write("alone.avo", tests);

    let run = |args: &[&str]| {
        let output = avocet()
            .arg("test")
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{}", text(&output));
        text(&output)
    };
    for (out, passed, failed) in [
        (run(&["alone.avo"]), 2, 4),
        (run(&["--manifest-path", "Avocet.toml"]), 4, 6),
    ] {
        assert!(!out.contains("JIT failed"), "{out}");
        assert!(
            out.contains(&format!("{passed} passed; {failed} failed")),
            "{out}"
        );
        for line in out.lines().filter(|line| line.starts_with("test \"")) {
            let expected = if line.contains("ok ") { "ok" } else { "FAILED" };
            assert!(line.contains(&format!("... {expected}")), "{out}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

/// Hotfix 11y: `E4031` for a generic function that needs endless instances, with the call.
#[test]
fn endless_generic_instances_are_rejected_at_the_call() {
    let dir = scratch("endless_instances");
    let source = dir.join("main.avo");
    let check = |args: &[&str]| {
        let output = avocet()
            .args(["check", "--error-format", "ai-json"])
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let errors = report["diagnostics"].as_array().unwrap().clone();
        assert_eq!(errors.len(), 1, "{report}");
        assert_eq!(errors[0]["code"], "E4031", "{report}");
        let span = &errors[0]["spans"][0];
        assert_eq!(span["line"], 5, "{report}");
        span["file"].as_str().unwrap().to_string()
    };
    // The type grows by one level, doubles, or grows through a method.
    for body in [
        "fn f<T>(x: T, n: i64) -> i64 {\n    if n == 0 {\n        return 0\n    }\n    return f([x], n - 1)\n}\n",
        "fn f<T>(x: T, n: i64) -> i64 {\n    if n == 0 {\n        return 0\n    }\n    return f((x, x), n - 1)\n}\n",
        "struct Box<T> { v: T }\nfn f<T>(x: T, n: i64) -> i64 { return Box { v: x }.go(n) }\nimpl<T> Box<T> {\n    fn go(self, n: i64) -> i64 {\n        return Box { v: self }.go(n - 1)\n    }\n}\n",
    ] {
        fs::write(
            &source,
            format!("{body}pub fn main() {{\n    println(f(1, 3))\n}}\n"),
        )
        .unwrap();
        check(&["main.avo"]);
    }

    // Two modules that call each other through a trait.
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Avocet.toml"),
        "[package]\nname = \"endless\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/util.avo"),
        "pub trait Step {\n    fn go(self, n: i64) -> i64\n}\npub fn walk<T: Step>(x: T, n: i64) -> i64 {\n    return x.go(n)\n}\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/main.avo"),
        "use util\nstruct W<T> { v: T }\nimpl<T> util.Step for W<T> {\n    fn go(self, n: i64) -> i64 {\n        return util.walk(W { v: self }, n - 1)\n    }\n}\npub fn main() {\n    println(util.walk(W { v: 1 }, 3))\n}\n",
    )
    .unwrap();
    let file = check(&["--manifest-path", "Avocet.toml"]);
    assert!(file.ends_with("main.avo"), "{file}");
    fs::remove_dir_all(dir).unwrap();
}

/// Hotfix 11y: the number of modules a generic call passes through is not limited.
#[test]
fn generic_calls_pass_through_many_modules() {
    let dir = scratch("generic_chain");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Avocet.toml"),
        "[package]\nname = \"chain\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/m0.avo"),
        "pub fn f<T>(x: T) -> i64 {\n    return 1\n}\n",
    )
    .unwrap();
    for i in 1..=20 {
        let before = i - 1;
        let text = format!(
            "use m{before}\npub fn f<T>(x: T) -> i64 {{\n    return m{before}.f([x]) + 1\n}}\n"
        );
        fs::write(dir.join(format!("src/m{i}.avo")), text).unwrap();
    }
    fs::write(
        dir.join("src/main.avo"),
        "use m20\npub fn main() {\n    println(m20.f(\"a\"))\n}\n",
    )
    .unwrap();
    let run = avocet()
        .args(["run", "--manifest-path", "Avocet.toml"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "21");
    fs::remove_dir_all(dir).unwrap();
}

/// Hotfix 11w: diagnostics of a contract that a trait of another module declares name its file.
#[test]
fn inherited_contracts_are_reported_in_the_module_of_the_trait() {
    let dir = scratch("trait_contracts");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("Avocet.toml"),
        "[package]\nname = \"inherit\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let library = |bound: &str| {
        format!(
            "const LEAST: i64 = 0\n\npub trait Take {{\n    fn take(self, amount: i64) -> i64\n        requires amount > {bound}\n        ensures result >= LEAST\n    fn left(self) -> i64\n}}\n"
        )
    };
    let main = |own: &str| {
        format!(
            "use util\n\nstruct Purse {{ n: i64 }}\n\nimpl util.Take for Purse {{\n    fn take(self, by: i64) -> i64 {{\n        return self.n - by\n    }}\n    fn left(self) -> i64\n        {own}\n    {{\n        return self.n\n    }}\n}}\n\ntest \"before\" {{\n    println(Purse {{ n: 5 }}.take(0))\n}}\n\ntest \"after\" {{\n    println(Purse {{ n: 5 }}.take(6))\n}}\n\npub fn main() {{\n    println(Purse {{ n: 5 }}.take(2))\n}}\n"
        )
    };
    fs::write(dir.join("src/util.avo"), library("LEAST")).unwrap();
    fs::write(dir.join("src/main.avo"), main("ensures result > 0")).unwrap();
    let run = |args: &[&str]| avocet().args(args).current_dir(&dir).output().unwrap();
    let locations = |args: &[&str]| {
        let output = run(args);
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let mut found: Vec<(String, Vec<(String, u64)>)> = report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| {
                let spans = d["spans"].as_array().unwrap().iter().map(|span| {
                    let file = span["file"].as_str().unwrap().replace('\\', "/");
                    let name = file.rsplit('/').next().unwrap().to_string();
                    (name, span["line"].as_u64().unwrap())
                });
                (d["code"].as_str().unwrap().to_string(), spans.collect())
            })
            .collect();
        found.sort();
        found
    };
    let at = |file: &str, line: u64| (file.to_string(), line);
    assert_eq!(
        locations(&["test", "--error-format", "ai-json"]),
        [
            (
                "E3012".to_string(),
                vec![at("main.avo", 17), at("util.avo", 5)]
            ),
            (
                "E3013".to_string(),
                vec![at("util.avo", 6), at("main.avo", 6)]
            ),
        ]
    );

    // A cached build of the implementation follows the trait.
    for flags in [&["run"][..], &["run", "--release"]] {
        fs::write(dir.join("src/util.avo"), library("LEAST")).unwrap();
        let output = run(flags);
        assert!(output.status.success(), "{flags:?}: {}", text(&output));
        fs::write(dir.join("src/util.avo"), library("2")).unwrap();
        let output = run(flags);
        assert!(
            text(&output).contains("E3012"),
            "{flags:?}: {}",
            text(&output)
        );
    }

    fs::write(dir.join("src/main.avo"), main("requires self.n > 0")).unwrap();
    assert_eq!(
        locations(&["check", "--error-format", "ai-json"]),
        [(
            "E4032".to_string(),
            vec![at("main.avo", 10), at("util.avo", 7)]
        )]
    );
    fs::remove_dir_all(dir).unwrap();
}

const INVARIANT_LIB: &str = r#"// The definition sits after some text, so its offsets differ from the importer's.
pub struct Plain {
    pub n: i64
    invariant n >= 0
}

pub struct Boxed<T> {
    pub value: T
    pub n: i64
    invariant n >= 0
}

pub struct Defaulted {
    pub label: str
    pub n: i64 = 0 - 1
    invariant n >= 0
}

pub struct Named {
    pub name: str
    pub tags: [str]
    pub n: i64 = 0
    invariant n >= 0
    invariant n < 100
}
"#;

/// Runs `body` as `main` in Debug and Release and as a JIT test, each of which must stop with
/// `E3014`. LLVM itself must compile the Release body: a fallback would test Cranelift twice.
fn assert_imported_invariant_traps(dir: &Path, args: &[&std::ffi::OsStr], case: &str) {
    assert_invariant_traps_in_debug(dir, args, case);
    assert_invariant_traps_in_release(dir, args, case);
}

fn assert_invariant_trap(run: &Output, case: &str) {
    assert_eq!(run.status.code(), Some(101), "{case}: {}", text(run));
    assert!(text(run).contains("E3014"), "{case}: {}", text(run));
}

/// The Debug executable and the JIT tests trap.
fn assert_invariant_traps_in_debug(dir: &Path, args: &[&std::ffi::OsStr], case: &str) {
    assert_invariant_trap(&run_profile(args, dir, &[]), case);
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(jit.status.code(), Some(1), "{case}: {}", text(&jit));
    assert!(text(&jit).contains("E3014"), "{case}: {}", text(&jit));
}

/// The Release executable traps, and LLVM compiles every function.
fn assert_invariant_traps_in_release(dir: &Path, args: &[&std::ffi::OsStr], case: &str) {
    assert_invariant_trap(&run_profile(args, dir, &["--release"]), case);
    let release = avocet()
        .args(["build", "--release", "--verbose", "-o"])
        .arg(dir.join("llvm_only.exe"))
        .args(args)
        .output()
        .unwrap();
    assert!(release.status.success(), "{case}: {}", text(&release));
    assert!(
        !text(&release).contains("to Cranelift") && !text(&release).contains("falling back"),
        "{case}: {}",
        text(&release)
    );
}

/// A literal of another module's struct once skipped its `invariant` checks: MIR looked the
/// definition up only for structs of the module being compiled.
fn assert_imported_literal_traps(case: &str, body: &str) {
    let dir = scratch(&format!("invariant_{case}"));
    fs::write(dir.join("lib.avo"), INVARIANT_LIB).unwrap();
    let entry = dir.join("main.avo");
    fs::write(
        &entry,
        format!("use lib\n\nfn main() {{\n    {body}\n}}\n\ntest \"invalid\" {{\n    {body}\n}}\n"),
    )
    .unwrap();
    assert_imported_invariant_traps(&dir, &[entry.as_os_str()], case);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn imported_struct_literals_check_their_invariants() {
    assert_imported_literal_traps("plain", "let c = lib.Plain { n: 0 - 1 }\n    println(c.n)");
}

#[test]
fn imported_generic_struct_literals_check_their_invariants() {
    assert_imported_literal_traps(
        "generic",
        "let c = lib.Boxed { value: \"a\", n: 0 - 1 }\n    println(c.n)",
    );
}

#[test]
fn imported_field_defaults_check_their_invariants() {
    assert_imported_literal_traps(
        "default",
        "let c = lib.Defaulted { label: \"a\" }\n    println(c.n)",
    );
}

#[test]
fn imported_struct_literals_in_lists_check_their_invariants() {
    assert_imported_literal_traps(
        "list",
        "let cs = [lib.Plain { n: 1 }, lib.Plain { n: 0 - 1 }]\n    println(cs.len)",
    );
}

#[test]
fn every_invariant_of_an_imported_struct_is_checked() {
    assert_imported_literal_traps(
        "second_clause",
        "let c = lib.Named { name: \"a\", tags: [\"b\"], n: 100 }\n    println(c.n)",
    );
}

#[test]
fn valid_imported_struct_literals_with_invariants_keep_their_values() {
    let dir = scratch("invariant_valid");
    fs::write(dir.join("lib.avo"), INVARIANT_LIB).unwrap();
    let entry = dir.join("main.avo");
    let body = r#"let mut total = 0
    for i in 0..20 {
        let c = lib.Named { name: "n{i}", tags: ["a{i}", "b"], n: i }
        let b = lib.Boxed { value: c, n: 0 }
        total += b.value.n + b.value.tags.len
    }
    let d = lib.Named { name: "x", tags: [] }
    let p = lib.Plain { n: 0 }"#;
    fs::write(
        &entry,
        format!(
            "use lib\n\nfn main() {{\n    {body}\n    println(\"{{total}} {{d.n}} {{d.name}} {{p.n}}\")\n}}\n\ntest \"valid\" {{\n    {body}\n    assert total == 230\n    assert d.n + p.n == 0\n}}\n"
        ),
    )
    .unwrap();
    for (profile, run) in run_native(&[entry.as_os_str()], &dir) {
        assert!(run.status.success(), "{profile}: {}", text(&run));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            "230 0 x 0",
            "{profile}"
        );
    }
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&entry)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    fs::remove_dir_all(dir).unwrap();
}

/// `E3014` points at the importer's literal or assignment, and at the `invariant` in the file
/// that declares it.
#[test]
fn imported_invariant_diagnostics_name_the_defining_file() {
    let dir = scratch("invariant_spans");
    fs::write(dir.join("lib.avo"), INVARIANT_LIB).unwrap();
    let entry = dir.join("main.avo");
    for (body, site_line) in [
        ("let c = lib.Plain { n: 0 - 1 }\n    assert c.n == 0", 4),
        (
            "let mut c = lib.Plain { n: 1 }\n    c.n = 0 - 5\n    assert c.n == 0",
            5,
        ),
    ] {
        fs::write(
            &entry,
            format!("use lib\n\ntest \"invalid\" {{\n    {body}\n}}\n"),
        )
        .unwrap();
        let jit = avocet()
            .args(["test", "--error-format", "ai-json"])
            .arg(&entry)
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&jit.stdout).unwrap();
        let diag = &report["diagnostics"][0];
        assert_eq!(diag["code"], "E3014", "{report}");
        for (span, role, file, line) in [
            (&diag["spans"][0], "primary", "main.avo", site_line),
            (&diag["spans"][1], "secondary", "lib.avo", 4),
        ] {
            assert_eq!(span["role"], role, "{report}");
            assert!(span["file"].as_str().unwrap().ends_with(file), "{report}");
            assert_eq!(span["line"], line, "{report}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

/// The same check across packages, also when only the dependency's `invariant` changed since
/// the last build.
#[test]
fn a_changed_invariant_of_a_dependency_reaches_its_importers() {
    check_a_changed_invariant_of_a_dependency_reaches_its_importers(
        "invariant_packages",
        &[],
        assert_invariant_traps_in_debug,
    );
}

#[test]
fn a_changed_invariant_of_a_dependency_reaches_its_importers_in_release() {
    check_a_changed_invariant_of_a_dependency_reaches_its_importers(
        "invariant_packages_release",
        &["--release"],
        assert_invariant_traps_in_release,
    );
}

fn check_a_changed_invariant_of_a_dependency_reaches_its_importers(
    name: &str,
    flags: &[&str],
    assert_traps: fn(&Path, &[&std::ffi::OsStr], &str),
) {
    let dir = scratch(name);
    for args in [&["init", "app"][..], &["init", "--lib", "shared"][..]] {
        let init = avocet()
            .arg("pkg")
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(init.status.success(), "{}", text(&init));
    }
    let library = dir.join("shared/src/lib.avo");
    let source = "pub struct Plain {\n    pub n: i64\n    invariant n >= 0 - 9\n}\n";
    fs::write(&library, source).unwrap();
    let body = "let c = shared.Plain { n: 0 - 1 }\n    println(c.n)";
    fs::write(
        dir.join("app/src/main.avo"),
        format!("use shared\n\npub fn main() {{\n    {body}\n}}\n\ntest \"invalid\" {{\n    {body}\n}}\n"),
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
    let run = run_profile(&args, &dir, flags);
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "-1");
    fs::write(&library, source.replace("0 - 9", "0")).unwrap();
    assert_traps(&dir, &args, "package");
    fs::remove_dir_all(dir).unwrap();
}

/// Helper for transitive record `invariant` checks across JIT, Debug, and actual LLVM Release,
/// also asserting that JIT's `E3014` spans point to `main.avo` and `base.avo`.
fn assert_transitive_invariant_traps(case: &str, body: &str, site_line: usize) {
    let base = r#"// Extra lines so the invariant line differs from main.avo.
pub struct Acc {
    pub v: i64
    invariant v < 42
}
"#;
    let lib = r#"use base

pub struct Boxed {
    pub acc: base.Acc
}

pub fn make_boxed() -> Boxed {
    return Boxed { acc: base.Acc { v: 1 } }
}
"#;
    let mid_three_hop = r#"use lib

pub fn make_wrapped() -> lib.Boxed {
    return lib.make_boxed()
}
"#;
    let mid_two_hop = r#"use base

pub fn make() -> base.Acc {
    return base.Acc { v: 1 }
}
"#;

    let dir = scratch(&format!("transitive_invariant_{case}"));
    fs::write(dir.join("base.avo"), base).unwrap();
    fs::write(dir.join("lib.avo"), lib).unwrap();
    fs::write(dir.join("mid2.avo"), mid_two_hop).unwrap();
    fs::write(dir.join("mid3.avo"), mid_three_hop).unwrap();
    let entry = dir.join("main.avo");
    fs::write(
        &entry,
        format!(
            "use mid2\nuse mid3\n\nfn bump(x: mut i64) {{ x = 500 }}\n\npub fn main() {{\n    {body}\n}}\n\ntest \"invalid\" {{\n    {body}\n}}\n"
        ),
    )
    .unwrap();
    assert_imported_invariant_traps(&dir, &[entry.as_os_str()], case);

    let jit = avocet()
        .args(["test", "--error-format", "ai-json"])
        .arg(&entry)
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&jit.stdout).unwrap();
    let diag = &report["diagnostics"][0];
    assert_eq!(diag["code"], "E3014", "{case}: {report}");
    assert_eq!(diag["spans"][0]["role"], "primary", "{case}: {report}");
    assert!(
        diag["spans"][0]["file"]
            .as_str()
            .unwrap()
            .ends_with("main.avo"),
        "{case}: {report}"
    );
    assert_eq!(diag["spans"][0]["line"], site_line, "{case}: {report}");
    assert_eq!(diag["spans"][1]["role"], "secondary", "{case}: {report}");
    assert!(
        diag["spans"][1]["file"]
            .as_str()
            .unwrap()
            .ends_with("base.avo"),
        "{case}: {report}"
    );
    assert_eq!(diag["spans"][1]["line"], 4, "{case}: {report}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn transitive_record_field_assign_checks_invariant() {
    assert_transitive_invariant_traps(
        "field_assign",
        "let mut a = mid2.make()\n    a.v = 500\n    println(a.v)",
        14,
    );
}

#[test]
fn transitive_record_compound_assign_checks_invariant() {
    assert_transitive_invariant_traps(
        "compound_assign",
        "let mut a = mid2.make()\n    a.v += 500\n    println(a.v)",
        14,
    );
}

#[test]
fn transitive_record_mut_field_arg_checks_invariant() {
    assert_transitive_invariant_traps(
        "mut_field_arg",
        "let mut a = mid2.make()\n    bump(a.v)\n    println(a.v)",
        14,
    );
}

#[test]
fn three_hop_transitive_nested_field_assign_checks_invariant() {
    assert_transitive_invariant_traps(
        "three_hop_nested_field",
        "let mut w = mid3.make_wrapped()\n    w.acc.v = 500\n    println(w.acc.v)",
        14,
    );
}

#[test]
fn transitive_record_update_emits_invariants() {
    let base = "pub struct Acc {\n    pub v: i64\n    invariant v < 42\n}\n";
    let mid = "use base\npub fn make() -> base.Acc { return base.Acc { v: 1 } }\n";
    let dir = scratch("transitive_invariant_update");
    fs::write(dir.join("base.avo"), base).unwrap();
    fs::write(dir.join("mid2.avo"), mid).unwrap();
    let entry = dir.join("main.avo");
    fs::write(
        &entry,
        "use mid2\n\nfn touch<T>(x: mut T) -> T { return x }\n\npub fn main() {\n    let mut a = mid2.make()\n    a.v = 2\n    let b = touch(a)\n    println(b.v)\n}\n",
    )
    .unwrap();
    let dump = avocet()
        .args(["check", "--dump-mir"])
        .arg(&entry)
        .output()
        .unwrap();
    assert!(dump.status.success(), "{}", text(&dump));
    let mir = text(&dump);
    // Only the assignment changes the record: `touch` does not check it.
    let checks: Vec<_> = mir
        .lines()
        .filter(|line| line.contains("check_invariant[base.Acc"))
        .map(str::trim)
        .collect();
    assert_eq!(
        checks,
        [
            "check_invariant[base.Acc@construct](v < 42)",
            "check_invariant[base.Acc@field_assign](v < 42)"
        ],
        "{mir}"
    );
    assert!(mir.contains("= base.Acc$invariant$0(a.v)"), "{mir}");
    fs::remove_dir_all(dir).unwrap();
}

/// Other lowerings that depend on `imported_structs`/`imported_enums` and `ModuleRegistry` also
/// work for transitively reached types: heap fields with COW/Perceus, methods, structural
/// equality, JSON encoding, and type errors on bad field access — while unimported module paths
/// remain inaccessible in source syntax.
#[test]
fn transitive_record_lowerings_work_without_direct_import() {
    let lib = r#"pub enum Mode {
    Idle
    Active(i64)
}

pub struct Acc {
    pub v: i64
    pub label: str
    pub items: [i64]
    pub mode: Mode
    invariant v < 42
}

impl Acc {
    pub fn bump(mut self, delta: i64) {
        self.v += delta
    }
}

pub struct Small {
    pub v: i64
    invariant v < 42
}
"#;
    let mid = r#"use lib

pub fn make(v: i64, label: str) -> lib.Acc {
    return lib.Acc { v: v, label: label, items: [1, 2], mode: lib.Mode.Active(v) }
}

pub fn make_small(v: i64) -> lib.Small {
    return lib.Small { v: v }
}
"#;
    let main = r#"use mid
use std.json

fn exercise() -> str {
    let mut a = mid.make(10, "orig")
    let b = a
    a.bump(5)
    a.label = "next"
    a.items[0] = 99
    let eq_same = b == mid.make(10, "orig")
    let eq_diff = a == b
    let encoded = json.encode(mid.make_small(7))
    return "{a.v}:{b.v}:{a.label}:{b.label}:{a.items[0]}:{b.items[0]}:{eq_same}:{eq_diff}:{encoded}"
}

pub fn main() {
    println(exercise())
}

test "transitive lowerings" {
    assert exercise() == "15:10:next:orig:99:1:true:false:{{\"v\":7}}"
}
"#;
    let dir = scratch("transitive_lowerings");
    fs::write(dir.join("lib.avo"), lib).unwrap();
    fs::write(dir.join("mid.avo"), mid).unwrap();
    let entry = dir.join("main.avo");
    fs::write(&entry, main).unwrap();

    let expected = "15:10:next:orig:99:1:true:false:{\"v\":7}";
    for (profile, run) in run_native(&[entry.as_os_str()], &dir) {
        assert!(run.status.success(), "{profile}: {}", text(&run));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            expected,
            "{profile}"
        );
    }
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&entry)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));

    // Unknown fields and wrong field types on transitive records must be diagnosed, not silently
    // typed as `<error>`, and direct unimported paths (`lib.Small`) stay rejected (`E4002`).
    let bad_field = dir.join("bad_field.avo");
    fs::write(
        &bad_field,
        "use mid\npub fn main() {\n    let mut a = mid.make(1, \"x\")\n    a.missing = 5\n    a.v = \"bad\"\n}\n",
    )
    .unwrap();
    let check_bad = avocet().arg("check").arg(&bad_field).output().unwrap();
    assert!(!check_bad.status.success(), "{}", text(&check_bad));
    assert!(text(&check_bad).contains("E4008"), "{}", text(&check_bad));
    assert!(text(&check_bad).contains("E4001"), "{}", text(&check_bad));

    let unimported = dir.join("unimported.avo");
    fs::write(
        &unimported,
        "use mid\npub fn main() {\n    let x = lib.Small { v: 1 }\n    println(x.v)\n}\n",
    )
    .unwrap();
    let check_unimported = avocet().arg("check").arg(&unimported).output().unwrap();
    assert!(
        !check_unimported.status.success(),
        "{}",
        text(&check_unimported)
    );
    assert!(
        text(&check_unimported).contains("E4002"),
        "{}",
        text(&check_unimported)
    );

    fs::remove_dir_all(dir).unwrap();
}

/// Across three workspace packages (`app -> mid -> shared`, with `app` not depending on `shared`),
/// editing only `shared`'s `invariant` invalidates `app` and triggers `E3014`, while `use shared`
/// in `app` stays rejected as an undeclared dependency.
#[test]
fn transitive_package_invariant_change_reaches_root() {
    check_transitive_package_invariant_change_reaches_root(
        "transitive_invariant_packages",
        &[],
        assert_invariant_traps_in_debug,
    );
}

#[test]
fn transitive_package_invariant_change_reaches_root_in_release() {
    check_transitive_package_invariant_change_reaches_root(
        "transitive_invariant_packages_release",
        &["--release"],
        assert_invariant_traps_in_release,
    );
}

fn check_transitive_package_invariant_change_reaches_root(
    name: &str,
    flags: &[&str],
    assert_traps: fn(&Path, &[&std::ffi::OsStr], &str),
) {
    let dir = scratch(name);
    for args in [
        &["init", "app"][..],
        &["init", "--lib", "mid"][..],
        &["init", "--lib", "shared"][..],
    ] {
        let init = avocet()
            .arg("pkg")
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(init.status.success(), "{}", text(&init));
    }
    let shared_lib = dir.join("shared/src/lib.avo");
    let source = "pub struct Acc {\n    pub v: i64\n    invariant v < 1000\n}\n";
    fs::write(&shared_lib, source).unwrap();
    fs::write(
        dir.join("mid/src/lib.avo"),
        "use shared\npub fn make() -> shared.Acc { return shared.Acc { v: 1 } }\n",
    )
    .unwrap();
    let body = "let mut a = mid.make()\n    a.v = 500\n    println(a.v)";
    fs::write(
        dir.join("app/src/main.avo"),
        format!(
            "use mid\n\npub fn main() {{\n    {body}\n}}\n\ntest \"invalid\" {{\n    {body}\n}}\n"
        ),
    )
    .unwrap();
    let add_shared = avocet()
        .args(["pkg", "add", "shared", "--path", "../shared"])
        .current_dir(dir.join("mid"))
        .output()
        .unwrap();
    assert!(add_shared.status.success(), "{}", text(&add_shared));
    let add_mid = avocet()
        .args(["pkg", "add", "mid", "--path", "../mid"])
        .current_dir(dir.join("app"))
        .output()
        .unwrap();
    assert!(add_mid.status.success(), "{}", text(&add_mid));

    let manifest = dir.join("app/Avocet.toml");
    let args = [
        std::ffi::OsStr::new("--manifest-path"),
        manifest.as_os_str(),
    ];
    let run = run_profile(&args, &dir, flags);
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "500");

    // Tighten only `shared`'s invariant and rebuild without touching `mid` or `app`.
    fs::write(&shared_lib, source.replace("1000", "42")).unwrap();
    assert_traps(&dir, &args, "transitive_package");

    // `app` still cannot `use shared` directly without declaring it in `app/Avocet.toml`.
    fs::write(
        dir.join("app/src/main.avo"),
        "use mid\nuse shared\npub fn main() {\n    let a = shared.Acc { v: 1 }\n    println(a.v)\n}\n",
    )
    .unwrap();
    let check = avocet().arg("check").args(args).output().unwrap();
    assert!(!check.status.success(), "{}", text(&check));
    assert!(text(&check).contains("E4002"), "{}", text(&check));

    fs::remove_dir_all(dir).unwrap();
}
