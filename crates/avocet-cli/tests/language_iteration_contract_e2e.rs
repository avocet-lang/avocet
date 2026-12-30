//! The contract of `for` loops (RFC-0018): the source is evaluated once and kept as it was, its
//! items are borrowed until they escape, and every exit cleans up in the same order.
mod support;

use support::backends::check;

/// Changing the variable a list came from changes neither the visited items nor their number.
#[test]
fn list_loops_visit_a_snapshot() {
    check(
        "list_loops_visit_a_snapshot",
        r##"
struct Bag {
    items: [str]
    n: i64
}

struct P {
    name: str
    xs: [i64]
}

fn src(tag: str) -> [str] {
    print("{tag};")
    ["a", "b", "c"]
}

fn keep_last(xs: [str]) -> str {
    let mut last = "none"
    for x in xs {
        last = x
    }
    last
}

fn grow(xs: mut [str]) -> i64 {
    let mut n = 0
    for x in xs {
        xs.push(x + "!")
        n += 1
    }
    n * 100 + xs.len
}

fn main() {
    let mut a = ["x1", "x2"]
    let b = a
    for x in a {
        a.push(x + "+")
        a[0] = "changed"
    }
    println(a.join(",") + "|" + b.join(","))
    let mut r = Bag { items: ["p", "q"], n: 0 }
    for x in r.items {
        r.items.push(x + x)
        r.n += 1
    }
    println("{r.n} {r.items.join(",")}")
    let mut grid = [["1", "2"], ["3"]]
    for row in grid {
        grid[0].push("z")
        grid[1] = ["w"]
        println(row.join(""))
    }
    println(grid[0].join("") + grid[1].join(""))
    let mut m = {"k": ["l", "m"]}
    for x in m["k"] {
        m["k"].push(x + "2")
    }
    println(m["k"].join(","))
    for x in m["k"] {
        m = {"k": []}
        print(x)
    }
    println("{m["k"].len}")
    for x in src("once") {
        print(x)
    }
    println("")
    println(keep_last(src("s")))
    let mut g = ["g1", "g2"]
    let gr = grow(g)
    println("{gr} {g.join(",")}")
    let mut ps = [P { name: "n1", xs: [1, 2] }, P { name: "n2", xs: [3] }]
    for p in ps {
        let mut q = p
        q.name = q.name + "'"
        q.xs.push(9)
        ps[0].name = "zz"
        println("{q.name} {p.name} {q.xs.len} {p.xs.len}")
    }
    println(ps[0].name)
    let mut out: [str] = []
    for i in 0..3 {
        for x in src("i{i}") {
            if x != "b" {
                out.push(x + "{i}")
            }
        }
    }
    println(out.join(" "))
    let mut fs: [fn() -> str] = []
    for x in src("clo") {
        fs.push(|| x + "c")
    }
    for f in fs {
        print(f())
    }
    println("")
    let mut cur = ["r1", "r2"]
    let mut held = ""
    for x in cur {
        held = x
        cur = [held + "n"]
    }
    println(held + cur[0])
}
"##,
        r##"changed,x2,x1+,x2+|x1,x2
2 p,q,pp,qq
12
3
12zzw
l,m,l2,m2
lml2m20
once;abc
s;c
204 g1,g2,g1!,g2!
n1' n1 3 2
n2' n2 2 1
zz
i0;i1;i2;a0 c0 a1 c1 a2 c2
clo;acbccc
r2r2n
"##,
        None,
        true,
    );
}

