//! Week 87 (FN-1, FN-3, P8, P9): function values of every value type and source.
//!
//! - Function values take, return and capture records, enums, tuples, optionals, results,
//!   generic record instances, lists, maps and other function values, with the results of
//!   direct calls, under the strict allocation audit and in Debug and Release.
//! - Functions, instantiated generics (`ident<i64>`, `ui.text<Msg>`), lambdas with captures and
//!   tuple variant constructors become function values, also from another module or package.
//! - Lists of payload enums and generic record instances are released natively (P8, P9).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_w87_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

/// Checks `args`, runs its tests under the strict audit and returns the stdout of `run`, a
/// Debug build and a Release build.
fn every_backend(
    args: &[&std::ffi::OsStr],
    dir: &Path,
    passed: &str,
) -> Vec<(&'static str, String)> {
    let check = avocet().arg("check").args(args).output().unwrap();
    assert!(check.status.success(), "{}", text(&check));
    let test = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .args(args)
        .output()
        .unwrap();
    assert!(test.status.success(), "{}", text(&test));
    assert!(text(&test).contains(passed), "{}", text(&test));

    let stdout = |output: &Output| String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    let run = avocet().arg("run").args(args).output().unwrap();
    assert!(run.status.success(), "run: {}", text(&run));
    let mut runs = vec![("run", stdout(&run))];
    let executable = dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });
    for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&executable)
            .args(args)
            .output()
            .unwrap();
        assert!(build.status.success(), "{profile} build: {}", text(&build));
        let run = Command::new(&executable).output().unwrap();
        assert!(run.status.success(), "{profile} run: {}", text(&run));
        runs.push((profile, stdout(&run)));
    }
    runs
}

#[test]
fn function_values_of_every_type_match_direct_calls() {
    let fixture = repo().join("tests/ui/pass/function_values_abi.avo");
    let dir = scratch("abi");
    for (backend, stdout) in every_backend(&[fixture.as_os_str()], &dir, "6 passed; 0 failed") {
        assert_eq!(stdout, "12 z\n<s>\n3\nx\n2\n2\n2\n14\n7\n4\n", "{backend}");
    }
}

#[test]
fn function_values_of_another_module_run_in_every_backend() {
    let main = repo().join("tests/ui/modules/fnvalues_main.avo");
    let dir = scratch("modules");
    for (backend, stdout) in every_backend(&[main.as_os_str()], &dir, "2 passed; 0 failed") {
        assert_eq!(stdout, "8\n5\n2\n3\ns\n", "{backend}");
    }
}

