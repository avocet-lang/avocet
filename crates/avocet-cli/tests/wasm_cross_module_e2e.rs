//! A WASM component contains the functions it reaches in other modules, and they behave as on
//! native targets.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Functions, methods, traits, enums and errors, with names that both modules use.
const BASICS_LIB: &str = r##"pub const D: i64 = 42
const HID: i64 = 7

pub enum Shape { Circle(i64), Sq { w: i64 }, Dot }

pub struct Acc {
    pub v: i64
    pub name: str
    pub tags: [str]
}

impl Acc {
    pub fn bump(mut self, by: i64) { self.v += by + HID }
    pub fn total(self) -> i64 { return self.v * 2 + helper(self.v) }
    pub fn label(self) -> str { return "{self.name}#{self.v}" }
}

pub trait Area { fn area(self) -> i64 }

impl Area for Acc { fn area(self) -> i64 { return self.v + D } }

fn helper(x: i64) -> i64 { return x + HID }

pub fn make(v: i64, name: str = "anon") -> Acc { return Acc { v: v, name: name, tags: ["a", name] } }

pub fn size(s: Shape) -> i64 {
    match s {
        Shape.Circle(r) => { return r * 3 }
        Shape.Sq { w } => { return w * w }
        Shape.Dot => { return HID }
    }
}

pub fn shape(n: i64) -> Shape {
    if n > 10 { return Shape.Circle(n) }
    if n > 0 { return Shape.Sq { w: n } }
    return Shape.Dot
}

pub fn fill(xs: mut [i64], n: i64) { xs.push(n + HID) }

pub fn same(a: Acc, b: Acc) -> bool { return a == b }

pub fn find(xs: [str], x: str) -> Result<i64, str> {
    let mut i = 0
    for y in xs { if y == x { return Ok(i) }
        i += 1 }
    return Err("no {x}")
}

pub fn unused(f: fn(i64) -> i64) -> i64 { return f(1) }
"##;

const BASICS_MAIN: &str = r##"use lib as l

struct Acc { v: i64 }
const HID: i64 = 100

fn helper(x: i64) -> i64 { return x * 1000 }
fn size(x: i64) -> i64 { return x + HID }

fn look(x: str) -> Result<i64, str> {
    let i = l.find(["a", "b"], x)?
    return Ok(i + 10)
}

pub fn main() {
    let mut a = l.make(1)
    a.bump(2)
    println("{a.total()} {a.label()} {a.area()} {a.tags.len}")
    let b = l.make(10, "anon")
    println("{l.same(a, b)} {a == b} {a == l.make(10, "x")}")
    println("{l.size(l.shape(20))} {l.size(l.shape(3))} {l.size(l.Shape.Dot)} {l.size(l.Shape.Circle(5))}")
    match l.shape(4) {
        l.Shape.Sq { w } => println("sq {w}")
        _ => println("other")
    }
    let mut xs = [1]
    l.fill(xs, 5)
    println("{xs[1]} {helper(2)} {size(1)} {Acc { v: 3 }.v}")
    println("{look("b").unwrap_or(-1)} {look("z").unwrap_or(-1)}")
    match look("z") { Ok(v) => println(v)
        Err(e) => println(e) }
}
"##;

const BASICS_OUT: &str = r##"37 anon#10 52 2
true true false
60 9 7 15
sq 4
12 2000 101 3
11 -1
no z
"##;

/// Instances made for the importer and for the module itself, over types of both.
const GENERICS_LIB: &str = r##"pub struct Holder<T> { pub item: T
    pub n: i64 }
impl<T> Holder<T> {
    pub fn get(self) -> T { return self.item }
    pub fn count(self) -> i64 { return self.n + twice(self.n) }
}
fn twice(x: i64) -> i64 { return x * 2 }
pub fn hold<T>(x: T, n: i64) -> Holder<T> { return Holder { item: x, n: n } }
pub fn pick<T>(xs: [T], i: i64) -> T { return xs[i] }
pub fn own() -> i64 { let h = hold(5, 3)
    return h.get() + h.count() }
pub struct P { pub x: i64 }
pub fn boxed() -> Holder<P> { return hold(P { x: 9 }, 1) }
"##;

