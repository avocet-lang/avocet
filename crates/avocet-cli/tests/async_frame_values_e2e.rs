#![cfg(feature = "mlir")]
//! Async functions keep `mut` parameters, `u64`, floats, maps and function values in their frame on
//! every native backend, and release them on success, error and cancellation.
use std::{fs, path::PathBuf, process::Command};

/// Writes through `mut` parameters across a suspension, with `?` and `defer`.
const MUT: &str = r#"
struct P { x: i64, y: i64 }
struct R { name: str, tags: [str], n: u8, p: P }
fn bump(n: mut i64) { n += 1 }
impl P {
    async fn step(mut self, k: i64) -> i64 {
        self.x += k
        task.sleep_ms(1)
        self.y += k
        bump(self.y)
        return self.x
    }
    async fn moved(self, k: i64) -> P {
        task.sleep_ms(1)
        return P { x: self.x + k, y: self.y }
    }
    async fn swap_out(mut self) {
        self = P { x: self.y, y: self.x }
        task.sleep_ms(1)
        self = P { x: self.x + 1, y: self.y }
    }
}
async fn num(n: mut i64, small: mut u8, f: mut f64, g: mut f32, b: mut bool) -> i64 {
    n += 1
    small += u8(1)
    f = f * 2.0
    task.sleep_ms(1)
    n += 1
    small += u8(1)
    g = g + f32(0.5)
    b = not b
    return n
}
async fn text(s: mut str, xs: mut [str], m: mut {str: i64}) -> Result<i64, str> {
    s = s + "!"
    xs.push(s)
    m["a"] = 5
    task.sleep_ms(1)
    s = s + "?"
    xs = [xs[0], xs[xs.len - 1], "z" + "z"]
    xs.push("w")
    m["b"] = 6
    if s.len > 4 {
        return Err("long " + s)
    }
    return Ok(m.len)
}
async fn swap(a: mut i64, b: mut i64) {
    let t = a
    a = b
    task.sleep_ms(1)
    b = t
}
async fn outer(xs: mut [str]) -> Result<i64, str> {
    let mut s = "o"
    let mut m = {"q": 1}
    let a = await text(s, xs, m)?
    defer xs.push("deferred")
    let b = await text(s, xs, m)?
    return Ok(a * 10 + b)
}
pub async fn cases() -> i64 {
    let mut p = P { x: 1, y: 2 }
    let keep = p
    let r = await p.step(10)
    println("{r} {p.x} {p.y} {keep.x} {keep.y}")
    let q = await p.moved(5)
    println("{q.x} {q.y} {p.x}")
    await p.swap_out()
    println("{p.x} {p.y}")
    let mut n = 1
    let mut small = u8(7)
    let mut f = 1.5
    let mut g = f32(1.0)
    let mut b = false
    let got = await num(n, small, f, g, b)
    println("{got} {n} {small} {f} {g == f32(1.5)} {b}")
    let mut s = "a" + "b"
    let mut xs = ["x"]
    let old_xs = xs
    let mut m = {"k": 1}
    println("{await text(s, xs, m) ?? 0} {s} {xs.len} {xs[1]} {old_xs.len} {m["a"]} {m.len}")
    match await text(s, xs, m) {
        Ok(v) => println("ok {v}")
        Err(e) => println("err {e}")
    }
    println("{s} {xs.len}")
    let mut rec = R { name: "n", tags: ["t"], n: u8(1), p: P { x: 3, y: 4 } }
    let kept = rec
    println("{await text(rec.name, rec.tags, m) ?? 0} {rec.name} {rec.tags.len} {kept.name} {kept.tags.len}")
    println("{await rec.p.step(1)} {rec.p.x} {rec.p.y} {kept.p.x}")
    let mut ps = [P { x: 1, y: 2 }, P { x: 3, y: 4 }]
    await swap(ps[0].x, ps[1].y)
    println("{ps[0].x} {ps[1].y}")
    println("{await ps[1].step(2)} {ps[1].y}")
    let mut ys = ["y"]
    println("{await outer(ys) ?? -1} {ys.len} {ys[ys.len - 1]}")
    return p.x
}
"#;
const MUT_EXPECTED: &[&str] = &[
    "11 11 13 1 2",
    "16 13 11",
    "14 11",
    "3 3 9 3 true true",
    "3 ab!? 4 ab! 1 5 3",
    "err long ab!?!?",
    "ab!?!? 4",
    "3 n!? 4 n 1",
    "4 4 6 3",
    "4 1",
    "5 4",
    "-1 5 deferred",
    "14",
];

