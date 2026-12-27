#![cfg(feature = "mlir")]
//! Fields, elements and Map entries passed as `mut` arguments: the call updates that place only,
//! on every backend.
use std::{fs, path::PathBuf, process::Command};

const PLACES: &str = r#"
struct P { x: i64, y: i64 }
struct N { a: u8, b: i16, f: f32, ok: bool }
struct R { name: str, tags: [str], p: P, t: (i64, str) }
struct T {
    c: i64
    invariant c >= 0
}
struct H { t: T, m: {str: P} }

impl P {
    fn add(mut self, other: mut i64) {
        self.x += other
        other += 1
    }
}

fn swap(a: mut i64, b: mut i64) {
    let t = a
    a = b
    b = t
}
fn swap_p(a: mut P, b: mut P) {
    let t = a
    a = b
    b = t
}
fn swap_s(a: mut str, b: mut str) {
    let t = a
    a = b
    b = t
}
fn u(a: mut u8) { a += u8(5) }
fn s(a: mut i16) { a = i16(-300) }
fn f(a: mut f32) { a = f32(2.5) }
fn no(a: mut bool) { a = not a }
fn add(xs: mut [str], v: str) { xs.push(v + "!") }
fn pick(log: mut [i64], i: i64) -> i64 {
    log.push(i)
    return i
}
fn step(i: mut i64) -> i64 {
    i += 1
    return i
}
fn two(a: mut i64, b: i64) { a += b * 100 }
fn heads(xs: mut [i64]) { xs[0] += 1000 }
fn opt(o: mut i64?) { o = 9 }
fn opts(o: mut str?) { o = "z" }

fn scalars() {
    let mut n = N { a: 1, b: 2, f: 0.5, ok: true }
    u(n.a)
    s(n.b)
    f(n.f)
    no(n.ok)
    println("{n.a} {n.b} {n.f == f32(2.5)} {n.ok}")
    let mut bs = [u8(1), u8(2), u8(3)]
    u(bs[1])
    println("{bs[0]} {bs[1]} {bs[2]}")
    let mut fs = [true, false]
    no(fs[0])
    println("{fs[0]} {fs[1]}")
    let mut t = (1, 2)
    swap(t.0, t.1)
    println("{t.0} {t.1}")
}

fn heap() {
    let mut r = R { name: "ab" + "c", tags: ["q"], p: P { x: 1, y: 2 }, t: (7, "s") }
    let keep = r
    let mut names = ["n" + "0", "n" + "1"]
    swap_s(r.name, names[1])
    swap_s(r.t.1, r.tags[0])
    add(r.tags, "w")
    swap(r.p.x, r.t.0)
    println("{r.name} {r.tags[0]} {r.tags[1]} {r.p.x} {r.t.0} {r.t.1} {names[1]}")
    println("{keep.name} {keep.tags.len} {keep.tags[0]} {keep.p.x} {keep.t.0} {keep.t.1}")
    let mut ps = [P { x: 1, y: 2 }, P { x: 3, y: 4 }]
    let old_ps = ps
    swap_p(ps[0], ps[1])
    ps[0].add(ps[1].y)
    println("{ps[0].x} {ps[0].y} {ps[1].x} {ps[1].y} {old_ps[0].x} {old_ps[1].y}")
    let mut g = [[1, 2], [3]]
    let g0 = g
    heads(g[1])
    println("{g[1][0]} {g0[1][0]} {g[0][0]}")
}

fn dynamic(i: i64, j: i64) {
    let mut ps = [P { x: 1, y: 2 }, P { x: 3, y: 4 }]
    swap(ps[i].x, ps[j].y)
    println("{ps[0].x} {ps[0].y} {ps[1].x} {ps[1].y}")
}

fn order() {
    let mut log: [i64] = []
    let mut xs = [10, 20, 30]
    let mut ps = [P { x: 1, y: 2 }, P { x: 3, y: 4 }]
    swap(ps[pick(log, 1)].x, ps[pick(log, 0)].y)
    println("{log[0]} {log[1]} {log.len} {ps[0].y} {ps[1].x}")
    let mut i = 0
    two(xs[i], step(i))
    println("{xs[0]} {xs[1]} {i}")
}