/// The same for maps, whose entries are visited once each, in any order.
#[test]
fn map_loops_visit_a_snapshot() {
    check(
        "map_loops_visit_a_snapshot",
        r##"
fn mk(tag: str) -> {str: str} {
    print("{tag};")
    {"a": "1", "b": "2", "c": "3"}
}

enum Shape {
    Dot
    Line(i64)
    Named(str)
}

fn first(m: {str: str}) -> str {
    for (k, v) in m {
        return k + v
    }
    "none"
}

fn sumopt(m: {i64: i64?}) -> i64 {
    let mut t = 0
    for (k, v) in m {
        t += k + (v ?? 100)
    }
    t
}

fn main() {
    let mut seen: [str] = []
    for (k, v) in mk("M") {
        seen.push(k + v)
    }
    println(srt(seen).join(","))
    let mut m = mk("N")
    let alias = m
    seen = []
    for (k, v) in m {
        m[k + "x"] = v
        let _r = m.remove(k)
        seen.push(k + v)
    }
    println(srt(seen).join(",") + " " + srt(m.keys()).join(",") + " " + srt(alias.keys()).join(","))
    seen = []
    for (k, v) in m {
        m = {}
        seen.push(k + v)
    }
    println(srt(seen).join(",") + " {m.len}")
    seen = []
    for e in alias {
        seen.push(e.0 + e.1)
    }
    println(srt(seen).join(","))
    println("{first({})} {first({"q": "9"})}")
    println("{sumopt({1: none, 2: Some(5)})}")
    let shapes = {"d": Shape.Dot, "l": Shape.Line(4), "n": Shape.Named("nn")}
    let mut t = 0
    let mut names = ""
    for (_, s) in shapes {
        match s {
            Shape.Dot => {
                t += 1
            }
            Shape.Line(n) => {
                t += n
            }
            Shape.Named(x) => {
                names = x
            }
        }
    }
    println("{t} {names}")
    let tup = {true: (1, "one"), false: (0, "zero")}
    let mut z: [str] = []
    for (b, (n, s)) in tup {
        z.push("{b}{n}{s}")
    }
    println(srt(z).join(" "))
    let deep = {"o": {"i1": [1, 2], "i2": [3]}}
    let mut tot = 0
    for (_, inner) in deep {
        for (_, xs) in inner {
            for x in xs {
                tot += x
            }
        }
    }
    println("{tot}")
    let es = alias.enumerate()
    let mut idx = 0
    let mut ks: [str] = []
    for (i, (k, v)) in es {
        idx += i
        ks.push(k + v)
    }
    println("{idx} {srt(ks).join(",")}")
    let mut cnt = 0
    for _ in alias {
        cnt += 1
    }
    println("{cnt}")
    let mut mm = {"k": 1}
    for (k, v) in mm {
        mm[k] = v + 1
        mm[k] += 10
        println("{v} {mm[k]}")
    }
}

fn srt(xs: [str]) -> [str] {
    let mut o: [str] = []
    for x in xs {
        let mut at = o.len
        for (i, y) in o.enumerate() {
            if x.compare(y) < 0 and at == o.len {
                at = i
            }
        }
        o.insert(at, x)
    }
    o
}
"##,
        r##"M;a1,b2,c3
N;a1,b2,c3 ax,bx,cx a,b,c
ax1,bx2,cx3 0
a1,b2,c3
none q9
108
5 nn
false0zero true1one
6
3 a1,b2,c3
3
1 12
"##,
        None,
        true,
    );
}

