#![cfg(feature = "mlir")]
//! A compound assignment reads its target before the right side runs and stores once afterwards
//! (RFC-0022), whatever the right side does to the target.
use std::{fs, path::PathBuf, process::Command};

const CASES: &str = r#"
struct R { n: i64, k: u8 }

fn bump(n: mut i64) -> i64 {
    n += 10
    return 1
}

fn grow(xs: mut [i64]) -> i64 {
    xs[0] += 10
    xs[1] += 100
    return 1
}

fn small(xs: mut [u8]) -> u8 {
    xs[0] = u8(200)
    return u8(1)
}

fn half(x: mut f64) -> f64 {
    x = 100.0
    return 0.5
}

fn field(r: mut R) -> i64 {
    r.n += 10
    r.k = u8(9)
    return 1
}

fn pair(t: mut (i64, i64)) -> i64 {
    t.0 += 10
    t.1 += 10
    return 1
}

fn entry(m: mut {str: i64}) -> i64 {
    m["a"] = 50
    m["b"] = 60
    return 1
}

fn nested(xs: mut [[i64]]) -> i64 {
    xs[0][0] = 40
    xs[0][1] = 41
    return 1
}

fn replaced(xs: mut [[i64]]) -> i64 {
    xs = [[7, 8, 9]]
    return 1
}

fn extend(xs: mut [i64]) -> i64 {
    for k in 0..1000 {
        xs.push(k)
    }
    return 1
}

fn exchange(xs: mut [i64]) -> i64 {
    xs = [100, 200, 300]
    return 1
}

fn relabel(xs: mut [str]) -> str {
    xs = ["x{xs.len}", "y{xs.len}", "z{xs.len}"]
    return "!"
}

// The target is a logical position: its storage may move or be replaced while the right side runs.
fn moved_storage() {
    let mut xs = [1, 2, 3]
    let shared = xs
    xs[1] += extend(xs)
    assert xs.len == 1003 and xs[0] == 1 and xs[1] == 3 and xs[2] == 3 and xs[1002] == 999
    assert shared.len == 3 and shared[1] == 2
    let mut ys = [1, 2, 3]
    let kept = ys
    ys[1] += exchange(ys)
    assert ys[0] == 100 and ys[1] == 3 and ys[2] == 300 and kept[0] == 1 and kept[1] == 2
    let mut names = ["a{ys[1]}", "b{ys[1]}"]
    let before = names
    names[1] += relabel(names)
    assert names.len == 3 and names[0] == "x2" and names[1] == "b3!" and names[2] == "z2"
    assert before.len == 2 and before[0] == "a3" and before[1] == "b3"
}

// Nested targets of list literals, whose root would otherwise live on the stack.
fn literal_roots() {
    let mut rs = [R { n: 1, k: u8(1) }, R { n: 2, k: u8(2) }]
    rs[0].n = 3
    rs[1].k += u8(3)
    assert rs[0].n == 3 and rs[0].k == u8(1) and rs[1].n == 2 and rs[1].k == u8(5)
    let mut grid = [[f32(1.5)], [f32(2.5)]]
    grid[0][0] = f32(4.5)
    grid[1][0] += f32(1.0)
    assert grid[0][0] == f32(4.5) and grid[1][0] == f32(3.5)
}

fn next(log: mut [i64]) -> i64 {
    log[0] += 1
    return 0
}