fn maps() {
    let mut m = {"a": P { x: 1, y: 2 }, "b": P { x: 3, y: 4 }}
    let m0 = m
    swap(m["a"].x, m["a"].y)
    swap_p(m["a"], m["b"])
    println("{m["a"].x} {m["a"].y} {m["b"].x} {m["b"].y} {m0["a"].x} {m0["b"].x}")
    let mut k = {"n": 1}
    two(k["n"], 3)
    let mut l = {"l": [1, 2]}
    heads(l["l"])
    println("{k["n"]} {l["l"][0]}")
    let mut h = H { t: T { c: 1 }, m: {"z": P { x: 5, y: 6 }} }
    two(h.t.c, 2)
    two(h.m["z"].y, 1)
    println("{h.t.c} {h.m["z"].x} {h.m["z"].y}")
}

struct O { a: i64?, b: str? }
fn options() {
    let mut o = O { a: none, b: "q" }
    opt(o.a)
    opts(o.b)
    println("{o.a ?? 0} {o.b ?? "-"}")
}

fn repeat() {
    let mut ps = [P { x: 1, y: 2 }, P { x: 3, y: 4 }]
    let mut names = ["a", "b"]
    for i in 0..101 {
        swap(ps[0].x, ps[1].y)
        swap_p(ps[0], ps[1])
        swap_s(names[0], names[1])
    }
    println("{ps[0].x} {ps[0].y} {ps[1].x} {ps[1].y} {names[0]}")
}

pub fn cases() {
    scalars()
    heap()
    dynamic(0, 1)
    dynamic(1, 1)
    order()
    maps()
    options()
    repeat()
}
"#;

const NESTED: &str = r#"
struct P { x: i64, y: i64 }
struct Q { a: P, b: P, s: str, l: [[i64]] }
fn swap_p(a: mut P, b: mut P) {
    let t = a
    a = b
    b = t
}
fn swap(a: mut i64, b: mut i64) {
    let t = a
    a = b
    b = t
}
fn fresh(p: mut P) { p = P { x: p.y, y: p.x } }
fn name(s: mut str, n: i64) -> i64 {
    s = s + "{n}"
    return s.len
}
fn put(l: mut [i64], v: i64) { l.push(v) }
fn selected(points: mut [P], left: i64, right: i64) {
    swap(points[left].x, points[right].y)
}
fn through(q: mut Q) -> i64 {
    fresh(q.a)
    put(q.l[1], 5)
    return name(q.s, 7) + name(q.s, 8)
}
fn literal() {
    let mut q = Q { a: P { x: 1, y: 2 }, b: P { x: 3, y: 4 }, s: "s", l: [[1], [2]] }
    swap_p(q.a, q.b)
    fresh(q.b)
    println("{q.a.x} {q.a.y} {q.b.x} {q.b.y}")
    let n = through(q)
    println("{n} {q.s} {q.a.x} {q.l[1].len} {q.l[0].len}")
    let mut t = (P { x: 1, y: 2 }, (3, "x"))
    fresh(t.0)
    let k = name((t.1).1, 1)
    println("{t.0.x} {(t.1).1} {k}")
}
fn loops() {
    let mut total = 0
    for i in 0..5 {
        let mut p = P { x: i, y: 1 }
        let mut xs = [i, 10]
        swap(p.x, xs[1])
        if i > 2 {
            swap(p.y, xs[0])
        }
        total += p.x * 100 + p.y + xs[1]
    }
    println("{total}")
}
struct M { m: {str: {str: [i64]}}, n: i64 }
fn deep() {
    let mut a = M { m: {"a": {"b": [1]}}, n: 0 }
    let b = a
    put(a.m["a"]["b"], 2)
    let mut two = {"p": P { x: 1, y: 2 }}
    swap(two["p"].x, two["p"].y)
    println("{a.m["a"]["b"].len} {b.m["a"]["b"].len} {two["p"].x} {two["p"].y}")
}
pub fn cases() {
    literal()
    loops()
    deep()
    let mut ps = [P { x: 1, y: 2 }, P { x: 3, y: 4 }]
    selected(ps, 1, 0)
    println("{ps[0].y} {ps[1].x}")
}
"#;

