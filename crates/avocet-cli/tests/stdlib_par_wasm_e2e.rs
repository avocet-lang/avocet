//! Cross-backend execution of std.par's common WASM loop lowering.

#[path = "support/backends.rs"]
mod backends;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn avocet(args: &[&str], file: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(args)
        .arg(file)
        .output()
        .unwrap()
}

fn combined(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn build_wasm(file: &Path, wasm: &Path, heap_stats: bool) {
    let out = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .env("AVOCET_WASM_HEAP_STATS", if heap_stats { "1" } else { "0" })
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(wasm)
        .arg(file)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", combined(&out));
}

fn wasmtime(wasm: &Path) -> Output {
    Command::new("wasmtime")
        .args(["run", "-C", "cache=n"])
        .arg(wasm)
        .output()
        .expect("Wasmtime CLI is required")
}

#[test]
fn std_par_avocet_bodies_match_native_on_wasm() {
    let source = r#"
use std.par
fn apply(f: fn([i64]) -> i64, xs: [i64]) -> i64 { return f(xs) }
pub fn main() {
    let i = par.sum_i64([1, 2, 3, 4, 5])
    let ie = par.sum_i64([])
    let indirect = apply(par.sum_i64, [10, 20, 30])
    let f32sum = par.sum_f32([f32(1.5), f32(2.5), f32(4.0)])
    let f32empty = par.sum_f32([])
    let f64sum = par.sum_f64([1.5, 2.5, 6.0])
    let f64empty = par.sum_f64([])
    let sax = par.scale_add([f32(1.0), f32(2.0), f32(3.0)], [f32(10.0), f32(20.0), f32(30.0)], f32(2.0))
    let saxe = par.scale_add([], [], f32(3.0))
    let dax = par.scale_add_f64([1.0, 2.0, 3.0], [10.0, 20.0, 30.0], 3.0)
    let daxe = par.scale_add_f64([], [], 3.0)
    let d32 = par.dot_f32([f32(1.0), f32(2.0), f32(3.0)], [f32(4.0), f32(5.0), f32(6.0)])
    let d32e = par.dot_f32([], [])
    let d64 = par.dot_f64([1.0, 2.0, 3.0], [4.0, 5.0, 6.0])
    let d64e = par.dot_f64([], [])
    println("i={i},{ie},{indirect}")
    println("f32={f32sum},{f32empty},{d32},{d32e}")
    println("f64={f64sum},{f64empty},{d64},{d64e}")
    println("saxpy={sax[0]},{sax[1]},{sax[2]},{saxe.len}")
    println("daxpy={dax[0]},{dax[1]},{dax[2]},{daxe.len}")
}
"#;
    let expected = "i=15,0,60\nf32=8,0,32,0\nf64=10,0,32,0\nsaxpy=12,24,36,0\ndaxpy=13,26,39,0\n";
    backends::check("std_par_wasm_bodies", source, expected, None, true);
}

#[test]
fn direct_calls_capture_and_named_function_match_native_on_wasm() {
    let source = r#"
use std.par
fn twice(x: i64) -> i64 { return x * 2 }
pub fn main() {
    let offset = 3
    let values = par.map([1, 2, 3], |x| x + offset)
    let doubled = par.map(values, twice)
    let combined = par.zip_map(values, doubled, |x, y| x + y)
    let total = par.reduce(combined, 0, |acc, x| acc + x)
    let empty = par.map([], |x: i64| x + offset)
    println("{total},{empty.len}")
}
"#;
    backends::check("std_par_wasm_direct", source, "45,0\n", None, true);
}

#[test]
fn linked_module_kernels_keep_their_constants_and_captures() {
    let (dir, main) = backends::case(
        "std_par_wasm_module",
        r#"
use helper
use std.par
pub fn main() {
    let direct = par.map([1, 2], helper.shift)
    let looped = par.map([1, 2], helper.looped)
    println("{helper.compute([1, 2, 3], 4)},{direct[0]},{direct[1]},{looped[0]},{looped[1]}")
}
"#,
    );
    fs::write(
        dir.join("helper.avo"),
        r#"
use std.par
const OFFSET: i64 = 2
pub fn shift(x: i64) -> i64 { return x + OFFSET }
pub fn looped(x: i64) -> i64 {
    let mut i = 0
    let mut sum = 0
    while i < x {
        sum += 1
        i += 1
    }
    return sum + OFFSET
}
pub fn compute(xs: [i64], scale: i64) -> i64 {
    let mapped = par.map(xs, shift)
    let scaled = par.map(mapped, |x| x * scale)
    return par.reduce(scaled, 0, |a, x| a + x)
}
"#,
    )
    .unwrap();
    let native = avocet(&["run"], &main);
    assert!(native.status.success(), "{}", combined(&native));
    assert_eq!(String::from_utf8_lossy(&native.stdout).trim(), "48,3,4,3,4");
    let wasm = dir.join("module.wasm");
    build_wasm(&main, &wasm, false);
    let component = dir.join("module.component.wasm");
    let out = wasmtime(if component.exists() {
        &component
    } else {
        &wasm
    });
    assert!(out.status.success(), "{}", combined(&out));
    assert_eq!(out.stdout, native.stdout);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn mismatched_zip_traps_before_overflow_and_overflow_matches_native() {
    for (name, source, expected) in [
        (
            "left_long",
            "let a = [1, 2]\nlet b = [1]\nlet z = par.zip_map(a, b, |x, y| x + 9223372036854775807)\nprintln(z.len)",
            "E3012",
        ),
        (
            "right_long",
            "let a = [1]\nlet b = [1, 2]\nlet z = par.zip_map(a, b, |x, y| x + 9223372036854775807)\nprintln(z.len)",
            "E3012",
        ),
        (
            "overflow",
            "let z = par.map([9223372036854775807], |x| x + 1)\nprintln(z[0])",
            "E3021",
        ),
    ] {
        let code = format!("use std.par\npub fn main() {{\n{source}\n}}\n");
        let (dir, file) = backends::case(name, &code);
        for args in [&["run"][..], &["run", "--release"][..]] {
            let native = avocet(args, &file);
            assert!(
                !native.status.success() && combined(&native).contains(expected),
                "{}",
                combined(&native)
            );
        }
        let exe = dir.join("trap.exe");
        let build = avocet(&["build", "-o", exe.to_str().unwrap()], &file);
        assert!(build.status.success(), "{}", combined(&build));
        let native = Command::new(exe).output().unwrap();
        assert!(
            !native.status.success() && combined(&native).contains(expected),
            "{}",
            combined(&native)
        );
        let wasm = dir.join("trap.wasm");
        build_wasm(&file, &wasm, false);
        let component = dir.join("trap.component.wasm");
        let out = wasmtime(if component.exists() {
            &component
        } else {
            &wasm
        });
        let text = combined(&out);
        assert!(!out.status.success() && text.contains(expected), "{text}");
        if expected == "E3012" {
            assert!(!text.contains("E3021"), "{text}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn repeated_calls_release_wasm_inputs_captures_and_results() {
    let (dir, file) = backends::case(
        "std_par_wasm_heap",
        r#"
use std.par
pub fn main() {
    let mut n = 0
    while n < 500 {
        let offset = n
        let a = [1, 2, 3]
        let b = par.map(a, |x| x + offset)
        let c = par.zip_map(a, b, |x, y| x + y)
        let sum = par.reduce(c, 0, |acc, x| acc + x)
        assert sum == 12 + 3 * n
        n += 1
    }
    println("ok")
}
"#,
    );
    let wasm = dir.join("heap.wasm");
    build_wasm(&file, &wasm, true);
    let out = wasmtime(&wasm);
    assert!(out.status.success(), "{}", combined(&out));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok");
    let err = String::from_utf8_lossy(&out.stderr);
    let stats: Vec<u64> = err.lines().map(|line| line.parse().unwrap()).collect();
    let [alloc, free, _, live, _, _] = stats[..] else {
        panic!("{err}")
    };
    assert!(alloc > 0, "{err}");
    assert_eq!((free, live), (alloc, 0), "{err}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unsupported_kernels_have_the_same_target_check_and_build_location() {
    for (name, source, code) in [
        (
            "host_call",
            "use std.par\npub fn main() {\n let _ = par.map([1, 2], |x| { println(x) x })\n}\n",
            "E5010",
        ),
        (
            "stored_function",
            "use std.par\npub fn main() {\n let f = |x: i64| x + 1\n let _ = par.map([1, 2], f)\n}\n",
            "E4017",
        ),
    ] {
        let (dir, file) = backends::case(name, source);
        let mut reports = Vec::new();
        for args in [
            vec!["check", "--error-format", "ai-json"],
            vec![
                "check",
                "--target=wasm32-wasip2",
                "--error-format",
                "ai-json",
            ],
            vec![
                "build",
                "--target=wasm32-wasip2",
                "--error-format",
                "ai-json",
            ],
        ] {
            let out = avocet(&args, &file);
            assert_eq!(out.status.code(), Some(1), "{}", combined(&out));
            let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let diag = report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .find(|d| d["code"] == code)
                .expect("expected diagnostic");
            let primary = diag["spans"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["role"] == "primary")
                .unwrap();
            reports.push((
                primary["file"].clone(),
                primary["line"].clone(),
                primary["col_start"].clone(),
                primary["col_end"].clone(),
            ));
        }
        assert_eq!(reports[0], reports[1], "{name}: {reports:?}");
        assert_eq!(reports[1], reports[2], "{name}: {reports:?}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn std_par_precondition_reports_caller_and_std_locations_on_wasm() {
    // Single-file direct call
    let (dir, main) = backends::case(
        "std_par_wasm_precond_direct",
        "use std.par\n\npub fn main() {\n    let _ = par.dot_f64([1.0, 2.0], [3.0])\n}\n",
    );
    let wasm = dir.join("direct.wasm");
    build_wasm(&main, &wasm, false);
    let component = dir.join("direct.component.wasm");
    let out = wasmtime(if component.exists() {
        &component
    } else {
        &wasm
    });
    let text = combined(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains("E3012: contract precondition failed at "),
        "{text}"
    );
    assert!(text.contains("case.avo:4:13"), "{text}");
    assert!(
        text.contains("(precondition defined at stdlib/std/par.avo:"),
        "{text}"
    );
    fs::remove_dir_all(dir).unwrap();

    // Cross-module call: main.avo -> helper.avo -> par.dot_f64
    let (dir, main) = backends::case(
        "std_par_wasm_precond_cross",
        "use helper\n\npub fn main() {\n    let _ = helper.run_dot([1.0, 2.0], [3.0])\n}\n",
    );
    fs::write(
        dir.join("helper.avo"),
        "use std.par\n\npub fn run_dot(a: [f64], b: [f64]) -> f64 {\n    return par.dot_f64(a, b)\n}\n",
    )
    .unwrap();
    let wasm = dir.join("cross.wasm");
    build_wasm(&main, &wasm, false);
    let component = dir.join("cross.component.wasm");
    let out = wasmtime(if component.exists() {
        &component
    } else {
        &wasm
    });
    let text = combined(&out);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("E3012"), "{text}");
    assert!(text.contains("helper.avo:4:12"), "{text}");
    assert!(
        text.contains("(precondition defined at stdlib/std/par.avo:"),
        "{text}"
    );
    assert!(!text.contains("case.avo:4:"), "{text}");
    fs::remove_dir_all(dir).unwrap();

    // Function-value call: forwarder preserves the expression site where `par.dot_f64` was taken
    let (dir, main) = backends::case(
        "std_par_wasm_precond_indirect",
        "use std.par\n\nfn invoke(f: fn([f64], [f64]) -> f64) -> f64 {\n    return f([1.0, 2.0], [3.0])\n}\n\npub fn main() {\n    let _ = invoke(par.dot_f64)\n}\n",
    );
    let wasm = dir.join("indirect.wasm");
    build_wasm(&main, &wasm, false);
    let component = dir.join("indirect.component.wasm");
    let out = wasmtime(if component.exists() {
        &component
    } else {
        &wasm
    });
    let text = combined(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains("E3012: contract precondition failed at "),
        "{text}"
    );
    assert!(text.contains("case.avo:8:20"), "{text}");
    assert!(
        text.contains("(precondition defined at stdlib/std/par.avo:"),
        "{text}"
    );
    fs::remove_dir_all(dir).unwrap();
}