const GENERICS_MAIN: &str = r##"use lib
struct P { s: str }
fn local<T>(h: lib.Holder<T>) -> T { return h.get() }
pub fn main() {
    let h = lib.hold(3, 4)
    println("{h.get()} {h.count()} {lib.own()}")
    let s = lib.hold("hey", 5)
    println("{s.get()} {s.count()} {local(s)}")
    let p = lib.hold(P { s: "mine" }, 1)
    println("{p.get().s} {lib.boxed().get().x}")
    println("{lib.pick(["a", "b"], 1)} {lib.pick([P { s: "q" }], 0).s}")
}
"##;

const GENERICS_OUT: &str = r##"3 12 14
hey 15 hey
mine 9
b q
"##;

/// Two generic types with a method of the same name.
const SAME_METHOD_LIB: &str = r##"pub struct A<T> { pub v: T }
impl<T> A<T> { pub fn get(self) -> T { return self.v } }
pub struct B<T> { pub v: T
    pub w: i64 }
impl<T> B<T> { pub fn get(self) -> i64 { return self.w } }
pub fn go() -> i64 {
    let a = A { v: 1 }
    let b = B { v: 2, w: 30 }
    return a.get() + b.get()
}
"##;

const SAME_METHOD_MAIN: &str = r##"use lib
pub fn main() { println(lib.go())
    let a = lib.A { v: 4 }
    let b = lib.B { v: 5, w: 6 }
    println("{a.get()} {b.get()}") }
"##;

/// Three modules in a chain, a function of the same name in each, and an async call.
const CHAIN_LIB: &str = r##"pub struct Rec { pub k: str
    pub xs: [i64] }
pub fn n() -> i64 { return 5 }
pub fn rec(k: str) -> Rec { return Rec { k: k, xs: [1, 2] } }
impl Rec { pub fn sum(self) -> i64 { let mut t = 0
    for x in self.xs { t += x }
    return t } }
"##;

const CHAIN_MID: &str = r##"use lib
pub struct Wrap { pub r: lib.Rec
    pub m: {str: i64} }
pub fn n() -> i64 { return lib.n() * 10 }
pub fn wrap(k: str) -> Wrap { return Wrap { r: lib.rec(k), m: { "a": n() } } }
pub fn again(w: Wrap) -> Wrap { return Wrap { r: w.r, m: w.m } }
pub async fn slow(x: i64) -> i64 { return x + lib.n() }
"##;

const CHAIN_MAIN: &str = r##"use mid
use lib
fn n() -> i64 { return 1 }
pub async fn main() {
    let w = mid.wrap("k")
    let v = mid.again(w)
    println("{n()} {mid.n()} {w.r.k} {v.r.sum()} {v.m["a"]}")
    println("{await mid.slow(3)} {lib.rec("z").sum()} {lib.rec("z") == w.r} {lib.rec("k") == w.r}")
}
"##;

const CHAIN_OUT: &str = r##"1 50 k 3 50
8 3 false true
"##;

/// `Display`, defaults that call a private function, maps, optionals, tuples and recursion.
const VALUES_LIB: &str = r##"pub struct K { pub a: i64
    pub b: str }
pub trait Display { fn show(self) -> str }
impl Display for K { fn show(self) -> str { return "K<{self.a},{self.b}>" } }
fn seed() -> i64 { return 7 }
pub fn mk(a: i64 = seed(), b: str = "d") -> K { return K { a: a, b: b } }
pub fn table() -> {str: K} { return { "x": mk(1), "y": mk() } }
pub fn opt(n: i64) -> K? { if n > 0 { return Some(mk(n)) }
    return none }
pub fn pair(n: i64) -> (i64, str) { return (n, "p{n}") }
pub fn even(n: i64) -> bool { if n == 0 { return true }
    return odd(n - 1) }
pub fn odd(n: i64) -> bool { if n == 0 { return false }
    return even(n - 1) }
pub fn tables_equal() -> bool { return table() == table() }
pub fn many() -> [K] { return [mk(1), mk(2), mk(3)] }
pub struct Cnt { pub n: i64
    invariant n < 5 }
pub fn up(c: mut Cnt) { c.n += 1 }
"##;

