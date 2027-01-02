//! Contracts of linked functions in every backend (RFC-0026).
//!
//! The library declares contracts only on `std.par`, whose code checks them itself. To run the
//! general mechanism, this binary includes the sources of the `avocet` command and gives them a
//! library in which more functions have contracts. The command itself has no such option.

// The command has code that this binary does not use, and its own unit tests run elsewhere.
#[allow(dead_code, unused_imports)]
#[path = "../src/main.rs"]
mod cli;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};

use avocet_diag::SourceFile;
use avocet_hir::stdlib::{
    Catalog, contract_problems, embedded_sources, install_development_catalog,
};

/// Makes this binary run the command instead of the tests.
const AS_COMMAND: &str = "AVOCET_TEST_CONTRACT_COMMAND";

/// Module, declaration, and the contracts added to it.
const CONTRACTS: &[(&str, &str, &[&str])] = &[
    (
        "std.path",
        "pub extern fn join(base: str, child: str) -> str",
        &[
            "requires not base.is_empty() and child.len < 20",
            "ensures result.len >= old(base.len) and result.ends_with(old(child))",
        ],
    ),
    (
        "std.path",
        "pub extern fn stem(path: str) -> str?",
        &["ensures result != none"],
    ),
    (
        "std.fs",
        "pub extern fn write_bytes(path: str, bytes: [u8]) -> Result<(), str>",
        &[
            "requires bytes.len > 0",
            "ensures bytes == old(bytes) and bytes.len == old(bytes.len)",
        ],
    ),
    (
        "std.fs",
        "pub extern fn read_text(path: str) -> Result<str, str>",
        &[
            "ensures match result {\n        Ok(text) => text.len > 0,\n        Err(_) => false,\n    }",
        ],
    ),
    (
        "std.fs",
        "pub extern async fn read_text_async(path: str) -> Result<str, str>",
        &[
            "requires not path.is_empty()",
            "ensures (result ?? \"\") != old(path)",
        ],
    ),
    (
        "std.net",
        "pub extern async fn accept(listener: Listener) -> Result<Stream, str>",
        &["ensures match result {\n        Ok(_) => true,\n        Err(_) => false,\n    }"],
    ),
    (
        "std.fs",
        "pub extern fn is_file(path: str) -> bool",
        &["requires path.split(\"|\")[1].len > 0"],
    ),
];

fn library() -> Catalog {
    let mut sources = embedded_sources();
    for (module, declaration, contracts) in CONTRACTS {
        let (_, source) = sources
            .iter_mut()
            .find(|(name, _)| name == module)
            .expect("the module exists");
        let text = source.content().replace("\r\n", "\n");
        assert_eq!(text.matches(declaration).count(), 1, "{declaration}");
        let clauses = contracts.join("\n    ");
        let text = text.replace(declaration, &format!("{declaration}\n    {clauses}"));
        *source = SourceFile::new(source.name().to_string(), text);
    }
    let (_, par_source) = sources
        .iter_mut()
        .find(|(name, _)| name == "std.par")
        .expect("std.par exists");
    let extra_bodies = "\n\npub fn test_bad_ensures(x: i64) -> i64\n    ensures result > 0\n{\n    return x\n}\n\npub fn test_overflow(x: i64) -> i64 {\n    return x + 1\n}\n\npub fn test_index(xs: [i64], idx: i64) -> i64 {\n    return xs[idx]\n}\n\npub fn test_nested_dot(a: [f64], b: [f64]) -> f64 {\n    return dot_f64(a, b)\n}\n\npub async fn test_async_overflow(x: i64) -> i64 {\n    task.sleep_ms(1)\n    return x + 1\n}\n";
    let par_text = format!(
        "{}{}",
        par_source.content().replace("\r\n", "\n"),
        extra_bodies
    );
    *par_source = SourceFile::new(par_source.name().to_string(), par_text);
    Catalog::read(sources).expect("the library with contracts is valid")
}

struct Case {
    dir: PathBuf,
    name: &'static str,
}

impl Case {
    fn new(name: &'static str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "avocet_std_contracts_{name}_{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self { dir, name }
    }

