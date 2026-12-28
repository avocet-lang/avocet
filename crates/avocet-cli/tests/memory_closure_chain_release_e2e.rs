//! Hotfix 11j: iterative deferred release of deep direct and mixed closure chains across
//! JIT, Debug, strict LLVM Release, and WASM (`wasm32-wasip2`).
//!
//! - Direct 200,000-step closure chains with a shared middle closure.
//! - 200,000-step chains through closure lists only and through closure maps only.
//! - Mixed 200,000-step closure chains interposing lists, nested lists, maps, pools, tuples,
//!   records, enums, `Option`, and `Result`.
//! - Pinned closures (head and shared midpoint) in 200,000-step native chains under strict
//!   allocation auditing.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct TestTempDir(PathBuf);

impl TestTempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "avocet_closure_chain_{name}_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, contents).unwrap();
        path
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const DIRECT_CHAIN_SOURCE: &str = r#"
fn build_direct(steps: i64) -> i64 {
    let mut f: fn(i64) -> i64 = |x: i64| x
    let mut saved: fn(i64) -> i64 = |x: i64| x
    for i in 0..steps {
        let g = f
        f = |x: i64| g(x) + 1
        if i == 10 {
            saved = f
        }
    }
    // Drop the 200,000-step head first while `saved` retains the shared tail.
    f = |x: i64| x
    return saved(31) + f(0)
}

test "direct 200k closure chain with shared middle closure" {
    assert build_direct(200000) == 42
}

pub fn main() {
    println(build_direct(200000))
}
"#;

const MIXED_CHAIN_SOURCE: &str = r#"
use std.arena

struct Holder {
    call: fn(i64) -> i64
}

enum BoxedFn {
    Wrap(fn(i64) -> i64)
    Empty
}

fn call_list(xs: [fn(i64) -> i64], x: i64) -> i64 {
    let h = xs[0]
    return h(x)
}

fn wrap_list(g: fn(i64) -> i64) -> fn(i64) -> i64 {
    let xs: [fn(i64) -> i64] = [g]
    return |x: i64| call_list(xs, x) + 1
}

fn call_nested_list(nested: [[fn(i64) -> i64]], x: i64) -> i64 {
    let row = nested[0]
    let h = row[0]
    return h(x)
}

fn wrap_nested_list(g: fn(i64) -> i64) -> fn(i64) -> i64 {
    let inner: [fn(i64) -> i64] = [g]
    let nested: [[fn(i64) -> i64]] = [inner]
    return |x: i64| call_nested_list(nested, x) + 1
}

fn call_map(m: {str: fn(i64) -> i64}, x: i64) -> i64 {
    match m.get("k") {
        Some(h) => { return h(x) }
        none => { return x }
    }
}

fn wrap_map(g: fn(i64) -> i64) -> fn(i64) -> i64 {
    let m: {str: fn(i64) -> i64} = {"k": g}
    return |x: i64| call_map(m, x) + 1
}

fn call_pool(p: Pool<fn(i64) -> i64>, id: Id<fn(i64) -> i64>, x: i64) -> i64 {
    match p.get(id) {
        Some(h) => { return h(x) }
        none => { return x }
    }
}

// A closure cannot capture the mutable pool that `insert` needs, so it captures a parameter.
fn capture_pool(p: Pool<fn(i64) -> i64>, id: Id<fn(i64) -> i64>) -> fn(i64) -> i64 {
    return |x: i64| call_pool(p, id, x) + 1
}

fn wrap_pool(g: fn(i64) -> i64) -> fn(i64) -> i64 {
    let mut p: Pool<fn(i64) -> i64> = std.arena.Pool.new()
    let id = p.insert(g)
    return capture_pool(p, id)
}

fn call_tuple(t: (fn(i64) -> i64, i64), x: i64) -> i64 {
    let h = t.0
    return h(x) + t.1
}

fn wrap_tuple(g: fn(i64) -> i64) -> fn(i64) -> i64 {
    let t: (fn(i64) -> i64, i64) = (g, 1)
    return |x: i64| call_tuple(t, x)
}

fn wrap_record(g: fn(i64) -> i64) -> fn(i64) -> i64 {
    let h = Holder { call: g }
    return |x: i64| h.call(x) + 1
}

fn call_enum(e: BoxedFn, x: i64) -> i64 {
    match e {
        BoxedFn.Wrap(h) => { return h(x) }
        BoxedFn.Empty => { return x }
    }
}

fn wrap_enum(g: fn(i64) -> i64) -> fn(i64) -> i64 {
    let e = BoxedFn.Wrap(g)
    return |x: i64| call_enum(e, x) + 1
}

fn call_option(opt: (fn(i64) -> i64)?, x: i64) -> i64 {
    match opt {
        Some(h) => { return h(x) }
        none => { return x }
    }
}

