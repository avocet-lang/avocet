//! `return` in a closure written inline in a built-in method ends that call only (RFC-0017), as it
//! does in a closure value.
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
        "avocet_closure_return_{name}_{}",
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

/// The same closure, inline and as a value, gives the same result and runs its `defer`s alike.
#[test]
fn an_inline_closure_returns_like_a_closure_value() {
    let list = "[\"a\", \"bb\", \"ccc\", \"bb\"]";
    let one = "defer print(\"<{x}>\")
        for n in [1, 2] {
            defer print(\"{n}\")
            let found = \"{x}{n}\"
            if n == x.len { return HIT }
        }";
    let shown = |call: &str, show: &str| (call.to_string(), show.to_string());
    let cases: [(&str, &str, String, (String, String)); 9] = [
        (
            "map",
            "x: str",
            format!("{} \"none\"", one.replace("HIT", "found")),
            shown(&format!("{list}.map(F)"), "r.join(\",\")"),
        ),
        (
            "filter",
            "x: str",
            format!("{} false", one.replace("HIT", "found != \"a1\"")),
            shown(&format!("{list}.filter(F)"), "r.join(\",\")"),
        ),
        (
            "count",
            "x: str",
            format!("{} false", one.replace("HIT", "true")),
            shown(&format!("{list}.count(F)"), "\"{r}\""),
        ),
        (
            "any",
            "x: str",
            format!("{} false", one.replace("HIT", "found == \"bb2\"")),
            shown(&format!("{list}.any(F)"), "\"{r}\""),
        ),
        (
            "all",
            "x: str",
            format!("{} true", one.replace("HIT", "found != \"bb2\"")),
            shown(&format!("{list}.all(F)"), "\"{r}\""),
        ),
        (
            "find",
            "x: str",
            format!("{} false", one.replace("HIT", "found == \"bb2\"")),
            shown(&format!("{list}.find(F)"), "r ?? \"none\""),
        ),
        (
            "fold",
            "s: str, x: str",
            format!("{} s", one.replace("HIT", "s + found")),
            shown(&format!("{list}.fold(\"-\", F)"), "r"),
        ),
        (
            "optional",
            "x: str",
            format!("{} \"none\"", one.replace("HIT", "found")),
            shown(&format!("{list}.first().map(F)"), "r ?? \"\""),
        ),
        (
            "result",
            "x: str",
            format!("{} \"none\"", one.replace("HIT", "found")),
            shown(
                "wrap(\"bb\").map(F).map_err(|e| { if e == \"\" { return \"empty\" }\n e })",
                "match r { Ok(v) => v, Err(e) => e }",
            ),
        ),
    ];
    let mut source = String::from(
        "fn wrap(s: str) -> Result<str, str> {
    if s == \"\" { return Err(s) }
    return Ok(s)
}
",
    );
    let mut main = String::new();
    for (name, params, body, (call, show)) in &cases {
        let names: Vec<_> = params
            .split(", ")
            .map(|p| p.split(':').next().unwrap())
            .collect();
        let inline = call.replace('F', &format!("|{}| {{ {body} }}", names.join(", ")));
        source += &format!(
            "fn {name}_inline() -> str {{
    let r = {inline}
    return {show}
}}
fn {name}_value() -> str {{
    let f = |{params}| {{ {body} }}
    let r = {}
    return {show}
}}
",
            call.replace('F', "f")
        );
        main += &format!(
            "    println(\"\")\n    println(\"{name} \" + {name}_inline())\n    println(\"{name} \" + {name}_value())\n"
        );
    }
    source += &format!("fn main() {{\n{main}}}\n");
    let expected = [
        ("map", "1<a>12<bb>12<ccc>12<bb>", "a1,bb2,none,bb2"),
        ("filter", "1<a>12<bb>12<ccc>12<bb>", "bb,bb"),
        ("count", "1<a>12<bb>12<ccc>12<bb>", "3"),
        ("any", "1<a>12<bb>", "true"),
        ("all", "1<a>12<bb>", "false"),
        ("find", "1<a>12<bb>", "bb"),
        ("fold", "1<a>12<bb>12<ccc>12<bb>", "-a1bb2bb2"),
        ("optional", "1<a>", "a1"),
        ("result", "12<bb>", "bb2"),
    ]
    .map(|(name, log, r)| format!("\n{log}{name} {r}\n{log}{name} {r}\n"))
    .concat();
    check("same", &source, &expected, None, true);
}