const GENERIC: &str = r#"
struct B { a: i64, b: str, c: str }
fn swap<T>(a: mut T, b: mut T) {
    let t = a
    a = b
    b = t
}
fn step(n: mut i64) -> Result<i64, str> {
    n += 1
    if n > 3 {
        return Err("big")
    }
    return Ok(n)
}
fn run(b: mut B) -> Result<i64, str> {
    let x = step(b.a)?
    let y = step(b.a)?
    return Ok(x * 10 + y)
}
pub fn main() {
    let mut b = B { a: 1, b: "x" + "1", c: "y" + "2" }
    swap(b.b, b.c)
    println("{b.b} {b.c}")
    match run(b) {
        Ok(v) => println("{v}")
        Err(e) => println(e)
    }
    match run(b) {
        Ok(v) => println("{v}")
        Err(e) => println(e)
    }
    println("{b.a}")
}
"#;

/// A value argument keeps the value its variable had when the call also updates that variable.
const VALUE_ARGUMENTS: &str = r#"
struct V { name: str, tags: [str] }
fn f(a: mut str, b: str) {
    a = "new" + "one"
    println("{a} {b}")
}
fn g(a: mut [str], b: [str]) {
    a = ["k" + "k"]
    println("{a[0]} {b[0]}")
}
fn h(a: mut V, b: str) {
    a = V { name: "o" + "o", tags: [] }
    println("{a.name} {b}")
}
fn replaced() {
    let mut s = "ab" + "cd"
    f(s, s)
    let mut xs = ["p" + "q"]
    g(xs, xs)
    let mut r = V { name: "nn" + "mm", tags: ["t" + "u"] }
    f(r.name, r.name)
    f(r.tags[0], r.tags[0])
    h(r, r.name)
}

struct R { name: str, xs: [i64] }
impl R {
    fn take(mut self, other: R, n: [i64]) {
        self.xs.push(9)
        self.name = other.name + "{n.len}"
        self = R { name: self.name + "!", xs: [] }
        println("{self.xs.len} {other.xs.len} {other.name} {n.len} {n[0]}")
    }
}
fn both(a: mut [i64], b: [i64]) {
    a[0] = 5
    a.push(1)
    println("{a[0]} {a.len} {b[0]} {b.len}")
}
fn inner(a: mut [i64], b: R) {
    a = [a[0] + 1]
    println("{a[0]} {b.xs[0]} {b.xs.len}")
}
fn entry(m: mut {str: str}, v: str) {
    m["a"] = "new" + v
    println("{m["a"]} {v}")
}
fn opt(a: mut [str]?, b: [str]?) {
    a = none
    match b {
        Some(v) => println(v[0])
        none => println("none")
    }
}
pub fn cases() {
    replaced()
    let mut xs = [1, 2]
    both(xs, xs)
    let mut r = R { name: "a" + "b", xs: [1, 2, 3] }
    inner(r.xs, r)
    r.take(r, r.xs)
    println("{r.name} {r.xs.len}")
    let mut m = {"a": "x" + "y"}
    entry(m, m["a"])
    for i in 0..3 {
        let mut ys = [i, 2]
        both(ys, ys)
    }
    let mut o: [str]? = Some(["p" + "q"])
    opt(o, o)
}
"#;

/// The place is located first, and checked and read after the other arguments; a failed check
/// makes no call.
const OUT_OF_RANGE: &str = r#"
struct P { x: i64, y: i64 }

fn field(a: mut i64, b: i64) {
    println("called")
}

fn element(a: mut P, b: i64) {
    println("called")
}

fn say(i: i64) -> i64 {
    println("arg {i}")
    return i
}

pub fn main() {
    let mut ps = [P { x: 1, y: 2 }]
    CALL
}
"#;