/// `return` and `?` leave nested loops from the inside out; items stay valid after the loop.
#[test]
fn exits_clean_up_and_items_escape() {
    check(
        "exits_clean_up_and_items_escape",
        r##"
struct Rec {
    name: str
    tags: [str]
}

fn d(s: str) {
    print("[{s}]")
}

fn lst(t: str) -> [str] {
    d("src " + t)
    ["{t}1", "{t}2", "{t}3"]
}

fn find_rec(rs: [Rec], n: str) -> Rec? {
    for r in rs {
        defer d("it " + r.name)
        for t in r.tags {
            defer d("tag " + t)
            if t == n {
                return Some(r)
            }
        }
    }
    none
}

fn nested(m: {str: [str]}) -> str {
    defer d("outer")
    for (k, vs) in m {
        defer d("k")
        for (i, v) in vs.enumerate() {
            defer d("v{i}")
            if i == 1 {
                return k + v
            }
        }
    }
    "no"
}

fn q(xs: [Result<str, str>]) -> Result<i64, str> {
    let mut n = 0
    for x in xs {
        let own = "own{n}"
        defer d(own)
        let v = x?
        n += v.len
    }
    Ok(n)
}

fn qm(m: {str: Result<str, str>}) -> Result<i64, str> {
    let mut n = 0
    for (k, x) in m {
        defer d(k)
        n += x?.len
    }
    Ok(n)
}

fn qe(xs: [str?]) -> str? {
    for (i, x) in xs.enumerate() {
        let v = x?
        if i == 1 {
            return Some(v + "!")
        }
    }
    none
}

fn srcq(r: Result<[str], str>) -> Result<str, str> {
    let mut o = ""
    for x in r? {
        o = o + x
    }
    Ok(o)
}

fn rng(a: i64?, b: i64) -> i64? {
    let mut s = 0
    for i in a?..b {
        if i == 7 {
            return Some(s)
        }
        s += i
    }
    Some(s)
}

fn show(r: Result<i64, str>) {
    match r {
        Ok(v) => {
            println("ok {v}")
        }
        Err(e) => {
            println("err {e}")
        }
    }
}

fn main() {
    let rs = [Rec { name: "a", tags: lst("a") }, Rec { name: "b", tags: lst("b") }]
    println("")
    match find_rec(rs, "b2") {
        Some(r) => {
            println(r.name + r.tags.join(","))
        }
        none => {
            println("none")
        }
    }
    match find_rec(rs, "zz") {
        Some(r) => {
            println(r.name)
        }
        none => {
            println("none")
        }
    }
    println(nested({"k": ["x", "y", "z"]}))
    show(q([Ok("aa"), Err("bad"), Ok("c")]))
    show(q([Ok("aa"), Ok("c")]))
    show(qm({"one": Err("mbad")}))
    show(qm({"one": Ok("four")}))
    println(qe([Some("a"), Some("b"), none]) ?? "none")
    println(qe([Some("a"), none]) ?? "none")
    match srcq(Ok(lst("s"))) {
        Ok(v) => {
            println(v)
        }
        Err(e) => {
            println(e)
        }
    }
    match srcq(Err("nosrc")) {
        Ok(v) => {
            println(v)
        }
        Err(e) => {
            println(e)
        }
    }
    println("{rng(Some(5), 100) ?? -1} {rng(none, 3) ?? -1} {rng(Some(1), 4) ?? -1}")
    // escapes
    let mut keep: [Rec] = []
    let mut byname: {str: Rec} = {}
    let mut last: Rec? = none
    for r in rs {
        keep.push(r)
        byname[r.name] = r
        last = Some(r)
    }
    keep[0].tags.push("new")
    println("{keep[0].tags.len} {rs[0].tags.len} {byname["a"].tags.len}")
    match last {
        Some(r) => {
            println(r.name)
        }
        none => {}
    }
    for Some(v) in [Some("p"), none, Some("q")] {
        print(v)
    }
    println("")
    for (i, Some(v)) in [Some("p"), none, Some("q")].enumerate() {
        print("{i}{v}")
    }
    println("")
    for (a, (b, c)) in [("1", ("2", "3")), ("4", ("5", "6"))] {
        print(a + b + c)
    }
    println("")
    for (k, Some(v)) in ({"z": Some("zz"), "n": none}) {
        print(k + v)
    }
    println("")
    println("")
    let first = lst("t").enumerate().filter(|p| p.0 > 0).map(|p| p.1 + "{p.0}")
    println(first.join(" "))
    for x in lst("i").map(|x| x) {
        print(x)
    }
    println("")
    for x in lst("i").map(|x| x).filter(|x| x != "i2").map(|x| x) {
        print(x)
    }
    println("")
    let same = rs.map(|r| r)
    println("{same.len}")
}
"##,
        r##"[src a][src b]
[tag a1][tag a2][tag a3][it a][tag b1][tag b2][it b]bb1,b2,b3
[tag a1][tag a2][tag a3][it a][tag b1][tag b2][tag b3][it b]none
[v0][v1][k][outer]ky
[own0][own2]err bad
[own0][own2]ok 3
[one]err mbad
[one]ok 4
b!
none
[src s]s1s2s3
nosrc
11 -1 6
4 3 3
b
pq
0p2q
123456
zzz

[src t]t21 t32
[src i]i1i2i3
[src i]i1i3
2
"##,
        None,
        true,
    );
}