    fn path(&self, file: &str) -> String {
        let path = self.dir.join(file);
        path.to_str().unwrap().replace('\\', "/")
    }

    fn command(&self, args: &[&str]) -> Output {
        let runtime = Path::new(env!("CARGO_BIN_EXE_avocet")).parent().unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(args).env(AS_COMMAND, "1");
        if std::env::var_os("AVOCET_RT_DIR").is_none() {
            command.env("AVOCET_RT_DIR", runtime);
        }
        command
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .current_dir(&self.dir)
            .output()
            .unwrap()
    }

    /// Runs `source` with the JIT, as a Debug and a Release program and, if `wasm`, in Wasmtime.
    /// Each prints `expected` and, with `trap`, ends with that error.
    fn run(&self, source: &str, expected: &str, trap: Option<&str>, wasm: bool) {
        let file = self.path("case.avo");
        fs::write(&file, source).unwrap();
        let judge = |backend: &str, output: Output| {
            let (out, err) = (lines(&output.stdout), lines(&output.stderr));
            let context = format!("{} {backend}:\n{source}\n{out}\n{err}", self.name);
            assert_eq!(output.status.success(), trap.is_none(), "{context}");
            assert!(out.starts_with(expected), "{context}");
            assert!(trap.is_some() || out == expected, "{context}");
            let text = format!("{out}{err}");
            assert!(text.contains(trap.unwrap_or("")), "{context}");
        };
        let program = self.path("case.exe");
        let build = |args: &[&str]| {
            let output = self.command(args);
            let (out, err) = (lines(&output.stdout), lines(&output.stderr));
            assert!(
                output.status.success(),
                "{} {args:?}:\n{out}\n{err}",
                self.name
            );
        };
        let execute = || {
            Command::new(&program)
                .current_dir(&self.dir)
                .output()
                .unwrap()
        };

        judge("JIT", self.command(&["run", &file]));
        build(&["build", &file, "-o", &program]);
        judge("Debug", execute());
        let release = self.command(&["build", "--release", &file, "-o", &program]);
        if lines(&release.stderr).contains("LLVM compiler unavailable") {
            assert!(
                std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
                "an LLVM compiler is required"
            );
        } else {
            assert!(release.status.success(), "{}", lines(&release.stderr));
            judge("Release", execute());
        }
        if !wasm {
            return;
        }
        let module = self.path("case.wasm");
        build(&["build", "--target=wasm32-wasip2", &file, "-o", &module]);
        // The library needs the host, so the component runs and not the core module.
        let component = self.path("case.component.wasm");
        let available = Command::new("wasmtime").arg("--version").output().is_ok();
        assert!(
            available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
            "Wasmtime CLI is required"
        );
        if available {
            let output = Command::new("wasmtime")
                .args(["run", "-C", "cache=n", "--dir", ".", &component])
                .current_dir(&self.dir)
                .output()
                .unwrap();
            judge("WASM", output);
        }
    }