/// Frame, argument, result and capture types that do not fit an integer word slot.
const TYPES: &str = r#"
struct P { x: i64, y: i64 }
async fn u(a: u64, b: u64) -> u64 {
    let c = a + b
    task.sleep_ms(1)
    return c + u64(1)
}
async fn fl(a: f64, b: f32) -> f64 {
    let c = a * 2.0
    let d = b + f32(0.5)
    task.sleep_ms(1)
    return c + f64(d)
}
async fn small(b: f32) -> f32 {
    let d = b + f32(0.5)
    task.sleep_ms(1)
    return d
}
async fn mp(m: {str: str}, k: str) -> {str: str} {
    let mut out = m
    let other = {1: P { x: 1, y: 2 }}
    task.sleep_ms(1)
    out[k] = k + "!" + "{other[1].y}"
    return out
}
async fn fun(f: fn(i64) -> i64, v: i64) -> i64 {
    let base = v * 2
    let g = |x: i64| x + base
    task.sleep_ms(1)
    return f(v) + g(1)
}
async fn frame(a: f64) -> i64 {
    let w = await fl(a, f32(1.5))
    let z = await small(f32(2.0))
    let s = if w > 5.0 { 1 } else { 0 }
    return s + (if z == f32(2.5) { 10 } else { 0 })
}
async fn tasks(k: f64) -> f64 {
    let big: u64 = 18000000000000000000
    let r = await task.scope(|s| async {
        let a = s.spawn(|| async {
            task.sleep_ms(1)
            1.5
        })
        let b = s.spawn(|| async {
            big
        })
        let c = s.spawn(|| async {
            {"a": "b" + "c"}
        })
        let d = s.spawn(|| async {
            f32(2.5)
        })
        let x = await a
        let y = await b
        let z = await c
        let w = await d
        println("{x} {y} {z["a"]} {w == f32(2.5)}")
        return x
    })
    return r + k
}
pub async fn cases() -> i64 {
    let big: u64 = 18000000000000000000
    println("{await u(big, u64(1))}")
    println("{await fl(1.5, f32(1.0))}")
    let m = {"a": "1"}
    let o = await mp(m, "k")
    println("{o["k"]} {o.len} {m.len}")
    println("{await fun(|x: i64| x * 3, 4)}")
    println("{await frame(3.0)}")
    println("{await tasks(0.25)}")
    return 1
}
"#;
const TYPES_EXPECTED: &[&str] = &[
    "18000000000000000002",
    "4.5",
    "k!2 2 1",
    "21",
    "11",
    "1.5 18000000000000000000 bc true",
    "1.75",
    "1",
];

/// Cancellation while suspended, a timeout, and cancellation before the callee starts.
const LIFETIMES: &str = r#"
struct P { x: i64, s: str }
impl P {
    async fn later(self, k: i64) -> P {
        task.sleep_ms(300)
        return P { x: self.x + k, s: self.s + "!" }
    }
}
async fn hold(n: mut i64, s: mut str, xs: mut [str], m: mut {str: str}) -> i64 {
    defer println("hold {n} {s} {xs.len} {m.len}")
    n += 1
    s = s + "x"
    xs.push(s)
    m["k"] = s + "y"
    task.sleep_ms(300)
    n += 100
    s = "never"
    return n
}
async fn cancelled(k: i64) -> i64 {
    return await task.scope(|s| async {
        let h = s.spawn(|| async {
            let mut n = k
            let mut t = "a" + "b"
            let mut xs = ["q" + "r"]
            let mut m = {"z": "w" + "v"}
            defer println("task {n} {t} {xs.len} {m.len}")
            let got = await hold(n, t, xs, m)
            println("unreachable {got}")
            return got
        })
        let g = s.spawn(|| async {
            let p = P { x: k, s: "p" + "q" }
            let q = await p.later(2)
            println("unreachable {q.x}")
            return q.x
        })
        task.sleep_ms(30)
        s.cancel()
        return 1
    })
}
async fn timed(k: i64) -> Result<i64, str> {
    return await task.timeout(20, || async {
        let mut n = k
        let mut t = "a" + "b"
        let mut xs = ["q" + "r"]
        let mut m = {"z": "w" + "v"}
        let got = await hold(n, t, xs, m)
        return Ok(got)
    })
}
async fn owned(xs: [str], m: {str: str}, p: P) -> i64 {
    return xs.len + m.len + p.x
}
async fn early(k: i64) -> i64 {
    return await task.scope(|s| async {
        let h = s.spawn(|| async {
            while not task.is_cancelled() {
                let spin = k
            }
            let got = await owned(["a" + "b"], {"c": "d" + "e"}, P { x: k, s: "f" + "g" })
            println("unreachable {got}")
            return got
        })
        task.sleep_ms(20)
        s.cancel()
        return 2
    })
}
pub async fn cases() -> i64 {
    let a = await cancelled(4)
    let b = await timed(5) ?? -7
    let c = await early(3)
    println("{a} {b} {c}")
    return a + b + c
}
"#;
const LIFETIMES_EXPECTED: &[&str] = &[
    "hold 5 abx 2 2",
    "task 5 abx 2 2",
    "hold 6 abx 2 2",
    "1 -7 2",
    "-4",
];

