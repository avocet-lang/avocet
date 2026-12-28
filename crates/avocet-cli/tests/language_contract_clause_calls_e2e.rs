//! Contract clauses can call functions without side effects, and mean the same in every
//! backend (RFC-0030): what they compute, the code of a violation or a trap, and what they
//! leave allocated.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EXPECTED: &str = "-1\n10\n5\n2\n3\n3 7\n2\nfailed\nb\n3\n6\nn:4\na3\n";

const FUNCTIONS: &str = r#"struct Point {
    x: i64
    y: i64
    invariant x < 100
}

impl Point {
    fn norm(self) -> i64 { return self.x * self.x + self.y * self.y }

    fn grow(mut self, by: i64) -> i64
        ensures self.norm() > old(self.norm())
    {
        self.x += by
        return self.x
    }
}

enum Slot {
    Full(str)
    Empty
}

fn positive(n: i64) -> bool { return n > 0 }

fn twice(n: i64) -> i64 { return n * 2 }

fn tenth(n: i64) -> i64 { return 10 / n }

fn count<T>(xs: [T]) -> i64 { return xs.len }

fn root(n: i64) -> i64
    requires n >= 0
{ return n }

fn halve(n: i64) -> i64? {
    if n % 2 == 0 { return n / 2 }
    return none
}
"#;

/// Clauses of `fn f(n: i64) -> i64`, which returns `n`: name, clause, argument, and the code
/// that a call raises.
const TRAPS: [(&str, &str, &str, &str); 20] = [
    ("builtin", "requires n.abs() > 5", "1", "E3012"),
    ("function", "requires positive(n)", "0", "E3012"),
    ("result", "ensures positive(result)", "0", "E3013"),
    ("old", "ensures result == old(twice(n))", "1", "E3013"),
    ("negated", "requires not positive(n)", "1", "E3012"),
    ("text", "requires \"{n}!\".starts_with(\"4\")", "5", "E3012"),
    ("list", "requires [n, 2].contains(1)", "5", "E3012"),
    (
        "kept",
        "ensures old([\"{n}\", \"2\"].join(\",\")) == \"1,1\"",
        "1",
        "E3013",
    ),
    ("generic", "requires count([n]) > 1", "1", "E3012"),
    ("coalesce", "requires (halve(n) ?? 0) > 0", "3", "E3012"),
    (
        "matched",
        "requires match halve(n) { Some(h) => h > 1, none => false }",
        "2",
        "E3012",
    ),
    (
        "branch",
        "requires if n > 0 { positive(n) } else { false }",
        "-1",
        "E3012",
    ),
    (
        "payload",
        "requires Slot.Full(\"{n}\") == Slot.Full(\"1\")",
        "2",
        "E3012",
    ),
    ("bits", "requires n & 6 != 0 and n << 1 != 8", "4", "E3012"),
    ("shift", "requires 1 << n > 0", "64", "E3024"),
    // A trap in a clause keeps its own code, and so does the contract of a called function.
    ("divide", "requires tenth(n) > 0", "0", "E3020"),
    ("index", "requires [1, 2][n] > 0", "9", "E3023"),
    ("convert", "ensures u8(result) > 0", "256", "E3021"),
    ("callee", "requires root(n) > 0", "-1", "E3012"),
    (
        "invariant",
        "requires (Point { x: n, y: 0 }).x > 0",
        "100",
        "E3014",
    ),
];

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/ui/pass/contract_clause_calls.avo")
}