const VALUES_MAIN: &str = r##"use lib
pub fn main() {
    println("{lib.mk()} {lib.mk(2)} {lib.mk(3, "z")}")
    let t = lib.table()
    println("{t["y"]} {t.len} {t == lib.table()} {lib.tables_equal()}")
    match lib.opt(4) { Some(k) => println(k)
        none => println("none") }
    match lib.opt(0) { Some(k) => println(k)
        none => println("none") }
    let (a, b) = lib.pair(8)
    println("{a} {b} {lib.even(11)}")
    let mut ks = lib.many()
    ks[1].a = 20
    for k in ks { println(k) }
    let mut c = lib.Cnt { n: 1 }
    lib.up(c)
    println(c.n)
}
"##;

const VALUES_OUT: &str = r##"K<7,d> K<2,d> K<3,z>
K<7,d> 2 true true
K<4,d>
none
8 p8 false
K<1,d>
K<20,d>
K<3,d>
2
"##;

/// Trait bounds over types of both modules, list methods with a local constant, and a function
/// that WASM does not support but nothing calls.
const TRAITS_LIB: &str = r##"pub trait Score { fn score(self) -> i64 }
pub trait Rank { fn score(self) -> i64 }
pub struct T1 { pub n: i64 }
pub struct Out { pub n: i64
    pub s: str }
impl Score for T1 { fn score(self) -> i64 { return self.n } }
pub fn best<T: Score>(a: T, b: T) -> i64 { if a.score() > b.score() { return a.score() }
    return b.score() }
pub fn dbl(xs: [i64]) -> i64 {
    const K: i64 = 3
    let ys = xs.map(|x| x * K)
    let zs = ys.filter(|y| y > 3)
    return zs.len + ys[0]
}
pub fn out(n: i64) -> Out { return Out { n: n, s: "o{n}" } }
pub fn at(n: i64) -> i64 { let xs = [10, 20, 30]
    const I: i64 = 2
    return xs[I] + xs[n] }
pub fn div(a: i64, b: i64) -> i64 { return a / b }
pub fn unreached(xs: [i64]) -> i64 { let f = |x: i64| x
    return f(xs[0]) }
impl T1 { pub fn chain(self, k: i64) -> T1 { return T1 { n: self.n + k } } 
 pub fn zero() -> i64 { return 0 } }
"##;

const TRAITS_MAIN: &str = r##"use lib
pub struct Mine { pub n: i64 }
impl lib.Score for Mine { fn score(self) -> i64 { return self.n * 2 } }
fn give(n: i64) -> lib.Out { return lib.out(n) }
pub fn main() {
    let lib2 = lib.T1 { n: 3 }
    println("{lib.best(lib2, lib.T1 { n: 9 })} {lib.best(Mine { n: 1 }, Mine { n: 7 })}")
    println("{lib.dbl([1, 2, 3])} {give(4).s} {lib.at(1)}")
    println("{lib.T1 { n: 1 }.chain(2).chain(5).score()}")
    let ts = [lib.T1 { n: 5 }]
    println(ts[0].chain(1).n)
    println(lib.div(7, 2))
}
"##;

const TRAITS_OUT: &str = r##"9 14
5 o4 50
8
6
3
"##;

fn avocet(args: &[&str], file: &Path) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(args)
        .arg(file)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap();
    let text = [output.stdout, output.stderr].concat();
    (
        output.status.success(),
        String::from_utf8_lossy(&text).replace("\r\n", "\n"),
    )
}

/// A directory with `files`.
fn case(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("avocet_wasm_modules_{name}_{}", std::process::id()));
    for (path, text) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    dir
}

/// Runs a component under the Wasmtime CLI; `None` when it is not installed.
fn wasmtime(wasm: &Path) -> Option<(bool, String)> {
    let output = match Command::new("wasmtime").arg("run").arg(wasm).output() {
        Ok(output) => output,
        Err(_) => {
            assert!(
                std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
                "wasmtime is required"
            );
            eprintln!("skipping: wasmtime is not installed");
            return None;
        }
    };
    let text = [output.stdout, output.stderr].concat();
    Some((
        output.status.success(),
        String::from_utf8_lossy(&text).replace("\r\n", "\n"),
    ))
}

