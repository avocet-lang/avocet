//! Results, traps and ownership of inline std.par kernels across the native backends.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const TRAPS: &[(&str, &str)] = &[
    ("short", "E3012"),
    ("long", "E3012"),
    ("fused-mismatch", "E3012"),
    ("divide", "E3020"),
    ("overflow", "E3021"),
    ("cast-overflow", "E3021"),
    ("reduce-overflow", "E3021"),
    ("ordered-traps", "E3021"),
    ("clamp-float", "E3025"),
    ("clamp-nan-lo", "E3025"),
    ("clamp-nan-hi", "E3025"),
    ("clamp-int", "E3025"),
    ("clamp-u32", "E3025"),
    ("shift-neg", "E3024"),
    ("shift-wide", "E3024"),
    ("arg-once-trap", "E3020"),
    ("clamp-trap-order", "E3025"),
];

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(case: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("avocet_std_par_{case}_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/llvm_values/std_par.avo")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn run_cases(dir: &Path, run: impl Fn() -> Command) -> Output {
    let execute = |case| {
        let input = dir.join("case.txt");
        fs::write(&input, format!("{case}\n")).unwrap();
        run().stdin(File::open(&input).unwrap()).output().unwrap()
    };
    let success = execute("values");
    assert!(success.status.success(), "{success:?}");
    assert_eq!(stdout(&success), "true\n");
    for (case, code) in TRAPS {
        let output = execute(case);
        assert_eq!(output.status.code(), Some(101), "{case}: {output:?}");
        assert!(output.stdout.is_empty(), "{case}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(code),
            "{case}: {output:?}"
        );
    }
    success
}

#[test]
fn std_par_jit() {
    let scratch = Scratch::new("jit");
    let output = avocet()
        .arg("test")
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg(fixture())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(stdout(&output).contains("1 passed; 0 failed"), "{output:?}");
    let mut source = fs::read_to_string(fixture()).unwrap();
    for (case, _) in TRAPS {
        source.push_str(&format!("\ntest \"trap {case}\" {{ trap(\"{case}\") }}\n"));
    }
    let path = scratch.0.join("traps.avo");
    fs::write(&path, source).unwrap();
    for (case, code) in TRAPS {
        let output = avocet()
            .args([
                "test",
                "--error-format=ai-json",
                "--filter",
                &format!("trap {case}"),
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{case}: {output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|err| panic!("{case}: {err}: {output:?}"));
        assert_eq!(report["diagnostics"][0]["code"], *code, "{case}: {report}");
    }
}

#[test]
fn std_par_native_executables() {
    let scratch = Scratch::new("aot");
    for mode in ["debug", "release"] {
        let exe = scratch
            .0
            .join(format!("{mode}{}", std::env::consts::EXE_SUFFIX));
        let ir = scratch.0.join("release.ll");
        let mut build = avocet();
        build.arg("build").arg(fixture()).arg("-o").arg(&exe);
        if mode == "release" {
            build.args(["--release", "--emit-llvm-ir"]).arg(&ir);
        }
        let build = build.output().unwrap();
        if mode == "release"
            && !build.status.success()
            && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
            && String::from_utf8_lossy(&build.stderr).contains("LLVM compiler unavailable")
        {
            continue;
        }
        assert!(build.status.success(), "{mode}: {build:?}");
        if mode == "release" {
            assert!(stdout(&build).contains("llvm-modules=1/1"), "{build:?}");
            assert_parallel_ir(&fs::read_to_string(&ir).unwrap());
        }
        let _output = run_cases(&scratch.0, || {
            let mut run = Command::new(&exe);
            run.env("AVOCET_DUMP_MAP_COUNTERS", "1");
            run
        });
        #[cfg(feature = "map-counters")]
        {
            let stderr = String::from_utf8_lossy(&_output.stderr);
            let counts = stderr
                .lines()
                .find_map(|line| line.strip_prefix("AVOCET_MAP_COUNTERS "))
                .unwrap_or_else(|| panic!("{mode}: missing allocation counters: {stderr}"));
            let counts: serde_json::Value = serde_json::from_str(counts).unwrap();
            assert!(
                counts["alloc_count"].as_u64().unwrap() >= 64,
                "{mode}: {counts}"
            );
            assert_eq!(
                counts["alloc_count"], counts["free_count"],
                "{mode}: {counts}"
            );
            assert_eq!(counts["live_objects"], 0, "{mode}: {counts}");
            assert_eq!(counts["live_bytes"], 0, "{mode}: {counts}");
        }
    }
}

fn assert_parallel_ir(ir: &str) {
    let body = |name: &str| {
        ir.split_once(&format!("@avocet_native_{name}("))
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0
    };
    for function in ["fused_dot", "fused_temporaries"] {
        let ir = body(function);
        assert!(ir.contains("call double @avocet_par_dot_f64"), "{ir}");
        assert!(!ir.contains("@avocet_par_alloc_list"), "{ir}");
    }
    let fused_map = body("fused_map");
    assert_eq!(
        fused_map
            .matches("call ptr @avocet_par_alloc_list_layout")
            .count(),
        1,
        "{fused_map}"
    );
    assert!(
        fused_map.contains("call double @llvm.sqrt.f64"),
        "{fused_map}"
    );
    let fused_reduce = body("fused_map_reduce");
    assert!(
        !fused_reduce.contains("@avocet_par_alloc_list"),
        "{fused_reduce}"
    );
    assert!(
        fused_reduce.contains("call double @llvm.sqrt.f64"),
        "{fused_reduce}"
    );
    let fused_rc = body("fused_relu_clamp");
    assert_eq!(
        fused_rc
            .matches("call ptr @avocet_par_alloc_list_layout")
            .count(),
        1,
        "{fused_rc}"
    );
    assert!(
        fused_rc.contains("call double @llvm.maximum.f64"),
        "{fused_rc}"
    );
    let fused_cm = body("fused_clamp_max_reduce");
    assert!(!fused_cm.contains("@avocet_par_alloc_list"), "{fused_cm}");
    assert!(
        fused_cm.contains("call double @llvm.maximum.f64"),
        "{fused_cm}"
    );
    let zip = body("checked_zip");
    assert_eq!(
        zip.matches("call void @avocet_aot_trap").count(),
        4,
        "{zip}"
    );
    let proved = body("proved_zip");
    assert_eq!(
        proved.matches("call void @avocet_aot_trap").count(),
        2,
        "{proved}"
    );
    for ir in [zip, proved] {
        assert!(
            !ir.contains("@avocet_trap_list_bounds")
                && !ir.contains("@avocet_list_get")
                && !ir.contains("@avocet_list_set"),
            "{ir}"
        );
    }
}

#[cfg(feature = "mlir")]
#[test]
fn std_par_wasm_runs_common_loops() {
    let scratch = Scratch::new("wasm");
    let src = scratch.0.join("parallel.avo");
    let wasm = scratch.0.join("parallel.wasm");
    fs::write(
        &src,
        r#"use std.par
fn mapped(a: [i64]) -> [i64] { return par.map(a, |x| x + 1) }
fn zipped(a: [i64]) -> [i64] { return par.zip_map(a, a, |x, y| x + y) }
fn reduced(a: [i64]) -> i64 { return par.reduce(a, 0, |acc, x| acc + x) }
pub fn main() { println(reduced(zipped(mapped([1, 2])))) }
"#,
    )
    .unwrap();
    for command in ["check", "build"] {
        let mut invocation = avocet();
        invocation
            .args([command, "--target=wasm32-wasip2"])
            .arg(&src);
        if command == "build" {
            invocation.arg("-o").arg(&wasm);
        }
        let output = invocation.output().unwrap();
        assert!(output.status.success(), "{command}: {output:?}");
    }
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required"
    );
    if available {
        let component = scratch.0.join("parallel.component.wasm");
        let output = Command::new("wasmtime")
            .args(["run", "-C", "cache=n"])
            .arg(if component.exists() {
                &component
            } else {
                &wasm
            })
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(stdout(&output), "10\n");
    }
}

#[test]
fn std_par_cross_module_user_functions() {
    let scratch = Scratch::new("cross_module");
    let base = scratch.0.join("base.avo");
    let helper = scratch.0.join("helper.avo");
    let main = scratch.0.join("main.avo");
    fs::write(
        &base,
        r#"const BASE_OFFSET: f64 = 0.5

pub fn shift(x: f64) -> f64 {
    return x + BASE_OFFSET
}
"#,
    )
    .unwrap();
    fs::write(
        &helper,
        r#"use base

const BIAS: f64 = 1.0

fn inner(x: f64) -> f64 {
    let t = x * 2.0
    if t < 0.0 {
        return 0.0
    }
    return base.shift(t) + BIAS
}

pub fn shape(x: f64) -> f64 {
    return inner(x).clamp(0.0, 5.0)
}

pub fn max_pair(a: f64, b: f64) -> f64 {
    return a.max(b)
}
"#,
    )
    .unwrap();
    fs::write(
        &main,
        r#"use std.par
use helper as h

pub fn main() {
    let t: f64 = 99.0
    let xs: [f64] = [-2.0, 1.0, 4.0]
    let mapped = par.map(xs, |x| {
        let t = h.shape(x)
        h.max_pair(t, 1.0)
    })
    let direct = par.map(xs, h.shape)
    let best = par.reduce(mapped, 0.0, |a, x| h.max_pair(a, x))
    println("{t} {mapped[0]} {mapped[1]} {mapped[2]} {direct[0]} {direct[1]} {best}")
}

test "cross-module kernel functions" {
    let xs: [f64] = [-2.0, 1.0, 4.0]
    let mapped = par.map(xs, |x| h.shape(x))
    assert mapped[0] == 0.0
    assert mapped[1] == 3.5
    assert mapped[2] == 5.0
}
"#,
    )
    .unwrap();

    let check = avocet().arg("check").arg(&main).output().unwrap();
    assert!(check.status.success(), "{check:?}");

    let test = avocet().arg("test").arg(&main).output().unwrap();
    assert!(test.status.success(), "{test:?}");
    assert!(stdout(&test).contains("1 passed; 0 failed"), "{test:?}");

    let expected = "99 1 3.5 5 0 3.5 5\n";
    for mode in ["debug", "release"] {
        let exe = scratch
            .0
            .join(format!("{mode}{}", std::env::consts::EXE_SUFFIX));
        let mut build = avocet();
        build.arg("build").arg(&main).arg("-o").arg(&exe);
        if mode == "release" {
            build.arg("--release");
        }
        let build = build.output().unwrap();
        if mode == "release"
            && !build.status.success()
            && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
            && String::from_utf8_lossy(&build.stderr).contains("LLVM compiler unavailable")
        {
            continue;
        }
        assert!(build.status.success(), "{mode}: {build:?}");
        if mode == "release" {
            assert!(stdout(&build).contains("llvm-modules=3/3"), "{build:?}");
        }
        let run = Command::new(&exe).output().unwrap();
        assert!(run.status.success(), "{mode}: {run:?}");
        assert_eq!(stdout(&run), expected, "{mode}");
    }
}