/// `return` leaves loops, `match` arms and nested closures, and only the call it is written in.
#[test]
fn a_return_ends_the_call_it_is_written_in() {
    check(
        "nested",
        r#"@inline
fn small(o: i64?) -> i64 {
    return o.map(|v| { if v > 1 { return 2 }
        v }) ?? 0
}

fn main() {
    let xs = [1, 2, 3, 4]
    println(xs.map(|x| {
        let s = xs.fold("", |s, y| { if y > x { return s }
            s + "{y}" })
        if s.len > 2 { return "[" + s + "]" }
        s
    }).join(","))

    let ages = {"b": 4, "c": 5}
    println(["a", "b"].map(|k| {
        for (key, v) in ages { if key == k { return "{key}{v}" } }
        return "-"
    }).join(","))

    println([1, 5, 30].map(|x| {
        let mut i = 0
        while true { i += 1
            if i * i > x { return "{i}" } }
        "?"
    }).join(","))

    println(["hello", "abc"].map(|t| {
        for c in t.chars() { if c == "l" { return "L" + c } }
        t
    }).join(","))

    let some = xs.map(|x| {
        let o: i64? = if x % 2 == 0 { x } else { none }
        match o { Some(v) => { return "s{v}" } none => {} }
        "n{x}"
    })
    println(some.join(","))

    let maybe = xs.map(|x| { if x == 1 { return none }
        let y: i64? = x
        y })
    println(maybe.map(|o| "{o ?? -1}").join(","))

    // Closures that return on every path, with a value and without one.
    println(xs.map(|x| { return "{x * 2}" }).join(","))
    let mut total = 0
    let units = xs.map(|x| { if x == 2 { return }
        total += x })
    println("{total} {units.len}")

    let mut sum = 0
    for i in 0..5 { sum = sum * 10 + small(i) }
    println("{sum} {small(none)}")
}
"#,
        "1,12,[123],[1234]\n-,b4\n2,3,6\nLl,abc\nn1,s2,n3,s4\n-1,2,3,4\n2,4,6,8\n8 4\n1222 0\n",
        None,
        true,
    );
}

#[test]
fn a_comparator_returns_from_one_comparison() {
    check(
        "sort",
        r#"fn main() {
    let xs = [5, 2, 8, 1, 4, 7, 6, 3]
    println(xs.sort_by(|a, b| {
        if a % 2 != b % 2 { return a % 2 < b % 2 }
        for n in 1..9 {
            if a == n { return true }
            if b == n { return false }
        }
        return false
    }).map(|x| "{x}").join(" "))
    let words = ["pear", "fig", "kiwi", "apple", "date"]
    let mut last = ""
    println(words.sort_by(|a, b| {
        let key = a + "!"
        defer { last = key }
        if a.len != b.len { return a.len < b.len }
        return key < b
    }).join(" "))
}
"#,
        "2 4 6 8 1 3 5 7\nfig date kiwi pear apple\n",
        None,
        false,
    );
}