fn cases() {
    literal_roots()
    moved_storage()
    let mut n = 1
    n += bump(n)
    let mut plain = 1
    plain = plain + bump(plain)
    assert n == 2 and plain == 2
    n -= bump(n)
    assert n == 1
    n <<= bump(n)
    assert n == 2
    let mut x = 1.5
    x *= half(x)
    assert x == 0.75

    let mut xs = [1, 2]
    let shared = xs
    xs[0] += grow(xs)
    assert xs[0] == 2 and xs[1] == 102 and shared[0] == 1 and shared[1] == 2
    let mut bytes = [u8(1), u8(2)]
    bytes[0] += small(bytes)
    assert bytes[0] == u8(2) and bytes[1] == u8(2)

    let mut r = R { n: 1, k: u8(1) }
    let kept = r
    r.n += field(r)
    assert r.n == 2 and r.k == u8(9) and kept.n == 1 and kept.k == u8(1)
    let mut t = (1, 5)
    t.0 += pair(t)
    assert t.0 == 2 and t.1 == 15

    let mut m = {"a": 1, "b": 2}
    m["a"] += entry(m)
    assert m["a"] == 2 and m["b"] == 60
    let mut deep = [[1, 2], [3]]
    deep[0][0] += nested(deep)
    assert deep[0][0] == 2 and deep[0][1] == 41
    deep[0][0] += replaced(deep)
    assert deep.len == 1 and deep[0].len == 3 and deep[0][0] == 3 and deep[0][1] == 8

    let mut i = 0
    let mut ys = [1, 5]
    ys[i] += bump(i)
    assert ys[0] == 2 and ys[1] == 5 and i == 10
    let mut log = [0]
    ys[next(log)] += next(log) + 3
    assert ys[0] == 5 and log[0] == 2
}
"#;

const TRAPS: &str = r#"
fn loud() -> i64 {
    println("rhs ran")
    return 1
}

fn far(xs: [i64]) -> i64 {
    return xs[0] + 5
}

pub fn main() {
    let mut xs = [1, 2]
    println("start")
    xs[far(xs)] += loud()
    println("{xs[0]}")
}
"#;

const SHRINK: &str = r#"
fn shrink(xs: mut [i64]) -> i64 {
    xs = [7]
    println("rhs ran")
    return 1
}

pub fn main() {
    let mut xs = [1, 2, 3]
    xs[2] += shrink(xs)
    println("stored")
}
"#;

fn run(command: &mut Command) -> (bool, String, String) {
    let output = command.output().unwrap();
    (
        output.status.success(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

/// Runs `source` on the JIT, Debug, LLVM Release and WASM: `(backend, success, stdout, stderr)`.
fn on_every_backend(name: &str, source: &str) -> Vec<(&'static str, bool, String, String)> {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "avocet_compound_order_{name}_{}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("case.avo");
    fs::write(&file, source).unwrap();
    let mut results = Vec::new();
    let (ok, out, err) = run(avocet().arg("run").arg(&file));
    results.push(("jit", ok, out, err));
    for (backend, arg) in [("debug", None), ("release", Some("--release"))] {
        let exe = dir.join(format!("{backend}{}", std::env::consts::EXE_SUFFIX));
        let (ok, _, err) = run(avocet()
            .arg("build")
            .args(arg)
            .arg("-o")
            .arg(&exe)
            .arg(&file));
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

#[test]
fn target_is_read_before_the_right_side() {
    let source = format!("{CASES}\npub fn main() {{\n    cases()\n    println(\"ok\")\n}}\n");
    for (backend, ok, out, err) in on_every_backend("values", &source) {
        assert!(ok, "{backend}: {err}");
        assert_eq!(out, "ok\n", "{backend}");
    }
}

#[test]
fn target_values_are_released_once() {
    let file = std::env::temp_dir().join(format!(
        "avocet_compound_order_audit_{}.avo",
        std::process::id()
    ));
    fs::write(
        &file,
        format!("{CASES}\ntest \"cases\" {{\n    cases()\n}}\n"),
    )
    .unwrap();
    let (ok, out, err) = run(avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&file));
    fs::remove_file(&file).unwrap();
    assert!(ok, "{out}{err}");
}

#[test]
fn trapping_target_read_skips_the_right_side() {
    for (backend, ok, out, err) in on_every_backend("traps", TRAPS) {
        assert!(!ok, "{backend}");
        assert_eq!(out, "start\n", "{backend}");
        assert!(err.contains("E3023"), "{backend}: {err}");
    }
}

/// The bound is checked again when the result is stored.
#[test]
fn a_list_shrunk_by_the_right_side_traps_on_store() {
    for (backend, ok, out, err) in on_every_backend("shrink", SHRINK) {
        assert!(!ok, "{backend}");
        assert_eq!(out, "rhs ran\n", "{backend}");
        assert!(err.contains("E3023"), "{backend}: {err}");
    }
}