fn wrap_option(g: fn(i64) -> i64) -> fn(i64) -> i64 {
    let opt: (fn(i64) -> i64)? = Some(g)
    return |x: i64| call_option(opt, x) + 1
}

fn call_result(res: Result<fn(i64) -> i64, i64>, x: i64) -> i64 {
    match res {
        Ok(h) => { return h(x) }
        Err(err) => { return x + err }
    }
}

fn wrap_result(g: fn(i64) -> i64) -> fn(i64) -> i64 {
    let res: Result<fn(i64) -> i64, i64> = Ok(g)
    return |x: i64| call_result(res, x) + 1
}

fn build_mixed(steps: i64) -> i64 {
    let mut f: fn(i64) -> i64 = |x: i64| x
    let mut saved: fn(i64) -> i64 = |x: i64| x
    for i in 0..steps {
        let g = f
        let kind = i % 9
        if kind == 0 {
            f = wrap_list(g)
        } else if kind == 1 {
            f = wrap_nested_list(g)
        } else if kind == 2 {
            f = wrap_map(g)
        } else if kind == 3 {
            f = wrap_pool(g)
        } else if kind == 4 {
            f = wrap_tuple(g)
        } else if kind == 5 {
            f = wrap_record(g)
        } else if kind == 6 {
            f = wrap_enum(g)
        } else if kind == 7 {
            f = wrap_option(g)
        } else {
            f = wrap_result(g)
        }
        if i == 8 {
            saved = f
        }
    }
    f = |x: i64| x
    return saved(33) + f(0)
}

test "mixed 200k closure chain across all containers" {
    assert build_mixed(200000) == 42
}

pub fn main() {
    println(build_mixed(200000))
}
"#;

// Boxed values between the closures of a chain already broke the recursion before the hotfix, so
// these chains hold nothing but closures and one kind of container.
const CONTAINER_CHAIN_SOURCE: &str = r#"
fn call_list(xs: [fn(i64) -> i64], x: i64) -> i64 {
    let h = xs[0]
    return h(x)
}

fn wrap_list(g: fn(i64) -> i64) -> fn(i64) -> i64 {
    let xs: [fn(i64) -> i64] = [g]
    return |x: i64| call_list(xs, x) + 1
}

fn call_map(m: {str: fn(i64) -> i64}, x: i64) -> i64 {
    match m.get("k") {
        Some(h) => { return h(x) }
        none => { return x }
    }
}

fn wrap_map(g: fn(i64) -> i64) -> fn(i64) -> i64 {
    let m: {str: fn(i64) -> i64} = {"k": g}
    return |x: i64| call_map(m, x) + 1
}

fn build(steps: i64, lists: bool) -> i64 {
    let mut f: fn(i64) -> i64 = |x: i64| x
    let mut saved: fn(i64) -> i64 = |x: i64| x
    for i in 0..steps {
        let g = f
        if lists {
            f = wrap_list(g)
        } else {
            f = wrap_map(g)
        }
        if i == 10 {
            saved = f
        }
    }
    f = |x: i64| x
    return saved(31) + f(0)
}

test "200k closure chains through lists and through maps" {
    assert build(200000, true) == 42
    assert build(200000, false) == 42
}

pub fn main() {
    println("{build(200000, true)} {build(200000, false)}")
}
"#;

const PINNED_CHAIN_SOURCE: &str = r#"
fn pinned_head(steps: i64) -> i64 {
    let mut f: fn(i64) -> i64 = |x: i64| x
    for i in 0..steps {
        let g = f
        f = |x: i64| g(x) + 1
    }
    let guard = ffi.pin(f)
    defer guard.release()
    f = |x: i64| x
    return f(42)
}

fn pinned_middle(steps: i64) -> i64 {
    let mut f: fn(i64) -> i64 = |x: i64| x
    let mut mid: fn(i64) -> i64 = |x: i64| x
    for i in 0..steps {
        let g = f
        f = |x: i64| g(x) + 1
        if i == 10 {
            mid = f
        }
    }
    let guard = ffi.pin(mid)
    defer guard.release()
    let val = mid(31)
    f = |x: i64| x
    mid = |x: i64| x
    return val + f(0) + mid(0)
}

test "pinned 200k closure chains park and drain on release" {
    assert pinned_head(200000) == 42
    assert pinned_middle(200000) == 42
}

pub fn main() {
    println("{pinned_head(200000)} {pinned_middle(200000)}")
}
"#;

fn avocet() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
    command.env("AVOCET_STRICT_ALLOC_AUDIT", "1");
    command
}