/// Sources of other forms, and identity `map`s that are not copied while the source changes.
#[test]
fn other_sources_and_identity_maps() {
    check(
        "other_sources_and_identity_maps",
        r##"
struct B {
    items: [str]
    m: {str: [i64]}
}

fn mk(n: str) -> B {
    print("<{n}>")
    B { items: [n + "1", n + "2"], m: {"k": [1, 2, 3]} }
}

fn each<T>(xs: [T], f: fn(T) -> str) -> str {
    let mut o = ""
    for x in xs {
        o = o + f(x)
    }
    o
}

fn pick(b: bool) -> [str] {
    let ys = ["y"]
    for x in if b {
        mk("p").items
    } else {
        ys
    } {
        return [x]
    }
    []
}

fn main() {
    for x in ["c1"] {
        print(x)
    }
    for x in mk("f").items {
        print(x)
    }
    for x in mk("g").m["k"] {
        print("{x}")
    }
    println("")
    println(pick(true).join("") + pick(false).join(""))
    for x in ({
        let q = ["q1", "q2"]
        q
    }) {
        print(x)
    }
    for x in match Some(["mm"]) {
        Some(v) => v
        none => []
    } {
        print(x)
    }
    println(each([1, 2], |x| "{x},") + each(["s"], |x| x))
    let mut xs = ["a", "b"]
    for x in xs.map(|x| x) {
        xs.push(x + "'")
        xs[0] = "Z"
    }
    println(xs.join(","))
    let r = xs.map(|x| x).fold("", |a, x| {
        xs.push("n")
        a + x
    })
    println("{r} {xs.len}")
    let c = xs.map(|x| x).filter(|x| {
        xs = []
        x != "b"
    }).map(|x| x).count(|x| x == "n")
    println("{c} {xs.len}")
    let mut ms = {"a": ["1"], "b": ["2"]}
    let mut tot = 0
    for (k, vs) in ms {
        for v in vs {
            ms[k].push(v + v)
            tot += ms[k].len
        }
    }
    println("{tot} {ms["a"].join("")}")
    let mut g = [[1.5, 2.5], [3.5]]
    let mut ft = 0.0
    for row in g {
        for v in row {
            g[0][0] = 100.0
            ft += v
        }
    }
    println("{ft == 7.5} {g[0][0] == 100.0}")
    let mut t = ("a", ["l1", "l2"])
    for x in t.1 {
        t.1.push(x)
        t.0 = t.0 + x
    }
    println(t.0 + "{t.1.len}")
    let mut o: [str]? = Some(["o1", "o2"])
    for x in o ?? [] {
        o = none
        print(x)
    }
    println("")

    let units = [(), ()]
    let mut un = 0
    for _u in units {
        un += 1
    }
    for (i, _u) in units.enumerate() {
        un += i
    }
    println("{un}")
    let bs = [true, false, true]
    for (i, b) in bs.enumerate() {
        print("{i}{b}")
    }
    println("")
    let fs: [fn(i64) -> i64] = [|x| x + 1, |x| x * 2]
    for (i, f) in fs.enumerate() {
        print("{f(i + 3)} ")
    }
    println("{fs.map(|f| f(10)).sum()}")
}
"##,
        r##"c1<f>f1f2<g>123
<p>p1y
q1q2mm1,2,s
Z,b,a',b'
Zba'b' 8
4 0
4 111
true true
al1l24
o1o2
3
0true1false2true
4 8 31
"##,
        None,
        true,
    );
}

/// Items stay alive while an `await` suspends the loop.
#[test]
fn loops_with_await_keep_their_items() {
    check(
        "loops_with_await_keep_their_items",
        r##"
fn d(s: str) {
    print("[{s}]")
}

async fn step(s: str) -> str {
    d("w " + s)
    s + "."
}

async fn mk() -> [str] {
    d("mk")
    ["a", "b", "c"]
}

async fn lim(n: i64) -> i64 {
    d("lim")
    n
}

async fn run() -> str {
    let mut out = ""
    for x in await mk() {
        let y = await step(x)
        out = out + x + y
    }
    let mut m = {"k": "v"}
    for (k, v) in m {
        m[k] = "changed"
        let y = await step(k)
        out = out + k + v + y
    }
    for i in await lim(0)..await lim(3) by await lim(2) {
        defer d("i{i}")
        out = out + await step("{i}")
    }
    for (i, x) in (await mk()).enumerate() {
        if i == 1 {
            return out + await step(x)
        }
    }
    out
}

async fn main() {
    println(await run())
}
"##,
        r##"[mk][w a][w b][w c][w k][lim][lim][lim][w 0][i0][w 2][i2][mk][w b]aa.bb.cc.kvk.0.2.b.
"##,
        None,
        true,
    );
}