fn run(command: &mut Command) -> (bool, String, String) {
    let output = command.output().unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn write_case(name: &str, source: &str) -> (PathBuf, PathBuf) {
    let dir =
        std::env::temp_dir().join(format!("avocet_async_frame_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("case.avo");
    fs::write(&file, source).unwrap();
    (dir, file)
}

/// Runs `source` on the JIT, Debug and LLVM Release, then audits `cases()` for leaks on the JIT.
fn check_everywhere(name: &str, source: &str, expected: &[&str]) {
    let result = expected.last().unwrap();
    let (dir, file) = write_case(
        name,
        &format!(
            "{source}\nasync fn main() {{\n    println(\"{{await cases()}}\")\n}}\n\ntest \"cases\" {{\n    assert await cases() == {result}\n}}\n"
        ),
    );
    let mut runs = vec![("jit", run(avocet().arg("run").arg(&file)))];
    for (backend, arg) in [("debug", None), ("release", Some("--release"))] {
        let exe = dir.join(format!("{backend}{}", std::env::consts::EXE_SUFFIX));
        let mut build = avocet();
        build.arg("build").args(arg).arg("-o").arg(&exe).arg(&file);
        let (ok, _, err) = run(&mut build);
        assert!(ok, "{name} {backend}: {err}");
        runs.push((backend, run(&mut Command::new(&exe))));
    }
    for (backend, (ok, out, err)) in runs {
        assert!(ok, "{name} {backend}: {err}");
        assert_eq!(
            out.lines().collect::<Vec<_>>(),
            expected,
            "{name} {backend}"
        );
    }
    let (ok, out, err) = run(avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&file));
    assert!(ok && out.contains("1 passed"), "{name}: {out}{err}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn mut_parameters_write_back_across_suspension() {
    check_everywhere("mut", MUT, MUT_EXPECTED);
}

#[test]
fn frames_and_tasks_keep_every_value_type() {
    check_everywhere("types", TYPES, TYPES_EXPECTED);
}

#[test]
fn cancelled_frames_write_back_and_release_their_values() {
    check_everywhere("lifetimes", LIFETIMES, LIFETIMES_EXPECTED);
}

/// The original report: a transaction API with `mut self`, `u64`, a map, `await`, `?` and `defer`.
#[test]
fn async_await_example_runs() {
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/hotfix/solved/async_await.avo");
    let source = fs::read_to_string(example).unwrap();
    let cases = r#"
pub async fn cases() -> i64 {
    let mut tx = Tx { id: 0 }
    println("{await tx.insert("t", {"a": "b"}) ?? u64(0)} {tx.id}")
    println("{await tx.insert("t", {"a": "b"}) ?? u64(0)} {tx.id}")
    println("{await register_user(Pool {}, "a" + "@b", u8(20)) ?? u64(0)}")
    return 1
}
"#;
    check_everywhere(
        "example",
        &format!("{source}{cases}"),
        &["1 1", "2 2", "1", "1"],
    );
}

#[test]
fn division_in_an_async_body_traps_on_zero() {
    let (dir, file) = write_case(
        "division",
        "async fn divide(a: i64, b: i64) -> i64 {\n    let q = a / b\n    task.sleep_ms(1)\n    return q + a % b\n}\n\nasync fn main() {\n    println(\"{await divide(17, 5)}\")\n    println(\"{await divide(1, 0)}\")\n}\n",
    );
    for args in [&["run"][..], &["run", "--release"]] {
        let (ok, out, err) = run(avocet().args(args).arg(&file));
        assert!(!ok, "{args:?}: {out}");
        assert_eq!(out.trim_end(), "5", "{args:?}");
        assert!(err.contains("E3020"), "{args:?}: {err}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn misuse_of_async_mut_arguments_and_wide_task_results_are_rejected() {
    let cases = [
        (
            "overlap",
            "E2041",
            "async fn swap(a: mut i64, b: mut i64) {\n    a = b\n}\nasync fn main() {\n    let mut n = 1\n    await swap(n, n)\n}\n",
        ),
        (
            "immutable",
            "E2042",
            "async fn inc(a: mut i64) {\n    a += 1\n}\nasync fn main() {\n    let n = 1\n    await inc(n)\n}\n",
        ),
        (
            "wide_result",
            "E4017",
            "use std.arena\nasync fn main() {\n    let n = await task.scope(|s| async {\n        let h = s.spawn(|| async {\n            let mut pool = Pool.new<i64>()\n            pool.insert(3)\n        })\n        let id = await h\n        1\n    })\n    println(\"{n}\")\n}\n",
        ),
    ];
    for (name, code, source) in cases {
        let (dir, file) = write_case(name, source);
        let (ok, out, err) = run(avocet().arg("check").arg(&file));
        assert!(
            !ok && format!("{out}{err}").contains(code),
            "{name}: {out}{err}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
