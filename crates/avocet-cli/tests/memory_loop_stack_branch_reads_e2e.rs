#![cfg(feature = "mlir")]
//! Records and short lists created in a loop and read from other blocks of the same iteration
//! compile on every backend, and values carried into the next iteration keep their contents.
use std::{fs, path::PathBuf, process::Command};

const SOURCE: &str = r#"
struct R {
    n: i64
    s: str
}

struct W {
    a: R
    k: i64
}

fn total(xs: [i64]) -> i64 {
    return xs[0] + xs[1]
}

fn branches() {
    for i in 0..4 {
        let r = R { n: i, s: "x" }
        if i > 1 {
            println("big {r.n}")
        }
        if i < 3 {
            println("small {r.s}")
        }
    }
    let mut i = 0
    while i < 3 {
        let xs = [i, 5]
        if i == 1 {
            println("one {xs[0]} {xs.contains(5)}")
        } else {
            println("other {xs[1]} {total(xs)}")
        }
        let m = match i {
            0 => { xs[0] + 100 }
            1 => { xs[1] + 200 }
            _ => { total(xs) }
        }
        println("match {m}")
        i += 1
    }
}

fn nested() {
    for i in 0..2 {
        let w = W { a: R { n: i * 10, s: "w" }, k: i }
        let rs = [R { n: i, s: "a" }, R { n: i + 1, s: "b" }]
        for j in 0..2 {
            let t = [i, j, w.k]
            if j == 1 {
                println("t {t[0]} {t[1]} {t[2]} {w.a.n}")
            } else {
                println("u {t[1]} {rs[j].s}")
            }
        }
        for r in rs {
            if r.n > 0 {
                println("r {r.n} {r.s}")
            }
        }
    }
}

fn early(limit: i64) -> i64 {
    for i in 0..10 {
        let r = R { n: i * 3, s: "e" }
        if r.n > limit {
            return r.n
        }
        if i == 100 {
            println("{r.s}")
        }
    }
    return -1
}

fn carried() {
    let mut prev = R { n: -1, s: "p" }
    let mut inner = R { n: -2, s: "q" }
    let mut list = [100, 200]
    for i in 0..4 {
        let cur = R { n: i, s: "s{i}" }
        let w = W { a: R { n: i * 10, s: "w" }, k: i }
        let xs = [i, i + 1]
        if list.contains(i) {
            println("seen {i} {list[0]} {xs[0]}")
        }
        if i > 0 {
            println("prev {prev.n} {prev.s} {inner.n} {w.a.n} {cur.s}")
        }
        if i % 2 == 0 {
            inner = w.a
        }
        prev = cur
        list = xs
    }
    println("last {prev.n} {prev.s} {inner.n} {list[0]}")
}

fn optional() -> i64 {
    let mut kept = R { n: -1, s: "none" }
    for i in 0..4 {
        let c = R { n: i, s: "k{i}" }
        let o: R? = c
        match o {
            Some(v) => {
                if i == 1 {
                    kept = v
                }
            }
            None => {
                println("none")
            }
        }
    }
    return kept.n
}

fn cases() {
    branches()
    nested()
    println("early {early(7)} {early(100)}")
    carried()
    println("optional {optional()}")
}

test "cases" {
    cases()
}

pub fn main() {
    cases()
}
"#;

const EXPECTED: &str = "small x\nsmall x\nbig 2\nsmall x\nbig 3\n\
other 5 5\nmatch 100\none 1 true\nmatch 205\nother 5 7\nmatch 7\n\
u 0 a\nt 0 1 0 0\nr 1 b\nu 0 a\nt 1 1 1 10\nr 1 a\nr 2 b\n\
early 9 -1\n\
seen 1 0 1\nprev 0 s0 0 10 s1\nseen 2 1 2\nprev 1 s1 0 20 s2\nseen 3 2 3\nprev 2 s2 20 30 s3\n\
last 3 s3 20 3\noptional 1\n";

fn stdout_of(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn case(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "avocet_loop_branches_{name}_{}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("cases.avo");
    fs::write(&file, SOURCE).unwrap();
    (dir, file)
}

#[test]
fn loop_values_are_read_across_branches_on_every_backend() {
    let (dir, file) = case("jit");

    // Fails when a heap child of a stack value leaks or is released twice.
    stdout_of(
        avocet()
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .arg("test")
            .arg(&file),
    );
    assert_eq!(stdout_of(avocet().arg("run").arg(&file)), EXPECTED);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn loop_values_are_read_across_branches_on_every_backend_in_executables() {
    let (dir, file) = case("native");
    for (name, args) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        stdout_of(
            avocet()
                .arg("build")
                .args(args)
                .arg("-o")
                .arg(&exe)
                .arg(&file),
        );
        assert_eq!(stdout_of(&mut Command::new(&exe)), EXPECTED, "{name}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn loop_values_are_read_across_branches_on_every_backend_in_wasm() {
    let (dir, file) = case("wasm");
    let wasm = dir.join("cases.wasm");
    stdout_of(
        avocet()
            .args(["build", "--target=wasm32-wasip2", "-o"])
            .arg(&wasm)
            .arg(&file),
    );
    assert_eq!(
        stdout_of(
            Command::new("wasmtime")
                .args(["run", "-C", "cache=n"])
                .arg(&wasm)
        ),
        EXPECTED,
        "wasm"
    );
    fs::remove_dir_all(dir).unwrap();
}