fn text(output: &Output) -> String {
    format!(
        "{:?}\n{}{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn run(command: &mut Command) -> Output {
    command
        .output()
        .unwrap_or_else(|err| panic!("{command:?}: {err}"))
}

fn run_native_backends(name: &str, source: &str, expected_stdout: &str) {
    let dir = TestTempDir::new(name);
    let path = dir.write("main.avo", source);

    let check = run(avocet().arg("check").arg(&path));
    assert!(check.status.success(), "check: {}", text(&check));

    // JIT `test` under strict allocation auditing (`AVOCET_STRICT_ALLOC_AUDIT=1`).
    let test = run(avocet().arg("test").arg(&path));
    assert!(test.status.success(), "jit test: {}", text(&test));
    assert!(
        text(&test).contains("1 passed; 0 failed"),
        "jit test: {}",
        text(&test)
    );

    // JIT `run`.
    let jit_run = run(avocet().arg("run").arg(&path));
    assert!(jit_run.status.success(), "jit run: {}", text(&jit_run));
    assert_eq!(stdout(&jit_run), expected_stdout, "jit run");

    // Debug and strict LLVM Release AOT builds.
    for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let exe = dir
            .0
            .join(format!("{profile}{}", std::env::consts::EXE_SUFFIX));
        let build = run(avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&exe)
            .arg(&path));
        let report = text(&build);
        if profile == "release" {
            if report.contains("LLVM compiler unavailable")
                && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
            {
                continue;
            }
            let counts = report
                .split("llvm-fns=")
                .nth(1)
                .and_then(|s| s.split([']', ',', '\n']).next());
            let (compiled, total) = counts
                .and_then(|s| s.split_once('/'))
                .unwrap_or_else(|| panic!("missing LLVM function summary:\n{report}"));
            assert_eq!(compiled, total, "unexpected Cranelift fallback:\n{report}");
        }
        assert!(build.status.success(), "{profile} build: {report}");
        let exec = run(&mut Command::new(&exe));
        assert!(exec.status.success(), "{profile} exec: {}", text(&exec));
        assert_eq!(stdout(&exec), expected_stdout, "{profile} exec");
    }
}

#[cfg(feature = "mlir")]
fn run_wasm_backend(name: &str, source: &str, expected_stdout: &str) {
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required"
    );
    if !available {
        return;
    }
    let dir = TestTempDir::new(name);
    let path = dir.write("main.avo", source);

    let check = run(avocet()
        .args(["check", "--target=wasm32-wasip2"])
        .arg(&path));
    assert!(check.status.success(), "wasm check: {}", text(&check));

    let wasm = dir.0.join("program.wasm");
    let build = run(avocet()
        .env("AVOCET_WASM_HEAP_STATS", "1")
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&wasm)
        .arg(&path));
    assert!(build.status.success(), "wasm build: {}", text(&build));

    let component = run(Command::new("wasmtime")
        .args(["run", "-C", "cache=n"])
        .arg(wasm.with_extension("component.wasm")));
    assert!(
        component.status.success(),
        "wasm component: {}",
        text(&component)
    );
    assert_eq!(stdout(&component), expected_stdout, "wasm component");

    let core = run(Command::new("wasmtime")
        .args(["run", "-C", "cache=n"])
        .arg(&wasm));
    assert!(core.status.success(), "wasm core: {}", text(&core));
    assert_eq!(stdout(&core), expected_stdout, "wasm core");

    let stderr = String::from_utf8(core.stderr).unwrap();
    let stats: Vec<i64> = stderr.lines().map(|line| line.parse().unwrap()).collect();
    let [allocs, frees, _, live, _, _] = stats[..] else {
        panic!("unexpected WASM heap stats:\n{stderr}");
    };
    assert!(allocs >= 200_000, "{stderr}");
    assert_eq!((allocs, live), (frees, 0), "{stderr}");
}

#[test]
fn direct_200k_closure_chain_runs_in_native_backends() {
    run_native_backends("direct_native", DIRECT_CHAIN_SOURCE, "42\n");
}

#[test]
fn container_200k_closure_chains_run_in_native_backends() {
    run_native_backends("container_native", CONTAINER_CHAIN_SOURCE, "42 42\n");
}

#[test]
fn mixed_200k_closure_chain_runs_in_native_backends() {
    run_native_backends("mixed_native", MIXED_CHAIN_SOURCE, "42\n");
}

#[test]
fn pinned_200k_closure_chains_run_in_native_backends() {
    run_native_backends("pinned_native", PINNED_CHAIN_SOURCE, "42 42\n");
}

#[cfg(feature = "mlir")]
#[test]
fn direct_200k_closure_chain_runs_in_wasm() {
    run_wasm_backend("direct_wasm", DIRECT_CHAIN_SOURCE, "42\n");
}

#[cfg(feature = "mlir")]
#[test]
fn container_200k_closure_chains_run_in_wasm() {
    run_wasm_backend("container_wasm", CONTAINER_CHAIN_SOURCE, "42 42\n");
}

#[cfg(feature = "mlir")]
#[test]
fn mixed_200k_closure_chain_runs_in_wasm() {
    run_wasm_backend("mixed_wasm", MIXED_CHAIN_SOURCE, "42\n");
}