fn run(command: &mut Command) -> (bool, String, String) {
    let output = command.output().unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_mut_place_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs `source` on the JIT, Debug, LLVM Release and WASM: `(backend, success, stdout, stderr)`.
fn on_every_backend(name: &str, source: &str) -> Vec<(&'static str, bool, String, String)> {
    let dir = temp_dir(name);
    let file = dir.join("case.avo");
    fs::write(&file, source).unwrap();
    let mut results = Vec::new();
    let (ok, out, err) = run(avocet().arg("run").arg(&file));
    results.push(("jit", ok, out, err));
    for (backend, arg) in [("debug", None), ("release", Some("--release"))] {
        let exe = dir.join(format!("{backend}{}", std::env::consts::EXE_SUFFIX));
        let mut build = avocet();
        build.arg("build").args(arg).arg("-o").arg(&exe).arg(&file);
        let (ok, _, err) = run(&mut build);
        assert!(ok, "{backend}: {err}");
        let (ok, out, err) = run(&mut Command::new(&exe));
        results.push((backend, ok, out, err));
    }
    let wasm = dir.join("case.wasm");
    let (ok, _, err) = run(avocet()
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&wasm)
        .arg(&file));
    assert!(ok, "wasm: {err}");
    let (ok, out, err) = run(Command::new("wasmtime")
        .args(["run", "-C", "cache=n"])
        .arg(&wasm));
    results.push(("wasm", ok, out, err));
    fs::remove_dir_all(dir).unwrap();
    results
}

fn assert_output(name: &str, source: &str, expected: &[&str]) {
    for (backend, ok, out, err) in on_every_backend(name, source) {
        assert!(ok, "{backend}: {err}");
        assert_eq!(out.lines().collect::<Vec<_>>(), expected, "{backend}");
    }
}

fn check(name: &str, source: &str) -> (bool, String) {
    let dir = temp_dir(name);
    fs::write(dir.join("u.h"), "void update(long long *a);\n").unwrap();
    let file = dir.join("case.avo");
    fs::write(&file, source).unwrap();
    let (ok, out, err) = run(avocet().arg("check").arg(&file));
    fs::remove_dir_all(dir).unwrap();
    (ok, out + &err)
}

#[test]
fn fields_elements_and_entries_are_updated_in_place() {
    let source = format!("{PLACES}\npub fn main() {{\n    cases()\n}}\n");
    assert_output(
        "places",
        &source,
        &[
            "6 -300 true false",
            "1 7 3",
            "false false",
            "2 1",
            "n1 s w! 7 1 q abc",
            "abc 1 q 1 7 s",
            "5 4 1 3 1 4",
            "1003 3 1",
            "4 2 3 1",
            "1 2 4 3",
            "1 0 2 3 2",
            "110 20 1",
            "3 4 2 1 1 3",
            "301 1001",
            "201 5 106",
            "9 z",
            "3 1 4 2 b",
        ],
    );
}

#[test]
fn nested_places_and_literal_roots_are_updated_in_place() {
    let source = format!("{NESTED}\npub fn main() {{\n    cases()\n}}\n");
    assert_output(
        "nested",
        &source,
        &["3 4 2 1", "5 s78 4 2 1", "2 x1 2", "5020", "2 1 2 1", "3 2"],
    );
}

#[test]
fn value_arguments_keep_their_value_while_the_call_updates_the_variable() {
    let source = format!("{VALUE_ARGUMENTS}\npub fn main() {{\n    cases()\n}}\n");
    assert_output(
        "values",
        &source,
        &[
            "newone abcd",
            "kk pq",
            "newone nnmm",
            "newone tu",
            "oo newone",
            "5 3 1 2",
            "2 1 3",
            "0 1 ab 1 2",
            "ab1! 0",
            "newxy xy",
            "5 3 0 2",
            "5 3 1 2",
            "5 3 2 2",
            "pq",
        ],
    );
}

#[test]
fn generic_and_failing_calls_keep_their_updates() {
    assert_output("generic", GENERIC, &["y2 x1", "23", "big", "4"]);
}