fn scratch(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("avocet_clause_calls_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn declarations() -> String {
    let mut text = FUNCTIONS.to_string();
    for (case, clause, ..) in TRAPS {
        text.push_str(&format!(
            "\nfn f_{case}(n: i64) -> i64\n    {clause}\n{{ return n }}\n"
        ));
    }
    text
}

/// One program with every trap, which runs the case named on standard input.
fn selector() -> String {
    let mut text = format!("use std.io\n\n{}", declarations());
    text.push_str(
        r#"
fn chosen() -> str {
    match io.read_line() {
        Ok(line) => { return line ?? "" }
        Err(_) => { return "" }
    }
}

pub fn main() {
    let name = chosen().trim()
    println("start")
    if name == "method" {
        let mut p = Point { x: -1, y: 0 }
        println(p.grow(1))
    }
"#,
    );
    for (case, _, argument, _) in TRAPS {
        text.push_str(&format!(
            "    if name == \"{case}\" {{ println(f_{case}({argument})) }}\n"
        ));
    }
    text.push_str("}\n");
    text
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

#[cfg(feature = "map-counters")]
fn assert_no_live_allocations(output: &Output) {
    let err = String::from_utf8_lossy(&output.stderr);
    let json = err
        .lines()
        .find_map(|line| line.strip_prefix("AVOCET_MAP_COUNTERS "))
        .unwrap_or_else(|| panic!("missing allocation counts: {err}"));
    let counts: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(counts["live_objects"], 0, "{counts}");
    assert_eq!(counts["live_bytes"], 0, "{counts}");
}

/// Builds `source` with `flags`, or returns `None` if the LLVM compiler is missing.
fn build(source: &Path, flags: &[&str], target: &Path) -> Option<()> {
    let output = avocet()
        .arg("build")
        .args(flags)
        .arg("-o")
        .arg(target)
        .arg(source)
        .output()
        .unwrap();
    let text = stdout(&output) + &String::from_utf8_lossy(&output.stderr);
    if text.contains("LLVM compiler unavailable")
        && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
    {
        return None;
    }
    assert!(output.status.success(), "{source:?} {flags:?}: {text}");
    Some(())
}

fn check(name: &str, flags: &[&str], extension: &str, run: impl Fn(&Path) -> Command) {
    let dir = scratch(name);
    let target = dir.join(format!("values{extension}"));
    if build(&fixture(), flags, &target).is_some() {
        let output = run(&target)
            .env("AVOCET_DUMP_MAP_COUNTERS", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{name}: {output:?}");
        assert_eq!(stdout(&output), EXPECTED, "{name}");
        #[cfg(feature = "map-counters")]
        if name != "wasm" {
            assert_no_live_allocations(&output);
        }

        let source = dir.join("traps.avo");
        fs::write(&source, selector()).unwrap();
        let target = dir.join(format!("traps{extension}"));
        build(&source, flags, &target).unwrap();
        let method = ("method", "", "", "E3013");
        for (case, _, _, code) in TRAPS.into_iter().chain([method]) {
            let input = dir.join("case.txt");
            fs::write(&input, format!("{case}\n")).unwrap();
            let output = run(&target)
                .stdin(fs::File::open(&input).unwrap())
                .output()
                .unwrap();
            assert!(!output.status.success(), "{name}: {case}: {output:?}");
            assert_eq!(stdout(&output), "start\n", "{name}: {case}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(code), "{name}: {case}: {stderr}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn clause_calls_in_the_jit() {
    let values = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(fixture())
        .output()
        .unwrap();
    assert!(stdout(&values).contains("1 passed; 0 failed"), "{values:?}");

    let dir = scratch("jit");
    let source = dir.join("traps.avo");
    let mut text = declarations();
    for (case, _, argument, _) in TRAPS {
        text.push_str(&format!(
            "\ntest \"{case}\" {{\n    let kept = f_{case}({argument})\n    assert kept == 0\n}}\n"
        ));
    }
    fs::write(&source, text).unwrap();
    for (case, clause, argument, code) in TRAPS {
        let output = avocet()
            .args(["test", "--error-format=ai-json", "--filter", case])
            .arg(&source)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{case}: {output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let diagnostic = &report["diagnostics"][0];
        assert_eq!(diagnostic["code"], code, "{case}: {diagnostic}");
        // A violated `requires` names the call, whatever its clause called before.
        if code == "E3012" && case != "callee" {
            assert!(clause.starts_with("requires"));
            let snippet = diagnostic["spans"][0]["snippet"].as_str().unwrap();
            assert!(
                snippet.contains(&format!("f_{case}({argument})")),
                "{case}: {diagnostic}"
            );
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn clause_calls_in_debug() {
    check("debug", &[], std::env::consts::EXE_SUFFIX, |path| {
        Command::new(path)
    });
}

/// Without `--allow-cranelift-fallback`, the build fails unless LLVM compiles every function.
#[test]
fn clause_calls_in_llvm_release() {
    let suffix = std::env::consts::EXE_SUFFIX;
    check("release", &["--release"], suffix, |path| Command::new(path));
}

#[cfg(feature = "mlir")]
#[test]
fn clause_calls_in_wasm() {
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required"
    );
    if available {
        check("wasm", &["--target=wasm32-wasip2"], ".wasm", |path| {
            let mut command = Command::new("wasmtime");
            // Reading standard input needs the component, not the core module.
            command
                .args(["run", "-C", "cache=n"])
                .arg(path.with_extension("component.wasm"));
            command
        });
    }
}

/// Calls that WASM does not support in any function.
#[test]
fn native_only_calls_in_clauses() {
    let dir = scratch("native_only");
    let source = dir.join("main.avo");
    fs::write(
        &source,
        r#"use std.arena
use std.json
use std.path
use std.url

fn f(xs: mut [i64], pool: arena.Pool<str>, file: str) -> i64
    requires xs.sorted()[0] <= xs[0] and xs.sort_by(|a, b| b < a).len == xs.len
    requires pool.len == 1 and (path.extension(file) ?? "") == "txt"
    requires json.encode(xs) == "[2,1]"
    ensures xs.slice(0, xs.len - 1) == old(xs.slice(0, xs.len))
    ensures old(xs.reversed()) == [1, 2]
{
    xs.push(3)
    return xs.len
}

pub fn main() {
    let mut xs = [2, 1]
    let mut pool = arena.Pool.new<str>()
    let _ = pool.insert("a{xs.len}")
    println(f(xs, pool, "a.txt"))
}
"#,
    )
    .unwrap();
    for (name, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let target = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        if build(&source, flags, &target).is_some() {
            let output = Command::new(&target).output().unwrap();
            assert_eq!(stdout(&output), "3\n", "{name}: {output:?}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

/// Functions of other modules that only clauses call are built, and a change that gives one a
/// side effect reaches the modules that use it.
#[test]
fn clauses_call_functions_of_other_modules() {
    let dir = scratch("modules");
    let library = |body: &str| {
        let text = format!(
            "pub enum Kind {{\n    One(i64)\n    Other\n}}\n\npub struct Item {{\n    pub n: i64\n}}\n\nimpl Item {{\n    pub fn fine(self) -> bool \
             {{ return self.n > 0 }}\n}}\n\npub const LOW: i64 = 1\n\npub fn quiet(n: i64) -> \
             bool {{\n    {body}\n    return n > LOW\n}}\n\npub fn same<T>(xs: [T], n: i64) -> \
             bool {{ return xs.len == n }}\n"
        );
        fs::write(dir.join("lib.avo"), text).unwrap();
    };
    let source = dir.join("main.avo");
    let main = r#"use lib

fn f(item: lib.Item, names: [str]) -> i64
    requires item.fine() and lib.quiet(item.n) and lib.same(names, 1)
    requires lib.Kind.One(item.n) != lib.Kind.Other
    ensures old(lib.same(names, 1)) and result == item.n
{ return item.n }

pub fn main() {
    println(f(lib.Item { n: 2 }, ["a"]))
    println(f(lib.Item { n: 1 }, ["a"]))
}
"#;
    fs::write(&source, main).unwrap();
    library("let _ = n");
    let run = |command: &mut Command| {
        let output = command.output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(stdout(&output), "2\n", "{output:?}");
        let text = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(text.contains("E3012"), "{text}");
    };
    run(avocet().arg("run").arg(&source));
    for (name, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let target = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        if build(&source, flags, &target).is_some() {
            run(&mut Command::new(&target));
        }
    }
    #[cfg(feature = "mlir")]
    if std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_some() {
        let target = dir.join("main.wasm");
        build(&source, &["--target=wasm32-wasip2"], &target).unwrap();
        let component = target.with_extension("component.wasm");
        run(Command::new("wasmtime")
            .args(["run", "-C", "cache=n"])
            .arg(component));
    }

    library("println(n)");
    let mut reports = Vec::new();
    for command in ["check", "run", "build", "test"] {
        let output = avocet()
            .args([command, "--error-format=ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{command}: {output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let diagnostics = report["diagnostics"].clone();
        assert_eq!(diagnostics.as_array().unwrap().len(), 1, "{report}");
        assert_eq!(diagnostics[0]["code"], "E4030", "{report}");
        let spans = &diagnostics[0]["spans"];
        assert_eq!(spans[0]["line"], 4, "{report}");
        assert_eq!(spans[1]["snippet"], "println(n)", "{report}");
        reports.push(diagnostics);
    }
    assert!(reports.iter().all(|r| *r == reports[0]), "{reports:#?}");
    fs::remove_dir_all(dir).unwrap();
}

/// C functions may do anything, so neither a clause nor a function that it calls may use one.
#[test]
fn clauses_reject_c_functions() {
    let dir = scratch("c");
    fs::write(dir.join("foo.h"), "int foo(int a);\n").unwrap();
    let source = dir.join("main.avo");
    let text = "use c \"foo.h\" as c\nfn g(n: i64) -> bool { return c.foo(i32(n)) > 0 }\n\
                fn f(n: i64)\n    requires c.foo(i32(n)) > 0\n    requires g(n)\n{}\n\
                fn main() { f(1) }\n";
    fs::write(&source, text).unwrap();
    let output = avocet()
        .args(["check", "--error-format=ai-json", "-I"])
        .args([&dir, &source])
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 2, "{report}");
    for (diagnostic, name, line) in [(&diagnostics[0], "foo", 4), (&diagnostics[1], "g", 5)] {
        assert_eq!(diagnostic["code"], "E4030", "{report}");
        assert_eq!(diagnostic["spans"][0]["line"], line, "{report}");
        let message = format!("Function '{name}' cannot be called in a contract clause.");
        assert_eq!(diagnostic["message"], message, "{report}");
    }
    assert_eq!(diagnostics[1]["spans"][1]["line"], 2, "{report}");
    fs::remove_dir_all(dir).unwrap();
}