#[test]
fn function_values_of_a_dependency_package_run_in_every_backend() {
    let root = scratch("packages");
    write(
        &root.join("Avocet.toml"),
        "[workspace]\nmembers = [\"ui\", \"app\"]\ndefault-member = \"app\"\n",
    );
    write(
        &root.join("ui/Avocet.toml"),
        "[package]\nname = \"ui\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    );
    write(
        &root.join("ui/src/lib.avo"),
        r#"pub fn text<M>(msg: M, s: str) -> [M] {
    let mut out = [msg]
    if s.len() > 1 {
        out.push(msg)
    }
    return out
}

pub fn count(xs: [str]) -> i64 {
    return xs.len()
}
"#,
    );
    write(
        &root.join("app/Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nui = { path = \"../ui\" }\n",
    );
    write(
        &root.join("app/src/main.avo"),
        r#"use ui

enum Msg {
    Inc
    Set(i64)
}

fn render(view: fn(Msg, str) -> [Msg], m: Msg, s: str) -> i64 {
    return view(m, s).len()
}

fn measure(size: fn([str]) -> i64, xs: [str]) -> i64 {
    return size(xs)
}

test "package function values" {
    assert render(ui.text<Msg>, Msg.Set(1), "ab") == ui.text<Msg>(Msg.Set(1), "ab").len()
    let size = ui.count
    assert measure(size, ["x", "y"]) == 2
}

fn main() {
    println(render(ui.text<Msg>, Msg.Inc, "ab"))
    let extra = ["x", "y", "z"]
    println(render(|m: Msg, s: str| ui.text<Msg>(m, s + extra[0]), Msg.Inc, "a"))
    println(measure(ui.count, extra))
    let view = ui.text<Msg>
    println(view(Msg.Set(2), "q").len())
}
"#,
    );
    let manifest = root.join("Avocet.toml");
    let out = scratch("packages_out");
    for (backend, stdout) in every_backend(
        &["--manifest-path".as_ref(), manifest.as_os_str()],
        &out,
        "1 passed; 0 failed",
    ) {
        assert_eq!(stdout, "2\n2\n3\n1\n", "{backend}");
    }
}

#[test]
fn u64_function_values_work_across_backends_and_boundaries() {
    let dir = scratch("u64_fn_values");
    let source = dir.join("u64_fn_values.avo");
    write(
        &source,
        r#"enum Msg {
    Set(u64)
}

struct Holder {
    f: fn(u64) -> u64
    label: str
}

fn ident<T>(x: T) -> T {
    return x
}

fn add_u64(a: u64, b: u64) -> u64 {
    return a + b
}

fn sub_u64(a: u64, b: u64) -> u64 {
    return a - b
}

fn apply(f: fn(u64) -> u64, x: u64) -> u64 {
    return f(x)
}

fn compose(f: fn(u64) -> u64, g: fn(u64) -> u64) -> fn(u64) -> u64 {
    return |x: u64| f(g(x))
}

fn make_adder(k: u64) -> fn(u64) -> u64 {
    return |x: u64| x + k
}

fn head_or_none(xs: [u64]) -> u64? {
    if xs.len() == 0 {
        return none
    }
    return Some(xs[0])
}

fn sink_u64(x: u64) {
    let _ = x
}

async fn apply_async(f: fn(u64) -> u64, x: u64) -> u64 {
    task.sleep_ms(1)
    return f(x)
}

test "u64 function values cover boundaries, captures, storage, and async" {
    let zero: u64 = 0
    let signed_max: u64 = 9223372036854775807
    let hi: u64 = 9223372036854775808
    let max: u64 = 18446744073709551615

    let id_fn: fn(u64) -> u64 = ident<u64>
    assert id_fn(zero) == zero
    assert id_fn(signed_max) == signed_max
    assert id_fn(hi) == hi
    assert id_fn(max) == max

    let ret_max: fn() -> u64 = || max
    assert ret_max() == max
    assert f64(ret_max()) == 18446744073709551616.0
    assert ret_max() / 2 == signed_max
    assert ret_max() % 10 == 5

    let add_fn: fn(u64, u64) -> u64 = add_u64
    let sub_fn: fn(u64, u64) -> u64 = sub_u64
    assert add_fn(hi, 7) == 9223372036854775815
    assert add_fn(hi, 7) > signed_max
    assert sub_fn(max, 5) == 18446744073709551610

    let adder = make_adder(10)
    let plus15 = compose(make_adder(5), adder)
    assert apply(plus15, 18446744073709551600) == max

    let sink: fn(u64) -> () = sink_u64
    sink(max)

    let mk: fn(u64) -> Msg = Msg.Set
    match mk(max) {
        Msg.Set(v) => { assert v == max }
    }

    let h = Holder { f: adder, label: "u64" }
    assert h.f(hi) == 9223372036854775818

    let fns: [fn(u64) -> u64] = [id_fn, adder]
    assert fns[0](max) == max
    assert fns[1](hi) == 9223372036854775818

    let m: {i64: fn(u64) -> u64} = {1: adder, 2: id_fn}
    match m.get(1) {
        Some(g) => { assert g(hi) == 9223372036854775818 }
        none => { assert false }
    }

    let pair: (fn(u64) -> u64, u64) = (id_fn, max)
    assert pair.0(pair.1) == max

    let opt: (fn(u64) -> u64)? = Some(adder)
    match opt {
        Some(g) => { assert g(hi) == 9223372036854775818 }
        none => { assert false }
    }

    let res_fn: Result<fn(u64) -> u64, str> = Ok(id_fn)
    match res_fn {
        Ok(g) => { assert g(max) == max }
        Err(_) => { assert false }
    }

    let head_fn: fn([u64]) -> u64? = head_or_none
    let xs: [u64] = [max]
    match head_fn(xs) {
        Some(v) => { assert v == max }
        none => { assert false }
    }

    let async_val = await apply_async(adder, hi)
    assert async_val == 9223372036854775818
}

pub fn main() {
    let hi: u64 = 9223372036854775808
    let max: u64 = 18446744073709551615
    let id_fn: fn(u64) -> u64 = ident<u64>
    let adder = make_adder(10)
    let plus15 = compose(make_adder(5), adder)
    let ret_max: fn() -> u64 = || max
    let mk: fn(u64) -> Msg = Msg.Set
    let head_fn: fn([u64]) -> u64? = head_or_none
    let sink: fn(u64) -> () = sink_u64
    sink(max)

    let v0 = id_fn(0)
    let v1 = apply(plus15, 18446744073709551600)
    let v2 = ret_max() / 2
    println("{v0}")
    println("{v1}")
    println("{v2}")
    match mk(hi) {
        Msg.Set(v) => println(v),
    }
    let m: {i64: fn(u64) -> u64} = {1: adder}
    match m.get(1) {
        Some(g) => println(g(hi)),
        none => println("none"),
    }
    let xs: [u64] = [max]
    match head_fn(xs) {
        Some(v) => println(v),
        none => println("none"),
    }
}
"#,
    );
    let expected = "0\n18446744073709551615\n9223372036854775807\n9223372036854775808\n9223372036854775818\n18446744073709551615\n";
    for (backend, stdout) in every_backend(&[source.as_os_str()], &dir, "1 passed; 0 failed") {
        assert_eq!(stdout, expected, "{backend}");
    }

    // Verify Release compiles every function with LLVM (no Cranelift fallback) when LLVM exists.
    let rel_exe = dir.join(if cfg!(windows) {
        "u64_rel.exe"
    } else {
        "u64_rel"
    });
    let rel = avocet()
        .args(["build", "--release", "-o"])
        .arg(&rel_exe)
        .arg(&source)
        .output()
        .unwrap();
    assert!(rel.status.success(), "{}", text(&rel));
    let rel_text = text(&rel);
    if rel_text.contains("LLVM -O3:") {
        let counts = rel_text
            .split("llvm-fns=")
            .nth(1)
            .and_then(|s| s.split([']', ',', '\n']).next())
            .unwrap_or_else(|| panic!("{rel_text}"));
        let (k, n) = counts.split_once('/').unwrap();
        assert_eq!(k, n, "unexpected Cranelift fallback:\n{rel_text}");
    } else {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
            "{rel_text}"
        );
    }

    // Verify WASM still rejects function values with E4017.
    let wasm = avocet()
        .args(["check", "--target", "wasm32-wasip2"])
        .arg(&source)
        .output()
        .unwrap();
    assert_eq!(wasm.status.code(), Some(1), "{}", text(&wasm));
    assert!(text(&wasm).contains("E4017"), "{}", text(&wasm));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn u64_function_values_trap_consistently_and_cross_cranelift_llvm_boundary() {
    let dir = scratch("u64_fn_traps_mixed");

    // 1. Overflow and conversion traps through indirect `fn(u64) -> u64` calls.
    let trap_cases = [
        (
            "add_overflow",
            "fn add1(x: u64) -> u64 { return x + 1 }\npub fn main() {\n    let f: fn(u64) -> u64 = add1\n    let max: u64 = 18446744073709551615\n    println(f(max))\n}\n",
            "E3021",
        ),
        (
            "narrow_i64_overflow",
            "fn id_u64(x: u64) -> u64 { return x }\npub fn main() {\n    let f: fn(u64) -> u64 = id_u64\n    let hi: u64 = 9223372036854775808\n    let bad: i64 = i64(f(hi))\n    println(bad)\n}\n",
            "E3021",
        ),
        (
            "div_zero",
            "fn div_u64(a: u64, b: u64) -> u64 { return a / b }\npub fn main() {\n    let f: fn(u64, u64) -> u64 = div_u64\n    let max: u64 = 18446744073709551615\n    println(f(max, 0))\n}\n",
            "E3020",
        ),
    ];
    for (name, code, expected_code) in trap_cases {
        let path = dir.join(format!("{name}.avo"));
        write(&path, code);
        let run = avocet().arg("run").arg(&path).output().unwrap();
        assert_eq!(run.status.code(), Some(101), "{name} run: {}", text(&run));
        assert!(
            text(&run).contains(expected_code),
            "{name} run: {}",
            text(&run)
        );

        for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
            let bin = dir.join(format!("{name}_{profile}{}", std::env::consts::EXE_SUFFIX));
            let build = avocet()
                .arg("build")
                .args(flags)
                .arg("-o")
                .arg(&bin)
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                build.status.success(),
                "{name} {profile} build: {}",
                text(&build)
            );
            let out = Command::new(&bin).output().unwrap();
            assert_eq!(
                out.status.code(),
                Some(101),
                "{name} {profile} exec: {}",
                text(&out)
            );
            assert!(
                text(&out).contains(expected_code),
                "{name} {profile} exec: {}",
                text(&out)
            );
        }
    }

    // 2. Bidirectional Cranelift/LLVM boundary: force `clif_caller` and `clif_maker` onto
    //    Cranelift (via `"{id.index}"` string interpolation) while `make_adder` and `main`
    //    compile with LLVM.
    let mixed_src = dir.join("mixed_u64_fn.avo");
    write(
        &mixed_src,
        r#"fn make_adder(k: u64) -> fn(u64) -> u64 {
    return |x: u64| x + k
}