/// Builds `program` in `dir` for WASM and returns the component and its WIT.
fn build_wasm(dir: &Path, program: &Path) -> (PathBuf, String) {
    let wasm = dir.join("out.wasm");
    let out = wasm.to_str().unwrap();
    let (ok, text) = avocet(&["build", "--target", "wasm32-wasip2", "-o", out], program);
    assert!(ok, "{text}");
    let wit = fs::read_to_string(dir.join("out.wit")).unwrap();
    (wasm, wit)
}

/// `check` accepts the program, and native and WASM print `expected`. Returns the WIT.
fn agree(name: &str, files: &[(&str, &str)], expected: &str) -> String {
    let dir = case(name, files);
    let main = dir.join("main.avo");
    let (ok, text) = avocet(&["run"], &main);
    assert!(ok && text == expected, "native: {text}");
    let (ok, text) = avocet(&["check", "--target", "wasm32-wasip2"], &main);
    assert!(ok, "{text}");
    let (wasm, wit) = build_wasm(&dir, &main);
    if let Some((ok, text)) = wasmtime(&wasm) {
        assert!(ok && text == expected, "wasm: {text}");
    }
    fs::remove_dir_all(dir).unwrap();
    wit
}

#[test]
fn functions_methods_and_enums() {
    let files = [("lib.avo", BASICS_LIB), ("main.avo", BASICS_MAIN)];
    agree("basics", &files, BASICS_OUT);
}

