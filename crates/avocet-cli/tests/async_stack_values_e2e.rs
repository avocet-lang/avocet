#![cfg(feature = "mlir")]
//! Records and lists that an async body creates keep their value after `task.sleep_ms`, on every
//! native backend. The poll function returns there, so they cannot live in its stack frame.
use std::{fs, path::PathBuf, process::Command};

const CASES: &str = r#"
struct P { x: i64, y: i64 }
struct O { p: P, n: i64 }

impl P {
    async fn later(self, k: i64) -> i64 {
        let q = [self.x + k, self.y]
        task.sleep_ms(1)
        return q[0] * 10 + q[1]
    }
}

fn bump(n: mut i64) {
    n += 1
}

async fn record(k: i64) -> i64 {
    let p = P { x: k, y: 7 }
    task.sleep_ms(1)
    return p.x * 10 + p.y
}

async fn list(k: i64) -> i64 {
    let xs = [k, 2, 5]
    await task.sleep_ms(1)
    let mut sum = xs.len
    for x in xs {
        sum = sum * 10 + x
        task.sleep_ms(1)
    }
    return sum
}

async fn writes(k: i64) -> i64 {
    let mut p = P { x: k, y: 1 }
    let mut xs = [k, 2]
    p.x = 4
    task.sleep_ms(1)
    p.y += 1
    xs[1] = 5
    bump(p.x)
    bump(xs[0])
    task.sleep_ms(1)
    return p.x * 1000 + p.y * 100 + xs[0] * 10 + xs[1]
}

async fn nested(k: i64) -> i64 {
    let mut o = O { p: P { x: k, y: 2 }, n: 3 }
    let mut grid = [[k, 1], [5, 6]]
    let ps = [P { x: 1, y: 2 }, P { x: 8, y: 9 }]
    let inner = o.p
    task.sleep_ms(1)
    o.p.x = 9
    grid[1][0] = 4
    task.sleep_ms(1)
    return inner.x * 10000 + o.p.x * 1000 + o.n * 100 + grid[1][0] * 10 + ps[1].x
}

async fn copied(k: i64) -> i64 {
    let mut a = P { x: k, y: 2 }
    let b = a
    a.x = 9
    task.sleep_ms(1)
    a.y = 8
    return a.x * 1000 + a.y * 100 + b.x * 10 + b.y
}

async fn looped(k: i64) -> i64 {
    let mut kept = P { x: 0, y: 0 }
    let mut sum = 0
    for i in 0..4 {
        let p = P { x: i, y: k }
        let xs = [i, i + 1]
        task.sleep_ms(1)
        if i % 2 == 0 {
            sum += p.x * p.y + xs[1]
        } else {
            sum += kept.x
        }
        kept = p
    }
    task.sleep_ms(1)
    return sum * 100 + kept.x * 10 + kept.y
}

async fn branches(k: i64) -> i64 {
    let p = if k > 2 { P { x: k, y: 1 } } else { P { x: 0, y: 2 } }
    let xs = [k, 4]
    if k > 5 {
        task.sleep_ms(1)
    }
    return p.x * 100 + p.y * 10 + xs[1]
}

async fn cleaned(k: i64) -> Result<i64, str> {
    let p = P { x: k, y: 7 }
    let names = ["a" + "b", "c"]
    task.sleep_ms(1)
    if p.y == k {
        return Err(names[0])
    }
    return Ok(p.x + p.y + names[1].len)
}

async fn unsuspended(k: i64) -> i64 {
    let p = P { x: k, y: 1 }
    let xs = [k, 2]
    let n = p.x + xs[1]
    task.sleep_ms(1)
    let q = P { x: n, y: 2 }
    return q.x * 10 + q.y
}

async fn spawned(k: i64) -> i64 {
    return await task.scope(|s| async {
        let own = P { x: 1, y: 2 }
        let handle = s.spawn(|| async {
            let p = P { x: k, y: 7 }
            let xs = [k, 2]
            task.sleep_ms(2)
            return p.x * 100 + p.y * 10 + xs[1]
        })
        task.sleep_ms(1)
        let got = await handle
        return got * 10 + own.y
    })
}

async fn timed(k: i64) -> Result<i64, str> {
    return await task.timeout(5, || async {
        let p = P { x: k, y: 7 }
        let xs = [k, 2]
        task.sleep_ms(1000)
        return Ok(p.x + xs[1])
    })
}

async fn calls(k: i64) -> i64 {
    let p = P { x: k, y: 1 }
    let a = await p.later(1)
    let b = await record(k)
    return p.x * 10000 + a * 100 + b
}

async fn results() -> [i64] {
    let mut out: [i64] = []
    out.push(await record(3))
    out.push(await list(3))
    out.push(await writes(3))
    out.push(await nested(3))
    out.push(await copied(3))
    out.push(await looped(3))
    out.push(await branches(3))
    out.push(await branches(6))
    out.push(await cleaned(3) ?? 0)
    out.push(await cleaned(7) ?? 0)
    out.push(await unsuspended(3))
    out.push(await spawned(3))
    out.push(await calls(3))
    out.push(await timed(3) ?? -1)
    return out
}
"#;

const EXPECTED: &[&str] = &[
    "37", "3325", "5245", "39348", "9832", "1233", "314", "614", "11", "0", "52", "3722", "34137",
    "-1",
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

fn case(name: &str, tail: &str) -> (PathBuf, PathBuf) {
    let dir =
        std::env::temp_dir().join(format!("avocet_async_stack_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("case.avo");
    fs::write(&file, format!("{CASES}{tail}")).unwrap();
    (dir, file)
}

#[test]
fn values_survive_suspension_on_every_native_backend() {
    let (dir, file) = case(
        "values",
        "\nasync fn main() {\n    for value in await results() {\n        println(value)\n    }\n}\n",
    );
    let mut runs = vec![("jit", run(avocet().arg("run").arg(&file)))];
    for (backend, arg) in [("debug", None), ("release", Some("--release"))] {
        let exe = dir.join(format!("{backend}{}", std::env::consts::EXE_SUFFIX));
        let mut build = avocet();
        build.arg("build").args(arg).arg("-o").arg(&exe).arg(&file);
        let (ok, _, err) = run(&mut build);
        assert!(ok, "{backend}: {err}");
        runs.push((backend, run(&mut Command::new(&exe))));
    }
    for (backend, (ok, out, err)) in runs {
        assert!(ok, "{backend}: {err}");
        assert_eq!(out.lines().collect::<Vec<_>>(), EXPECTED, "{backend}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn values_kept_across_suspension_are_released_once() {
    let checks: String = EXPECTED
        .iter()
        .enumerate()
        .map(|(i, value)| format!("    assert out[{i}] == {value}\n"))
        .collect();
    let (dir, file) = case(
        "audit",
        &format!("\ntest \"cases\" {{\n    let out = await results()\n{checks}}}\n"),
    );
    let (ok, out, err) = run(avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&file));
    assert!(ok && out.contains("1 passed"), "{out}{err}");
    fs::remove_dir_all(dir).unwrap();
}