/// A `defer` body has its own scopes: the `defer`s in it run when it ends, a `return` in it
/// replaces the value being returned, and the `defer`s that are left still run.
#[test]
fn defers_run_on_every_way_out_of_a_call() {
    check(
        "defer",
        r#"fn call(xs: [i64]) -> str {
    let mut log = ""
    let ys = xs.map(|x| {
        let s = "a{x}"
        defer { log += s }
        defer {
            defer { log += "n" }
            if x == 2 { return "o" + s }
            log += "k"
        }
        for y in xs {
            defer { log += "." }
            if y == x { return "r{y}" }
        }
        "t"
    })
    return ys.join(",") + " " + log
}

fn replaced() -> str {
    defer print("first ")
    defer { return "b" + "c" }
    defer print("last ")
    return "a" + "d"
}

fn checked(n: i64) -> Result<i64, str> {
    if n > 2 { return Err("big") }
    return Ok(n)
}

fn in_defer(xs: [i64]) -> Result<i64, str> {
    defer print("end ")
    defer {
        let r = xs.map(|x| {
            defer print("d{x} ")
            if x == 1 { return "z" }
            "y"
        })
        print(r.join("") + " ")
    }
    let v = checked(xs.len)?
    return Ok(v)
}

fn main() {
    println(call([1, 2, 3]))
    println(replaced())
    println(match in_defer([1, 2]) { Ok(v) => "ok {v}", Err(e) => e })
    println(match in_defer([1, 2, 3]) { Ok(v) => "ok {v}", Err(e) => e })

    // The value of a call is taken before its `defer`s run.
    let mut n = 7
    println([1, 2].map(|x| { defer { n += x }
        n }).map(|v| "{v}").join(","))
    println([1, 2].map(|x| { defer { n += x }
        if x > 0 { return n }
        0 }).map(|v| "{v}").join(","))
}
"#,
        "r1,oa2,r3 .kna1..na2...kna3\nlast first bc\nd1 d2 zy end ok 2\nd1 d2 d3 zyy end big\n7,8\n10,11\n",
        None,
        true,
    );
}

/// `return` in an `async` block ends the block, and in a call that a cancelled task leaves it
/// does not resume the task.
#[test]
fn returns_work_in_async_code() {
    check(
        "async",
        r#"async fn wait(x: i64) -> i64 {
    await task.sleep_ms(if x == 9 { 600000 } else { 1 })
    return x
}

async fn labels(xs: [i64]) -> str {
    let mut log = ""
    let ys = xs.map(|x| {
        defer { log += "d{x}" }
        let n = await wait(x)
        if n == 2 { return "r{n}" }
        let m = await wait(x * 10)
        "{m}"
    })
    return ys.join(",") + " " + log
}

async fn blocks(xs: [i64]) -> str {
    let ys = xs.map(|x| await async { if x == 1 { return 10 }
        return x })
    return ys.map(|y| "{y}").join(",")
}

async fn cancelled() -> i64 {
    defer print("end ")
    let ys = [1, 9, 3].map(|x| {
        defer print("d{x} ")
        defer { if x == 9 { return "replaced" } }
        let n = await wait(x)
        if n == 1 { return "one" }
        "other"
    })
    print("resumed ")
    return ys.len
}

async fn main() {
    println(await labels([1, 2, 3]))
    println(await blocks([1, 2, 3]))
    let r = await task.timeout(300, || cancelled())
    println(match r { Ok(v) => "ok {v}", Err(_) => "timeout" })
}
"#,
        "10,r2,30 d1d2d3\n10,2,3\nd1 d9 end timeout\n",
        None,
        false,
    );
}

#[test]
fn a_contract_clause_can_use_closures_that_return() {
    check(
        "contract",
        r#"fn has(xs: [i64], k: i64) -> bool
    requires xs.all(|x| { if x == 0 { return true }
        x > 0 })
    ensures result == xs.any(|x| { if x == k { return true }
        return false })
{
    return xs.contains(k)
}

fn main() {
    println(has([1, 0, 2], 2))
    println(has([1, -1], 1))
}
"#,
        "true\n",
        Some("E3012"),
        true,
    );
}

/// `?` in an inline closure stays an error, also where a `return` is allowed.
#[test]
fn a_question_mark_does_not_leave_an_inline_closure() {
    for (name, call) in [
        (
            "map",
            "[\"a\"].map(|s| { if s == \"\" { return 0 }\n p(s)? })",
        ),
        ("payload", "p(\"a\").map(|n| p(\"{n}\")?)"),
    ] {
        let (dir, file) = case(
            name,
            &format!(
                "fn p(s: str) -> Result<i64, str> {{ return Ok(s.len) }}\nfn main() {{\n    let r = {call}\n}}\n"
            ),
        );
        let (ok, text) = avocet(&["check"], &file);
        assert!(!ok && text.contains("error[E4015]"), "{name}: {text}");
        fs::remove_dir_all(dir).unwrap();
    }
}