#[test]
fn updates_neither_leak_nor_free_twice() {
    for (name, source) in [
        ("audit", PLACES),
        ("audit_nested", NESTED),
        ("audit_values", VALUE_ARGUMENTS),
    ] {
        let dir = temp_dir(name);
        let file = dir.join("case.avo");
        fs::write(
            &file,
            format!("{source}\ntest \"cases\" {{\n    cases()\n}}\n"),
        )
        .unwrap();
        let (ok, out, err) = run(avocet()
            .arg("test")
            .arg(&file)
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1"));
        assert!(ok && out.contains("1 passed"), "{name}: {out}{err}");
        fs::remove_dir_all(dir).unwrap();
    }
}

fn assert_traps_after_the_arguments(name: &str, call: &str) {
    let source = OUT_OF_RANGE.replace("CALL", call);
    for (backend, ok, out, err) in on_every_backend(name, &source) {
        assert!(!ok, "{backend}");
        assert_eq!(out, "arg 3\narg 4\n", "{backend}");
        assert!(err.contains("E3023"), "{backend}: {err}");
    }
}

#[test]
fn a_field_out_of_range_traps_after_the_other_arguments() {
    assert_traps_after_the_arguments("oob_field", "field(ps[say(3)].x, say(4))");
}

#[test]
fn an_element_out_of_range_traps_after_the_other_arguments() {
    assert_traps_after_the_arguments("oob_element", "element(ps[say(3)], say(4))");
}

#[test]
fn an_updated_field_is_checked_against_the_invariant() {
    let dir = temp_dir("invariant");
    let file = dir.join("case.avo");
    fs::write(
        &file,
        "struct T {\n    c: i64\n    invariant c >= 0\n}\nfn set(a: mut i64, v: i64) {\n    a = v\n}\npub fn main() {\n    let mut t = T { c: 1 }\n    set(t.c, 2)\n    println(\"{t.c}\")\n    set(t.c, -5)\n    println(\"unreachable\")\n}\n",
    )
    .unwrap();
    for release in [None, Some("--release")] {
        let (ok, out, err) = run(avocet().arg("run").args(release).arg(&file));
        assert!(!ok, "{release:?}");
        assert_eq!(out, "2\n", "{release:?}");
        assert!(err.contains("E3014"), "{release:?}: {err}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn overlapping_and_foreign_places_are_rejected() {
    let shared = "struct P { x: i64, y: i64 }\nfn a(p: mut P, x: mut i64) {}\nfn l(p: mut [i64], x: mut i64) {}\nfn s(x: mut i64, y: mut i64) {}\nfn f(i: i64, j: i64) {\n    let mut p = P { x: 1, y: 2 }\n    let mut xs = [1, 2]\n    let mut m = {\"a\": 1}\n    let mut ps = [P { x: 1, y: 2 }]\n    let q = P { x: 1, y: 2 }\n    CALL\n}\npub fn main() {\n    f(0, 0)\n}\n";
    for (i, (call, code)) in [
        ("s(p.x, p.x)", "E2041"),
        ("a(p, p.x)", "E2041"),
        ("l(xs, xs[0])", "E2041"),
        ("s(xs[i], xs[j])", "E2041"),
        ("s(ps[i].x, ps[j].x)", "E2041"),
        ("s(m[\"a\"], m[\"a\"])", "E2041"),
        ("s(q.x, p.y)", "E2042"),
    ]
    .into_iter()
    .enumerate()
    {
        let (ok, out) = check(&format!("overlap{i}"), &shared.replace("CALL", call));
        assert!(!ok && out.contains(code), "{call}: {out}");
    }
    let (ok, out) = check(
        "foreign",
        "use c \"u.h\" as c\nstruct A { x: i64 }\nfn main() {\n    let mut a = A { x: 1 }\n    ffi { c.update(ffi.addr_of(a.x)) }\n}\n",
    );
    assert!(
        !ok && out.contains("E4017") && out.contains("non-local mutable arguments"),
        "{out}"
    );
}
