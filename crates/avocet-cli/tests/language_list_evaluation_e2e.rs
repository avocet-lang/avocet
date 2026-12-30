//! The evaluation contract of list operations (RFC-0017): the closure is called for each element
//! in list order, one call after another, and no call follows the one that decides the result.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn text(output: &Output) -> (bool, String) {
    let text = [&output.stdout[..], &output.stderr[..]].concat();
    (
        output.status.success(),
        String::from_utf8_lossy(&text).replace("\r\n", "\n"),
    )
}

fn avocet(args: &[&str], file: &Path) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(args)
        .arg(file)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap();
    text(&output)
}

fn case(name: &str, source: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "avocet_list_evaluation_{name}_{}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("case.avo");
    fs::write(&file, source).unwrap();
    (dir, file)
}

/// Runs `source` with the JIT, as a Debug and a Release program and, if `wasm`, in Wasmtime.
/// Each has to print `expected`, and to succeed unless `trap` is part of its error output.
fn check(name: &str, source: &str, expected: &str, trap: Option<&str>, wasm: bool) {
    let (dir, file) = case(name, source);
    let program = dir.join("case.exe");
    let module = dir.join("case.wasm");
    let build = |args: &[&str], out: &Path| {
        let args = [args, &["-o", out.to_str().unwrap()]].concat();
        let (ok, text) = avocet(&args, &file);
        assert!(ok, "{name} {args:?}: {text}");
    };
    let judge = |backend: &str, (ok, text): (bool, String)| {
        assert_eq!(ok, trap.is_none(), "{name} {backend}: {text}");
        assert!(text.starts_with(expected), "{name} {backend}: {text}");
        let rest = &text[expected.len()..];
        assert!(
            rest.contains(trap.unwrap_or("")) && (trap.is_some() || rest.is_empty()),
            "{name} {backend}: {text}"
        );
    };
    judge("jit", avocet(&["run"], &file));
    build(&["build"], &program);
    let output = Command::new(&program)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap();
    judge("debug", text(&output));
    let release = avocet(&["run", "--release"], &file);
    if !release.1.contains("LLVM compiler unavailable")
        || std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_some()
    {
        judge("release", release);
    }
    if wasm {
        build(&["build", "--target=wasm32-wasip2"], &module);
        let available = Command::new("wasmtime")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success());
        assert!(
            available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
            "Wasmtime CLI is required"
        );
        if available {
            let output = Command::new("wasmtime")
                .args(["run", "-C", "cache=n"])
                .arg(&module)
                .output()
                .unwrap();
            // Wasmtime reports a trap in its own words.
            let (ok, text) = text(&output);
            assert_eq!(ok, trap.is_none(), "{name} wasm: {text}");
            assert!(text.starts_with(expected), "{name} wasm: {text}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

/// Every operation with the calls it makes, for a closure written inline and a closure value.
#[test]
fn calls_follow_the_list_and_stop_with_the_result() {
    let mut source = String::new();
    let mut main = String::new();
    let mut expected = String::new();
    let mut add = |name: &str, call: &str, show: &str, cases: &[(&str, i64, &str, &str)]| {
        for (kind, bind, f) in [("inline", "", "F"), ("value", "    let f = G\n", "f")] {
            let params = if name == "fold" {
                "s: str, x: i64"
            } else {
                "x: i64"
            };
            let body = match name {
                "map" => "\"m{x}\"",
                "fold" => "s + \"{x}\"",
                "all" => "x != k",
                _ => "x == k",
            };
            let body = format!("{{ print(\"{{x}} \")\n {body} }}");
            let inline = format!(
                "|{}| {body}",
                params.replace(": str", "").replace(": i64", "")
            );
            source += &format!(
                "fn {name}_{kind}(xs: [i64], k: i64) -> str {{\n{}    let r = {}\n    return {show}\n}}\n",
                bind.replace('G', &format!("|{params}| {body}")),
                call.replace('F', if f == "F" { &inline } else { f }),
            );
            for (list, k, calls, result) in cases {
                main += &format!("    println({name}_{kind}({list}, {k}))\n");
                expected += &format!("{calls}{result}\n");
            }
        }
    };
    let whole = "3 1 3 2 ";
    add(
        "map",
        "xs.map(F)",
        "r.join(\",\")",
        &[("[3, 1, 3, 2]", 0, whole, "m3,m1,m3,m2"), ("[]", 0, "", "")],
    );
    add(
        "filter",
        "xs.filter(F)",
        "r.map(|x| \"{x}\").join(\",\")",
        &[("[3, 1, 3, 2]", 3, whole, "3,3"), ("[]", 3, "", "")],
    );
    add(
        "count",
        "xs.count(F)",
        "\"{r}\"",
        &[("[3, 1, 3, 2]", 3, whole, "2"), ("[]", 3, "", "0")],
    );
    add(
        "fold",
        "xs.fold(\"-\", F)",
        "r",
        &[("[3, 1, 3, 2]", 0, whole, "-3132"), ("[]", 0, "", "-")],
    );
    for (name, hit, miss) in [("any", "true", "false"), ("all", "false", "true")] {
        add(
            name,
            &format!("xs.{name}(F)"),
            "\"{r}\"",
            &[
                ("[3, 1, 3, 2]", 3, "3 ", hit),
                ("[3, 1, 3, 2]", 1, "3 1 ", hit),
                ("[3, 1, 3, 2]", 2, whole, hit),
                ("[3, 1, 3, 2]", 9, whole, miss),
                ("[]", 3, "", miss),
            ],
        );
    }
    add(
        "find",
        "xs.find(F)",
        "\"{r ?? -1}\"",
        &[
            ("[3, 1, 3, 2]", 3, "3 ", "3"),
            ("[3, 1, 3, 2]", 1, "3 1 ", "1"),
            ("[3, 1, 3, 2]", 2, whole, "2"),
            ("[3, 1, 3, 2]", 9, whole, "-1"),
            ("[]", 3, "", "-1"),
        ],
    );
    check(
        "calls",
        &format!("{source}fn main() {{\n{main}}}\n"),
        &expected,
        None,
        true,
    );
}

/// An operation is complete when it returns, so a chain finishes each one before the next. It
/// visits the list as it was, whatever the closure does to the variable.
#[test]
fn an_operation_completes_before_the_next_and_keeps_its_source() {
    check(
        "chain",
        r#"fn main() {
    let ys = [1, 2, 3].map(|x| { print("m{x} ")
        x * 2 }).filter(|x| { print("f{x} ")
        x > 2 })
    println("unused {ys.len}")
    println(["a", "b"].map(|s| [1, 2].map(|n| { print("{s}{n} ")
        "{s}{n}" }).join("+")).join(","))

    let mut xs = [1, 2, 3]
    let seen = xs.map(|x| { xs.push(x * 10)
        if x == 1 { xs[1] = 9 }
        x })
    println("{seen.map(|x| "{x}").join(",")} {xs.map(|x| "{x}").join(",")}")
    let mut words = ["a", "b", "c"]
    let hit = words.find(|w| { words.clear()
        w == "b" })
    println("{hit ?? "none"} {words.len}")
}
"#,
        "m1 m2 m3 f2 f4 f6 unused 2\na1 a2 b1 b2 a1+a2,b1+b2\n1,2,3 1,9,3,10,20,30\nb 0\n",
        None,
        true,
    );
}

/// A call sees what the earlier ones did to a `mut` variable of the enclosing function, and the
/// function sees it afterwards, also when the operation stops early.
#[test]
fn updates_of_enclosing_variables_stay() {
    check(
        "updates",
        r#"fn main() {
    let mut n = 0
    let sums = [1, 2, 3].map(|x| { n += x
        n })
    println("{sums.map(|x| "{x}").join(",")} {n}")
    let mut log = ""
    let hit = ["a", "b", "c"].any(|s| { log += s
        log == "ab" })
    println("{hit} {log}")
    let mut seen: [str] = []
    let unique = ["x", "y", "x"].filter(|s| { if seen.contains(s) { return false }
        seen.push(s)
        true })
    println("{unique.join(",")} {seen.len}")
    let mut calls = 0
    let total = [1, 2].fold(0, |t, x| t + [10, 20].fold(0, |u, y| { calls += 1
        u + x * y + calls }))
    println("{total} {calls}")
}
"#,
        "1,3,6 6\ntrue ab\nx,y 2\n100 4\n",
        None,
        true,
    );
}

/// The state of `fold` can be a heap value, also one that a call stores elsewhere.
#[test]
fn fold_owns_its_state() {
    check(
        "fold",
        r#"fn with(xs: [str], x: str) -> [str] {
    let mut ys = xs
    ys.push(x)
    return ys
}

fn main() {
    let start = ["s"]
    let mut stages: [[str]] = []
    let all = ["a", "b"].fold(start, |acc, x| { stages.push(acc)
        with(acc, x) })
    println("{all.join("")} {start.join("")} {stages.map(|s| s.join("")).join(",")}")
    let none_yet: [str] = []
    println("{["a"].fold(none_yet, |acc, x| with(acc, x)).len} {none_yet.len}")
    let empty: [str] = []
    println(empty.fold("kept" + "!", |acc, x| acc + x))
    let counts: {str: i64} = {}
    let m = ["a", "b", "a"].fold(counts, |acc, w| { let mut next = acc
        next[w] = (acc.get(w) ?? 0) + 1
        next })
    println("{m.get("a") ?? 0} {m.get("b") ?? 0} {counts.len}")
}
"#,
        "sab s s,sa\n1 0\nkept!\n2 1 0\n",
        None,
        true,
    );
}

/// An `Err` is a value like any other: no operation stops at it.
#[test]
fn results_do_not_stop_an_operation() {
    check(
        "results",
        r#"fn half(x: i64) -> Result<i64, str> {
    print("{x} ")
    if x % 2 != 0 { return Err("odd {x}") }
    return Ok(x / 2)
}

fn main() {
    let rs = [1, 2, 3].map(|x| half(x))
    println(rs.map(|r| match r { Ok(v) => "{v}", Err(e) => e }).join(","))
    let fs = [4, 5].map(half)
    println("{fs.len}")
}
"#,
        "1 2 3 odd 1,1,odd 3\n4 5 2\n",
        None,
        true,
    );
}

/// A trap ends the program in the call it happens in: no `defer` and no further call runs.
#[test]
fn a_trap_ends_the_program_in_its_call() {
    check(
        "trap",
        r#"fn main() {
    let zero = [1].len - 1
    defer print("outer ")
    let ys = [1, 2, 3].map(|x| {
        defer print("d{x} ")
        print("s{x} ")
        if x == 2 { return x / zero }
        x
    })
    println("{ys.len}")
}
"#,
        "s1 d1 s2 ",
        Some("runtime error"),
        true,
    );
}