#[test]
fn generic_inline_numeric_trap_uses_the_defining_module_location() {
    let lib = "@inline\npub fn shift<T>(x: T, n: i64) -> u8 {\n    return u8(1) << n\n}\n";
    let main = "use lib\npub fn main() { println(lib.shift(4, 9)) }\ntest \"shift\" { println(lib.shift(4, 9)) }\n";
    let dir = case(
        "generic_inline_numeric",
        &[("lib.avo", lib), ("main.avo", main)],
    );
    let source = dir.join("main.avo");
    let (ok, diagnostic) = avocet(&["test"], &source);
    assert!(!ok && diagnostic.contains("lib.avo:3:18"), "{diagnostic}");
    let (ok, native) = avocet(&["run"], &source);
    assert!(
        !ok && native.contains("E3024 invalid_shift_count at 3:18"),
        "{native}"
    );
    let (wasm, _) = build_wasm(&dir, &source);
    if let Some((ok, message)) = wasmtime(&wasm) {
        assert!(
            !ok && message.contains("E3024 invalid_shift_count at 3:18"),
            "{message}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn generic_instances() {
    let files = [("lib.avo", GENERICS_LIB), ("main.avo", GENERICS_MAIN)];
    agree("generics", &files, GENERICS_OUT);
    let files = [("lib.avo", SAME_METHOD_LIB), ("main.avo", SAME_METHOD_MAIN)];
    agree("same_method", &files, "31\n4 6\n");
}

#[test]
fn same_named_generic_methods_in_entry_module() {
    let source = format!(
        "{}\n\
        struct C {{ v: i64 }}\n\
        struct D {{ v: i64 }}\n\
        impl C {{ fn pick<T>(self, x: T) -> i64 {{ return self.v }} }}\n\
        impl D {{ fn pick<T>(self, x: T) -> i64 {{ return self.v }} }}\n\
        fn more() -> i64 {{\n\
            let c = C {{ v: 10 }}\n\
            let d = D {{ v: 20 }}\n\
            let a = A {{ v: 2.0 }}\n\
            if a.get() == 2.0 {{ return c.pick(1) + d.pick(2) }}\n\
            return 0\n\
        }}\n\
        pub fn main() {{ println(go() + more()) }}\n\
        test \"generic methods\" {{ assert go() + more() == 61 }}\n",
        SAME_METHOD_LIB
    );
    let dir = case("same_method_entry", &[("main.avo", &source)]);
    let main = dir.join("main.avo");
    for args in [&["test"][..], &["run"][..], &["run", "--release"][..]] {
        let (ok, text) = avocet(args, &main);
        assert!(ok, "{args:?}: {text}");
        if args[0] == "run" {
            assert_eq!(text, "61\n", "{args:?}");
        }
    }
    let (wasm, _) = build_wasm(&dir, &main);
    if let Some((ok, text)) = wasmtime(&wasm) {
        assert!(ok && text == "61\n", "wasm: {text}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_chain_of_modules() {
    let files = [
        ("lib.avo", CHAIN_LIB),
        ("mid.avo", CHAIN_MID),
        ("main.avo", CHAIN_MAIN),
    ];
    agree("chain", &files, CHAIN_OUT);
}

#[test]
fn values_of_another_module() {
    let files = [("lib.avo", VALUES_LIB), ("main.avo", VALUES_MAIN)];
    agree("values", &files, VALUES_OUT);
}

#[test]
fn trait_bounds_and_the_public_interface() {
    let files = [("lib.avo", TRAITS_LIB), ("main.avo", TRAITS_MAIN)];
    let wit = agree("traits", &files, TRAITS_OUT);
    // Only the entry module's declarations are public.
    assert!(wit.contains("record mine"), "{wit}");
    for hidden in ["best", "dbl", "record out", "t1"] {
        assert!(!wit.contains(hidden), "{hidden}: {wit}");
    }
}

/// The contract, the invariant and the constant they read are those of the defining module.
#[test]
fn checks_of_another_module_trap() {
    let lib = "const LIM: i64 = 10\n\npub fn chk(x: i64) -> i64\n    requires x < LIM\n{\n    return x\n}\n\npub struct Cnt {\n    pub n: i64\n    invariant n < LIM\n}\n\npub fn up(c: mut Cnt) { c.n += 1 }\n";
    for (name, call, code) in [
        ("requires", "println(lib.chk(50))", "E3012"),
        (
            "invariant",
            "let mut c = lib.Cnt { n: 9 }\n    lib.up(c)",
            "E3014",
        ),
    ] {
        let main = format!(
            "use lib\n\nconst LIM: i64 = 1000\n\npub fn main() {{\n    println(lib.chk(3))\n    {call}\n    println(LIM)\n}}\n"
        );
        let dir = case(name, &[("lib.avo", lib), ("main.avo", &main)]);
        let main = dir.join("main.avo");
        let (ok, text) = avocet(&["run"], &main);
        assert!(
            !ok && text.starts_with("3\n") && text.contains(code),
            "{text}"
        );
        let (wasm, _) = build_wasm(&dir, &main);
        if let Some((ok, text)) = wasmtime(&wasm) {
            assert!(
                !ok && text.starts_with("3\n") && text.contains(code),
                "{text}"
            );
            assert!(!text.contains("1000\n"), "{text}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

/// A record returned from an intermediate module still enforces its `invariant` in WASM even when
/// the entry module does not `use` the defining module directly.
#[test]
fn transitive_record_invariant_traps_in_wasm() {
    let lib = "pub struct Acc {\n    pub v: i64\n    invariant v < 42\n}\n";
    let mid = "use lib\npub fn make() -> lib.Acc { return lib.Acc { v: 1 } }\n";
    let main = "use mid\npub fn main() {\n    let mut a = mid.make()\n    a.v = 500\n    println(a.v)\n}\n";
    let dir = case(
        "transitive_invariant",
        &[("lib.avo", lib), ("mid.avo", mid), ("main.avo", main)],
    );
    let main = dir.join("main.avo");
    let (ok, text) = avocet(&["run"], &main);
    assert!(!ok && text.contains("E3014"), "{text}");
    let (wasm, _) = build_wasm(&dir, &main);
    if let Some((ok, text)) = wasmtime(&wasm) {
        assert!(!ok && text.contains("E3014"), "{text}");
        assert!(!text.contains("500\n"), "{text}");
    }
    fs::remove_dir_all(dir).unwrap();
}

/// `check` and `build` report an unsupported body that the program reaches, at its own source.
#[test]
fn an_unsupported_body_is_reported_in_its_module() {
    let lib = "pub fn ok() -> i64 { return 1 }\n\nfn work(m: {u8: i64}) {}\n\npub fn bad(n: i64) -> i64 {\n    let f = work\n    return n\n}\n";
    let main = "use lib\n\npub fn main() { println(lib.ok() + lib.bad(2)) }\n";
    let dir = case("unsupported", &[("lib.avo", lib), ("main.avo", main)]);
    let main = dir.join("main.avo");
    for command in ["check", "build"] {
        let (ok, text) = avocet(&[command, "--target", "wasm32-wasip2"], &main);
        assert!(!ok, "{text}");
        assert_eq!(text.matches("error[E4017]").count(), 2, "{text}");
        assert!(text.contains("lib.avo:3:9"), "{text}");
        assert!(text.contains("lib.avo:6:13"), "{text}");
    }
    fs::remove_dir_all(dir).unwrap();

    // A WASM-unavailable operation is attributed to the function's defining module.
    let lib = "pub fn ok() -> i64 { return 1 }\n\npub fn bad(n: i64) -> i64 {\n    let args = std.env.args()\n    return n + args.len\n}\n";
    let main = "use lib\n\npub fn main() { println(lib.ok() + lib.bad(2)) }\n";
    let dir = case(
        "unsupported_operation",
        &[("lib.avo", lib), ("main.avo", main)],
    );
    for command in ["check", "build"] {
        let (ok, text) = avocet(
            &[command, "--target", "wasm32-wasip2"],
            &dir.join("main.avo"),
        );
        assert!(!ok, "{text}");
        assert_eq!(text.matches("error[E4017]").count(), 1, "{text}");
        assert!(
            text.contains("std.env.args") && text.contains("lib.avo:3:8"),
            "{text}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

/// A previously unsupported std.par body in another module now executes on WASM.
#[test]
fn std_par_body_in_another_module_executes_on_wasm() {
    let lib = "pub fn ok() -> i64 { return 1 }\n\npub fn bad(n: i64) -> i64 {\n    let ys = std.par.map([n], |x| x * 2)\n    return ys[0]\n}\n";
    let main = "use lib\n\npub fn main() { println(lib.ok() + lib.bad(2)) }\n";
    let dir = case("supported_kernel", &[("lib.avo", lib), ("main.avo", main)]);
    let main = dir.join("main.avo");
    let (ok, text) = avocet(&["check", "--target", "wasm32-wasip2"], &main);
    assert!(ok, "{text}");
    let (ok, native) = avocet(&["run"], &main);
    assert!(ok, "{native}");
    assert_eq!(native, "5\n");
    let (wasm, _) = build_wasm(&dir, &main);
    if let Some((ok, text)) = wasmtime(&wasm) {
        assert!(ok, "{text}");
        assert_eq!(text, native);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_workspace_package_with_its_own_module() {
    let manifest = |name: &str, entry: &str, rest: &str| {
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nentry = \"src/{entry}.avo\"\n{rest}"
        )
    };
    let geo = manifest("geo", "lib", "");
    let app = manifest(
        "app",
        "main",
        "\n[dependencies]\ngeo = { path = \"../geo\" }\n",
    );
    let dir = case(
        "package",
        &[
            (
                "Avocet.toml",
                "[workspace]\nmembers = [\"app\", \"geo\"]\ndefault-member = \"app\"\n",
            ),
            ("geo/Avocet.toml", &geo),
            (
                "geo/src/lib.avo",
                "use shapes\n\npub fn area(w: i64) -> i64 { return shapes.sq(w).area() }\n",
            ),
            (
                "geo/src/shapes.avo",
                "pub struct Sq { pub w: i64 }\n\nimpl Sq { pub fn area(self) -> i64 { return self.w * self.w } }\n\npub fn sq(w: i64) -> Sq { return Sq { w: w } }\n",
            ),
            ("app/Avocet.toml", &app),
            (
                "app/src/main.avo",
                "use geo\n\npub fn main() { println(geo.area(6)) }\n",
            ),
        ],
    );
    let (ok, text) = avocet(&["check", "--target", "wasm32-wasip2"], &dir);
    assert!(ok, "{text}");
    let (wasm, _) = build_wasm(&dir, &dir);
    if let Some((ok, text)) = wasmtime(&wasm) {
        assert!(ok && text == "36\n", "{text}");
    }
    fs::remove_dir_all(dir).unwrap();
}