    /// The report of the JIT for `source`, which fails.
    fn report(&self, source: &str) -> String {
        let file = self.path("case.avo");
        fs::write(&file, source).unwrap();
        let output = self.command(&["test", &file]);
        assert!(!output.status.success(), "{}", lines(&output.stdout));
        lines(&output.stdout) + &lines(&output.stderr)
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn lines(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

const TEXT: &str = r#"
use std.path

fn text(value: str) -> str {
    println("eval {value}")
    return value
}
"#;

fn met_contracts_change_nothing() {
    let case = Case::new("met");
    let source = format!(
        r#"{TEXT}
fn joined(base: str, child: str) -> str {{
    return path.join(base, child)
}}

pub fn main() {{
    // Each argument is evaluated once, in order.
    println(path.join(text("a"), text("b")).replace("\\", "/"))
    println(path.stem("dir/name.txt") ?? "none")
    // As a value, in a closure, and in a loop.
    let f = path.join
    println(f("x", "y").replace("\\", "/"))
    println(["p", "q"].map(|p| joined(p, "r").replace("\\", "/")).join(" "))
    let mut all = "s"
    for i in 0..3 {{
        all = path.join(all, "{{i}}")
    }}
    println(all.replace("\\", "/"))
}}
"#
    );
    case.run(
        &source,
        "eval a\neval b\na/b\nname\nx/y\np/r q/r\ns/0/1/2\n",
        None,
        true,
    );
}

fn an_unmet_requires_stops_before_the_call() {
    let case = Case::new("requires");
    let source = format!(
        "{TEXT}\npub fn main() {{\n    println(path.join(text(\"\"), text(\"b\")))\n    println(\"after\")\n}}\n"
    );
    case.run(&source, "eval \neval b\n", Some("E3012"), true);

    // The implementation did not run.
    let source = "use std.fs\n\npub fn main() {\n    let empty: [u8] = []\n    println(\"start\")\n    let _written = fs.write_bytes(\"made.bin\", empty)\n}\n";
    case.run(source, "start\n", Some("E3012"), true);
    assert!(!case.dir.join("made.bin").exists());
}

fn a_false_ensures_stops_after_the_call() {
    let case = Case::new("ensures");
    let source = format!(
        "{TEXT}\npub fn main() {{\n    println(path.stem(text(\"a.b\")) ?? \"none\")\n    println(path.stem(text(\"..\")) ?? \"none\")\n}}\n"
    );
    case.run(&source, "eval a.b\na\neval ..\n", Some("E3013"), true);

    // An `Err` is a result like any other.
    let source = "use std.fs\n\npub fn main() {\n    println(\"start\")\n    match fs.read_text(\"missing.txt\") {\n        Ok(text) => println(text)\n        Err(_) => println(\"error\")\n    }\n}\n";
    case.run(source, "start\n", Some("E3013"), true);
}

fn a_trap_in_a_clause_keeps_its_code() {
    let case = Case::new("clause_trap");
    let source = "use std.fs\n\npub fn main() {\n    println(\"start\")\n    println(\"{fs.is_file(\"a|b\")}\")\n    println(\"{fs.is_file(\"a\")}\")\n}\n";
    case.run(source, "start\nfalse\n", Some("out_of_bounds"), true);
}

/// The clauses read a list that the program shares, changes and keeps.
fn clauses_leave_ownership_alone() {
    let case = Case::new("ownership");
    let source = r#"
use std.fs

struct Data {
    bytes: [u8]
}

fn save(bytes: mut [u8]) -> i64 {
    bytes.push(3)
    let _saved = fs.write_bytes("out.bin", bytes)
    bytes.push(4)
    return bytes.len
}

pub fn main() {
    let first: [u8] = [1, 2]
    let mut shared = first
    println("{save(shared)} {shared.len} {first.len}")
    let data = Data { bytes: shared }
    for _ in 0..3 {
        let _saved = fs.write_bytes("out.bin", data.bytes)
    }
    shared.push(5)
    println("{data.bytes.len} {shared.len}")
    match fs.read_bytes("out.bin") {
        Ok(bytes) => println("{bytes == data.bytes}")
        Err(problem) => println(problem)
    }
    let _removed = fs.remove_file("out.bin")
}
"#;
    case.run(source, "4 4 2\n4 5\ntrue\n", None, true);
}

fn async_contracts_follow_the_task() {
    let case = Case::new("async");
    fs::write(case.dir.join("in.txt"), "text").unwrap();
    fs::write(case.dir.join("same.txt"), "same.txt").unwrap();
    let source = r#"
use std.fs

async fn read(path: str) -> str {
    return await fs.read_text_async(path) ?? "error"
}

pub async fn main() {
    println(await read("in.txt"))
    println(await task.scope(|s| async {
        let a = s.spawn(|| read("in.txt"))
        let b = s.spawn(|| read("missing.txt"))
        return (await a) + " " + (await b)
    }))
    // A cancelled task does not start the function, so nothing checks the empty path.
    await task.scope(|s| async {
        let _child = s.spawn(|| async {
            task.sleep_ms(10000)
            println(await read(""))
        })
        s.cancel()
    })
    println("cancelled")
    println(await read(PATH))
}
"#;
    let start = "text\ntext error\ncancelled\n";
    case.run(
        &source.replace("PATH", "\"in.txt\""),
        &format!("{start}text\n"),
        None,
        false,
    );
    case.run(&source.replace("PATH", "\"\""), start, Some("E3012"), false);
    case.run(
        &source.replace("PATH", "\"same.txt\""),
        start,
        Some("E3013"),
        false,
    );
}

/// The implementation returns an error when its task is cancelled while it waits. The task ends
/// there, so `ensures` does not judge that result, and the other tasks go on.
fn a_call_cancelled_while_it_waits_is_not_judged() {
    let case = Case::new("cancelled");
    let source = r#"
use std.net

async fn wait(listener: net.Listener) -> str {
    defer println("left")
    let _stream = await net.accept(listener)
    println("not reached")
    return "done"
}

async fn limited(listener: net.Listener) -> Result<str, str> {
    return Ok(await wait(listener))
}

pub async fn main() {
    match net.listen("127.0.0.1:0") {
        Ok(listener) => {
            await task.scope(|s| async {
                let _child = s.spawn(|| wait(listener))
                task.sleep_ms(100)
                println("cancel")
                s.cancel()
            })
            let late = await task.timeout(100, || limited(listener))
            println("{late ?? "timeout"}")
        }
        Err(problem) => println(problem)
    }
}
"#;
    case.run(source, "cancel\nleft\nleft\ntimeout\n", None, false);
}

/// The report names the library function and the call in the program, and no generated name or
/// location in a file that the program does not have.
fn a_report_points_at_the_call() {
    let case = Case::new("report");
    let report = case.report(
        "use std.path\n\ntest \"join\" {\n    let ok = path.join(\"a\", \"b\")\n    let bad = path.join(\"\", ok)\n    assert bad == ok\n}\n",
    );
    for text in [
        "E3012",
        "not base.is_empty() and child.len < 20",
        "'std.path.join'",
        "case.avo:5:15",
    ] {
        assert!(report.contains(text), "{text} in\n{report}");
    }
    let report =
        case.report("use std.path\n\ntest \"stem\" {\n    assert path.stem(\"..\") == none\n}\n");
    for text in [
        "E3013",
        "result != none",
        "'std.path.stem'",
        "case.avo:4:12",
    ] {
        assert!(report.contains(text), "{text} in\n{report}");
    }
    assert!(!report.contains("$checked$"), "{report}");
}

/// `ensures` violations and internal traps in `std` bodies report the `std` location as primary
/// and the user call site as secondary in both Cranelift JIT (`avocet test`) and Cranelift AOT
/// (`avocet run`, `avocet build`).
fn std_body_ensures_and_internal_traps_report_locations() {
    let cases = [
        (
            "std_body_ensures",
            "use std.par\n\npub fn main() {\n    let _ = par.test_bad_ensures(0)\n}\n\ntest \"ensures\" {\n    let _ = par.test_bad_ensures(0)\n}\n",
            "E3013",
            "case.avo:4:13",
            "case.avo:8:13",
        ),
        (
            "std_body_overflow",
            "use std.par\n\npub fn main() {\n    let _ = par.test_overflow(9223372036854775807)\n}\n\ntest \"overflow\" {\n    let _ = par.test_overflow(9223372036854775807)\n}\n",
            "E3021",
            "case.avo:4:13",
            "case.avo:8:13",
        ),
        (
            "std_body_index_bounds",
            "use std.par\n\npub fn main() {\n    let _ = par.test_index([10, 20], 5)\n}\n\ntest \"bounds\" {\n    let _ = par.test_index([10, 20], 5)\n}\n",
            "E3023",
            "case.avo:4:13",
            "case.avo:8:13",
        ),
    ];

    for (name, source, code, main_site, test_site) in cases {
        let case = Case::new(name);
        let file = case.path("case.avo");
        fs::write(&file, source).unwrap();

        let test_out = case.command(&["test", &file]);
        let test_text = format!("{}{}", lines(&test_out.stdout), lines(&test_out.stderr));
        assert!(!test_out.status.success(), "{name} test:\n{test_text}");
        assert!(test_text.contains(code), "{name} test:\n{test_text}");
        assert!(
            test_text.contains("stdlib/std/par.avo:"),
            "{name} test:\n{test_text}"
        );
        assert!(test_text.contains(test_site), "{name} test:\n{test_text}");

        let run_out = case.command(&["run", &file]);
        let run_text = format!("{}{}", lines(&run_out.stdout), lines(&run_out.stderr));
        assert!(!run_out.status.success(), "{name} run:\n{run_text}");
        assert!(run_text.contains(code), "{name} run:\n{run_text}");
        assert!(
            run_text.contains("stdlib/std/par.avo:"),
            "{name} run:\n{run_text}"
        );
        assert!(run_text.contains(main_site), "{name} run:\n{run_text}");

        let program = case.path(if cfg!(windows) { "case.exe" } else { "case" });
        let build_out = case.command(&["build", &file, "-o", &program]);
        assert!(
            build_out.status.success(),
            "{name} build:\n{}{}",
            lines(&build_out.stdout),
            lines(&build_out.stderr)
        );
        let exec_out = Command::new(&program)
            .current_dir(&case.dir)
            .output()
            .unwrap();
        let exec_text = format!("{}{}", lines(&exec_out.stdout), lines(&exec_out.stderr));
        assert!(!exec_out.status.success(), "{name} exec:\n{exec_text}");
        assert!(exec_text.contains(code), "{name} exec:\n{exec_text}");
        assert!(
            exec_text.contains("stdlib/std/par.avo:"),
            "{name} exec:\n{exec_text}"
        );
        assert!(exec_text.contains(main_site), "{name} exec:\n{exec_text}");

        let rel_out = case.command(&["build", "--release", &file, "-o", &program]);
        let rel_err = lines(&rel_out.stderr);
        if !rel_err.contains("LLVM compiler unavailable")
            || std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_some()
        {
            assert!(rel_out.status.success(), "{name} release build:\n{rel_err}");
            let rel_exec = Command::new(&program)
                .current_dir(&case.dir)
                .output()
                .unwrap();
            let rel_text = format!("{}{}", lines(&rel_exec.stdout), lines(&rel_exec.stderr));
            assert!(!rel_exec.status.success(), "{name} release:\n{rel_text}");
            assert!(rel_text.contains(code), "{name} release:\n{rel_text}");
            assert!(
                rel_text.contains("stdlib/std/par.avo:"),
                "{name} release:\n{rel_text}"
            );
            assert!(rel_text.contains(main_site), "{name} release:\n{rel_text}");
        }

        let wasm = case.path("case.wasm");
        let wasm_build = case.command(&["build", "--target=wasm32-wasip2", &file, "-o", &wasm]);
        assert!(
            wasm_build.status.success(),
            "{name} wasm build:\n{}{}",
            lines(&wasm_build.stdout),
            lines(&wasm_build.stderr)
        );
        let component = case.path("case.component.wasm");
        let target_wasm = if Path::new(&component).exists() {
            &component
        } else {
            &wasm
        };
        match Command::new("wasmtime")
            .args(["run", "-C", "cache=n", target_wasm])
            .current_dir(&case.dir)
            .output()
        {
            Ok(wasm_out) => {
                let wasm_text = format!("{}{}", lines(&wasm_out.stdout), lines(&wasm_out.stderr));
                assert!(!wasm_out.status.success(), "{name} wasm:\n{wasm_text}");
                assert!(wasm_text.contains(code), "{name} wasm:\n{wasm_text}");
                assert!(
                    wasm_text.contains("stdlib/std/par.avo:"),
                    "{name} wasm:\n{wasm_text}"
                );
                assert!(
                    wasm_text.contains("(called from ") && wasm_text.contains(main_site),
                    "{name} wasm:\n{wasm_text}"
                );
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                assert!(
                    std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
                    "AVOCET_REQUIRE_WASMTIME is set, but `wasmtime` is unavailable: {err}"
                );
            }
            Err(err) => panic!("failed to invoke wasmtime for {name}: {err}"),
        }
    }
}

/// Nested `std -> std` calls and `async` `std` bodies that trap after resuming from `await`
/// preserve the originating user call site across `test`, `run`, and `build`.
fn std_body_nested_and_async_resume_traps_report_locations() {
    let cases = [
        (
            "std_body_nested_dot",
            "use std.par\n\npub fn main() {\n    let _ = par.test_nested_dot([1.0], [2.0, 3.0])\n}\n\ntest \"nested\" {\n    let _ = par.test_nested_dot([1.0], [2.0, 3.0])\n}\n",
            "E3012",
            "case.avo:4:13",
            "case.avo:8:13",
            "stdlib/std/par.avo:49:5",
        ),
        (
            "std_body_async_resume",
            "use std.par\n\npub async fn main() {\n    let _ = await par.test_async_overflow(9223372036854775807)\n}\n\ntest \"async resume\" {\n    let _ = await par.test_async_overflow(9223372036854775807)\n}\n",
            "E3021",
            "case.avo:4:19",
            "case.avo:8:19",
            "stdlib/std/par.avo:",
        ),
    ];

    for (name, source, code, main_site, test_site, std_site) in cases {
        let case = Case::new(name);
        let file = case.path("case.avo");
        fs::write(&file, source).unwrap();

        let test_out = case.command(&["test", &file]);
        let test_text = format!("{}{}", lines(&test_out.stdout), lines(&test_out.stderr));
        assert!(!test_out.status.success(), "{name} test:\n{test_text}");
        assert!(test_text.contains(code), "{name} test:\n{test_text}");
        assert!(test_text.contains(test_site), "{name} test:\n{test_text}");
        assert!(test_text.contains(std_site), "{name} test:\n{test_text}");

        let run_out = case.command(&["run", &file]);
        let run_text = format!("{}{}", lines(&run_out.stdout), lines(&run_out.stderr));
        assert!(!run_out.status.success(), "{name} run:\n{run_text}");
        assert!(run_text.contains(code), "{name} run:\n{run_text}");
        assert!(run_text.contains(main_site), "{name} run:\n{run_text}");
        assert!(run_text.contains(std_site), "{name} run:\n{run_text}");

        let program = case.path(if cfg!(windows) { "case.exe" } else { "case" });
        let build_out = case.command(&["build", &file, "-o", &program]);
        assert!(
            build_out.status.success(),
            "{name} build:\n{}{}",
            lines(&build_out.stdout),
            lines(&build_out.stderr)
        );
        let exec_out = Command::new(&program)
            .current_dir(&case.dir)
            .output()
            .unwrap();
        let exec_text = format!("{}{}", lines(&exec_out.stdout), lines(&exec_out.stderr));
        assert!(!exec_out.status.success(), "{name} exec:\n{exec_text}");
        assert!(exec_text.contains(code), "{name} exec:\n{exec_text}");
        assert!(exec_text.contains(main_site), "{name} exec:\n{exec_text}");
        assert!(exec_text.contains(std_site), "{name} exec:\n{exec_text}");

        let rel_out = case.command(&["build", "--release", &file, "-o", &program]);
        let rel_err = lines(&rel_out.stderr);
        if !rel_err.contains("LLVM compiler unavailable")
            || std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_some()
        {
            assert!(rel_out.status.success(), "{name} release build:\n{rel_err}");
            let rel_exec = Command::new(&program)
                .current_dir(&case.dir)
                .output()
                .unwrap();
            let rel_text = format!("{}{}", lines(&rel_exec.stdout), lines(&rel_exec.stderr));
            assert!(!rel_exec.status.success(), "{name} release:\n{rel_text}");
            assert!(rel_text.contains(code), "{name} release:\n{rel_text}");
            assert!(rel_text.contains(main_site), "{name} release:\n{rel_text}");
            assert!(rel_text.contains(std_site), "{name} release:\n{rel_text}");
        }

        if name == "std_body_nested_dot" {
            let wasm = case.path("case.wasm");
            let wasm_build = case.command(&["build", "--target=wasm32-wasip2", &file, "-o", &wasm]);
            assert!(
                wasm_build.status.success(),
                "{name} wasm build:\n{}{}",
                lines(&wasm_build.stdout),
                lines(&wasm_build.stderr)
            );
            let component = case.path("case.component.wasm");
            let target_wasm = if Path::new(&component).exists() {
                &component
            } else {
                &wasm
            };
            match Command::new("wasmtime")
                .args(["run", "-C", "cache=n", target_wasm])
                .current_dir(&case.dir)
                .output()
            {
                Ok(wasm_out) => {
                    let wasm_text =
                        format!("{}{}", lines(&wasm_out.stdout), lines(&wasm_out.stderr));
                    assert!(!wasm_out.status.success(), "{name} wasm:\n{wasm_text}");
                    assert!(wasm_text.contains(code), "{name} wasm:\n{wasm_text}");
                    assert!(wasm_text.contains(main_site), "{name} wasm:\n{wasm_text}");
                    assert!(wasm_text.contains(std_site), "{name} wasm:\n{wasm_text}");
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    assert!(
                        std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
                        "AVOCET_REQUIRE_WASMTIME is set, but `wasmtime` is unavailable: {err}"
                    );
                }
                Err(err) => panic!("failed to invoke wasmtime for {name}: {err}"),
            }
        }
    }
}

/// The contracts are part of the checks of the library: a clause that reads something else than
/// its parameters, or has an effect, is an error there.
fn the_library_is_checked() {
    install_development_catalog(library()).expect("the library is not in use yet");
    let problems = contract_problems();
    assert!(problems.is_empty(), "{problems:#?}");
}

const TESTS: &[(&str, fn())] = &[
    ("met_contracts_change_nothing", met_contracts_change_nothing),
    (
        "an_unmet_requires_stops_before_the_call",
        an_unmet_requires_stops_before_the_call,
    ),
    (
        "a_false_ensures_stops_after_the_call",
        a_false_ensures_stops_after_the_call,
    ),
    (
        "a_trap_in_a_clause_keeps_its_code",
        a_trap_in_a_clause_keeps_its_code,
    ),
    (
        "clauses_leave_ownership_alone",
        clauses_leave_ownership_alone,
    ),
    (
        "async_contracts_follow_the_task",
        async_contracts_follow_the_task,
    ),
    (
        "a_call_cancelled_while_it_waits_is_not_judged",
        a_call_cancelled_while_it_waits_is_not_judged,
    ),
    ("a_report_points_at_the_call", a_report_points_at_the_call),
    (
        "std_body_ensures_and_internal_traps_report_locations",
        std_body_ensures_and_internal_traps_report_locations,
    ),
    (
        "std_body_nested_and_async_resume_traps_report_locations",
        std_body_nested_and_async_resume_traps_report_locations,
    ),
    ("the_library_is_checked", the_library_is_checked),
];

/// Lists and runs the tests as the standard harness does, for `cargo test` and nextest.
fn main() -> ExitCode {
    if std::env::var_os(AS_COMMAND).is_some() {
        install_development_catalog(library()).expect("the library is not in use yet");
        return cli::main();
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    if has("--list") {
        // No test is ignored.
        for (name, _) in TESTS.iter().filter(|_| !has("--ignored")) {
            println!("{name}: test");
        }
        return ExitCode::SUCCESS;
    }
    let filters: Vec<&String> = args.iter().filter(|arg| !arg.starts_with('-')).collect();
    let selected = TESTS.iter().filter(|(name, _)| {
        !has("--ignored")
            && (filters.is_empty()
                || filters.iter().any(|filter| {
                    if has("--exact") {
                        name == filter
                    } else {
                        name.contains(filter.as_str())
                    }
                }))
    });
    let running: Vec<_> = selected
        .map(|&(name, test)| (name, std::thread::spawn(test)))
        .collect();
    let mut failed = false;
    for (name, test) in running {
        let ok = test.join().is_ok();
        println!("test {name} ... {}", if ok { "ok" } else { "FAILED" });
        failed |= !ok;
    }
    ExitCode::from(if failed { 101 } else { 0 })
}