fn clif_caller(f: fn(u64) -> u64, x: u64) -> u64 {
    let mut p = std.arena.Pool.new<i64>()
    let id = p.insert(0)
    let _ = "{id.index}"
    return f(x)
}

fn clif_maker(k: u64) -> fn(u64) -> u64 {
    let mut p = std.arena.Pool.new<i64>()
    let id = p.insert(0)
    let _ = "{id.index}"
    return |x: u64| x + k
}

pub fn main() {
    let hi: u64 = 9223372036854775808
    let llvm_adder = make_adder(10)
    let clif_adder = clif_maker(20)
    println(clif_caller(llvm_adder, hi))
    println(clif_adder(hi))
}
"#,
    );
    let mixed_bin = dir.join(format!("mixed{}", std::env::consts::EXE_SUFFIX));
    let build = avocet()
        .env("AVOCET_TEST_CRANELIFT_FNS", "clif_*")
        .args([
            "build",
            "--release",
            "--allow-cranelift-fallback",
            "--verbose",
            "-o",
        ])
        .arg(&mixed_bin)
        .arg(&mixed_src)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", text(&build));
    let build_text = text(&build);
    if build_text.contains("LLVM -O3:") {
        assert!(
            build_text.contains("clif_caller") && build_text.contains("clif_maker"),
            "expected clif_caller and clif_maker fallback:\n{build_text}"
        );
    }
    let exec = Command::new(&mixed_bin)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap();
    assert!(exec.status.success(), "{}", text(&exec));
    assert_eq!(
        String::from_utf8_lossy(&exec.stdout).replace("\r\n", "\n"),
        "9223372036854775818\n9223372036854775828\n"
    );

    let _ = fs::remove_dir_all(&dir);
}