/// A timeout ends nested loops over a map, a list, a range and characters.
#[test]
fn cancellation_leaves_nested_loops() {
    check(
        "cancellation_leaves_nested_loops",
        r##"
fn d(s: str) {
    print("[{s}]")
}

async fn work() -> i64 {
    let m = {"k": ["v1", "v2"]}
    defer d("fn")
    for (k, vs) in m {
        defer d("m" + k)
        for (i, v) in vs.enumerate() {
            defer d("e" + v)
            for j in 0..2 {
                defer d("r{j}")
                for c in (v + "!").chars() {
                    defer d(c)
                    await task.sleep_ms(if i == 0 {
                        0
                    } else {
                        2000
                    })
                }
            }
        }
    }
    1
}

async fn main() {
    match await task.timeout(150, || async {
        await work()
    }) {
        Ok(v) => {
            println("done {v}")
        }
        Err(_) => {
            println("timeout")
        }
    }
}
"##,
        r##"[v][1][!][r0][v][1][!][r1][ev1][v][r0][ev2][mk][fn]timeout
"##,
        None,
        false,
    );
}

/// Every integer width, both directions, and steps that pass the ends of the type.
#[test]
fn ranges_stop_at_their_end_and_at_the_ends_of_the_type() {
    let mut source = String::new();
    let mut main = String::new();
    let mut expected = String::new();
    let mut add = |ty: &str, item: &str, cases: &[(i128, i128, i128)]| {
        source += &format!(
            "fn {ty}_range(a: {ty}, b: {ty}, s: {ty}) {{\n    let top = {ty}_top()\n    \
             for i in a..b by s {{ print(\"{{{item}}} \") }}\n    println(\"{{top == a}}\")\n}}\n"
        );
        let top = cases.iter().flat_map(|c| [c.0, c.1]).max().unwrap();
        source += &format!("fn {ty}_top() -> {ty} {{ {top} }}\n");
        for &(start, end, step) in cases {
            main += &format!("    {ty}_range({start}, {end}, {step})\n");
            let mut at = start;
            while (step > 0 && at < end) || (step < 0 && at > end) {
                let shown = if item == "i" { at } else { top - at };
                expected += &format!("{shown} ");
                at += step;
            }
            expected += &format!("{}\n", top == start);
        }
    };
    for bits in [8, 16, 32, 64] {
        let max = (1i128 << (bits - 1)) - 1;
        let min = -max - 1;
        add(
            &format!("i{bits}"),
            "i",
            &[
                (0, 5, 2),
                (5, 0, -2),
                (5, 0, 1),
                (0, 5, -1),
                (3, 3, 1),
                (max - 7, max, 3),
                (max - 1, max, max),
                (min + 8, min, -5),
                (min, max, max),
                (max, min, min),
            ],
        );
        let max = (1i128 << bits) - 1;
        // WASM does not print `u64`.
        add(
            &format!("u{bits}"),
            if bits == 64 { "i64(top - i)" } else { "i" },
            &[
                (max - 5, max, 2),
                (max - 5, max, max),
                (max, max - 5, 1),
                (max, max, 1),
            ],
        );
    }
    let source = format!("{source}fn main() {{\n{main}}}\n");
    check("ranges", &source, &expected, None, true);
}

/// The bounds are evaluated once, in order, before a step of zero traps.
#[test]
fn a_zero_step_traps_after_the_bounds() {
    for (name, body) in [
        ("loop", "for i in n(0)..n(3) by n(0) { print(\"{i}\") }"),
        ("empty", "for i in n(3)..n(3) by n(0) { print(\"{i}\") }"),
        (
            "list",
            "println(\"{(n(0)..n(3) by n(0)).enumerate().len}\")",
        ),
    ] {
        let source = format!(
            "fn n(x: i64) -> i64 {{\n    print(\"<{{x}}>\")\n    x\n}}\nfn main() {{ {body} }}\n"
        );
        let expected = if name == "empty" {
            "<3><3><0>"
        } else {
            "<0><3><0>"
        };
        let trap = Some("contract or assertion failed");
        check(&format!("zero_step_{name}"), &source, expected, trap, true);
    }
}
