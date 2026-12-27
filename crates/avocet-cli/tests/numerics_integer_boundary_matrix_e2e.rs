//! ADR-0007 boundary matrix, using typed parameters rather than invalid literals.
#![cfg(feature = "mlir")]
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}
fn text(output: &Output) -> String {
    format!(
        "status {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}
fn build(source: &Path, out: &Path, flags: &[&str]) -> Output {
    let result = avocet()
        .args(["build", "-o"])
        .arg(out)
        .args(flags)
        .arg(source)
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", text(&result));
    result
}
/// Checks that `expression` traps with `code` on every backend.
fn check_trap(dir: &Path, ty: &str, name: &str, function: &str, expression: &str, code: &str) {
    // Observe the result without requiring WASM's unrelated u64 formatting support.
    let body = format!("let value = {expression}\n    println(value == 0)");
    let program = format!(
        "{function}\npub fn main() {{\n    {body}\n}}\ntest \"boundary\" {{\n    {body}\n}}\n"
    );
    run_everywhere(dir, ty, name, &program, "", Some(code));
}

/// A case without a trap: its name, its function `calc`, the call and the expected value.
type ValidCase = (&'static str, &'static str, &'static str, &'static str);

/// Checks the cases that do not trap. They share one program, so that all of them need only one
/// build per backend. The JIT runs one test per case, named after it; the executables print one
/// line per case.
fn check_valid(ty: &str, group: &str, cases: &[ValidCase]) {
    let dir = boundary_dir(ty, group);
    let (mut functions, mut body, mut tests) = (String::new(), String::new(), String::new());
    for (name, function, call, expected) in cases {
        let function = function.replacen("fn calc(", &format!("fn {name}("), 1);
        let call = call.replacen("calc(", &format!("{name}("), 1);
        functions.push_str(&format!("{function}\n"));
        body.push_str(&format!("    println({call} == {expected})\n"));
        tests.push_str(&format!(
            "test \"{name}\" {{\n    assert {call} == {expected}\n}}\n"
        ));
    }
    let program = format!("{functions}pub fn main() {{\n{body}}}\n{tests}");
    run_everywhere(
        &dir,
        ty,
        group,
        &program,
        &"true\n".repeat(cases.len()),
        None,
    );
    fs::remove_dir_all(dir).unwrap();
}

/// Runs `program` with the JIT, Debug, LLVM Release and WASM. It prints `stdout`, or traps with
/// `code`.
fn run_everywhere(
    dir: &Path,
    ty: &str,
    name: &str,
    program: &str,
    stdout: &str,
    code: Option<&str>,
) {
    let source = dir.join(format!("{name}.avo"));
    fs::write(&source, program).unwrap();
    let jit = avocet()
        .args(["test", "--error-format=ai-json"])
        .arg(&source)
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&jit.stdout)
        .unwrap_or_else(|_| panic!("{ty} {name}: {}", text(&jit)));
    if let Some(code) = code {
        assert!(!jit.status.success(), "{ty} {name}: {report}");
        assert_eq!(
            report["diagnostics"][0]["code"], code,
            "{ty} {name}: {report}"
        );
    } else {
        assert!(jit.status.success(), "{ty} {name}: {report}");
    }
    let mut profiles = vec![&[][..]];
    if avocet_codegen_mlir::find_llvm_o3_compiler().is_some() {
        profiles.push(&["--release"][..]);
    } else {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
            "LLVM required"
        );
    }
    for flags in profiles {
        // Windows can still hold an executable that has just ended, so no build replaces one.
        let stem = if flags.is_empty() { "debug" } else { "release" };
        let exe = dir.join(format!("{stem}{}", std::env::consts::EXE_SUFFIX));
        let compiled = build(&source, &exe, flags);
        if !flags.is_empty() {
            let summary = String::from_utf8_lossy(&compiled.stdout);
            if let Some(counts) = summary
                .split("llvm-fns=")
                .nth(1)
                .and_then(|s| s.split([']', '\n']).next())
            {
                let (actual, total) = counts.split_once('/').unwrap();
                assert_eq!(actual, total, "{ty} {name}: {}", text(&compiled));
            } else {
                panic!("LLVM selected but not used: {}", text(&compiled));
            }
        }
        let run = Command::new(&exe).output().unwrap();
        if let Some(code) = code {
            assert_eq!(run.status.code(), Some(101), "{ty} {name}: {}", text(&run));
            assert!(
                String::from_utf8_lossy(&run.stderr).contains(code),
                "{ty} {name}: {}",
                text(&run)
            );
        } else {
            assert!(run.status.success(), "{ty} {name}: {}", text(&run));
            assert_eq!(
                String::from_utf8_lossy(&run.stdout),
                stdout,
                "{ty} {name}: {}",
                text(&run)
            );
        }
    }
    let wasm = dir.join("case.wasm");
    build(&source, &wasm, &["--target=wasm32-wasip2"]);
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime required"
    );
    if available {
        let run = Command::new("wasmtime")
            .args([
                "run",
                "-C",
                "cache=n",
                "--invoke",
                "wasi:cli/run.run@0.2.3()",
            ])
            .arg(wasm.with_extension("component.wasm"))
            .output()
            .unwrap();
        if let Some(code) = code {
            assert!(!run.status.success(), "{ty} {name}: {}", text(&run));
            assert!(
                String::from_utf8_lossy(&run.stderr).contains(code),
                "{ty} {name}: {}",
                text(&run)
            );
        } else {
            assert!(run.status.success(), "{ty} {name}: {}", text(&run));
            assert_eq!(
                String::from_utf8_lossy(&run.stdout),
                format!("{stdout}ok\n"),
                "{ty} {name}: {}",
                text(&run)
            );
        }
    }
}

fn boundary_dir(ty: &str, group: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_cor6_{ty}_{group}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

macro_rules! binop {
    ($ty:literal, $op:literal) => {
        concat!(
            "fn calc(a: ",
            $ty,
            ", b: ",
            $ty,
            ") -> ",
            $ty,
            " { return a ",
            $op,
            " b }"
        )
    };
}

/// One test per trap: a trap ends the program, so each case needs its own Debug, LLVM Release and
/// WASM program, and several of them in one test come close to the time limit on a CI runner.
macro_rules! trap_tests {
    ($ty:literal: $($name:ident($function:expr, $call:expr) => $code:literal;)*) => {$(
        #[test]
        fn $name() {
            let dir = boundary_dir($ty, stringify!($name));
            check_trap(&dir, $ty, stringify!($name), $function, $call, $code);
            fs::remove_dir_all(dir).unwrap();
        }
    )*};
}

macro_rules! boundary_traps {
    ($ty:literal, $min:literal, $max:literal) => {
        trap_tests! { $ty:
            add_over(binop!($ty, "+"), concat!("calc(", $max, ", 1)")) => "E3021";
            sub_under(binop!($ty, "-"), concat!("calc(", $min, ", 1)")) => "E3021";
            mul_over(binop!($ty, "*"), concat!("calc(", $max, ", 2)")) => "E3021";
            div_zero(binop!($ty, "/"), concat!("calc(", $max, ", 0)")) => "E3020";
            rem_zero(binop!($ty, "%"), concat!("calc(", $max, ", 0)")) => "E3020";
            compound_over(
                concat!(
                    "fn calc(a: ", $ty, ", b: ", $ty, ") -> ", $ty,
                    " {\n    let mut value = a\n    value += b\n    return value\n}"
                ),
                concat!("calc(", $max, ", 1)")
            ) => "E3021";
        }
    };
}

macro_rules! signed_boundary_tests {
    ($mod_name:ident, $ty:literal, $min:literal, $max:literal) => {
        mod $mod_name {
            use super::*;

            boundary_traps!($ty, $min, $max);
            trap_tests! { $ty:
                div_over(binop!($ty, "/"), concat!("calc(", $min, ", -1)")) => "E3021";
                neg_min(
                    concat!("fn calc(a: ", $ty, ") -> ", $ty, " { return -a }"),
                    concat!("calc(", $min, ")")
                ) => "E3021";
            }

            #[test]
            fn valid_boundaries() {
                check_valid(
                    $ty,
                    "valid",
                    &[
                        (
                            "add_max",
                            binop!($ty, "+"),
                            concat!("calc(", $max, ", 0)"),
                            $max,
                        ),
                        (
                            "div_valid",
                            binop!($ty, "/"),
                            concat!("calc(", $max, ", 1)"),
                            $max,
                        ),
                        (
                            "rem_min",
                            binop!($ty, "%"),
                            concat!("calc(", $min, ", -1)"),
                            "0",
                        ),
                    ],
                );
            }
        }
    };
}

macro_rules! unsigned_boundary_tests {
    ($mod_name:ident, $ty:literal, $max:literal, $half:literal) => {
        mod $mod_name {
            use super::*;

            boundary_traps!($ty, "0", $max);
            trap_tests! { $ty:
                negation(
                    concat!("fn calc(a: ", $ty, ") -> ", $ty, " { return -a }"),
                    "calc(1)"
                ) => "E3021";
            }

            #[test]
            fn valid_boundaries() {
                check_valid(
                    $ty,
                    "valid",
                    &[
                        (
                            "add_max",
                            binop!($ty, "+"),
                            concat!("calc(", $max, ", 0)"),
                            $max,
                        ),
                        (
                            "div_valid",
                            binop!($ty, "/"),
                            concat!("calc(", $max, ", 1)"),
                            $max,
                        ),
                        (
                            "div_high",
                            binop!($ty, "/"),
                            concat!("calc(", $max, ", 2)"),
                            $half,
                        ),
                        (
                            "rem_high",
                            binop!($ty, "%"),
                            concat!("calc(", $max, ", 2)"),
                            "1",
                        ),
                        (
                            "unsigned_order",
                            concat!(
                                "fn calc(a: ",
                                $ty,
                                ", b: ",
                                $ty,
                                ") -> bool { return a > b }"
                            ),
                            concat!("calc(", $max, ", 1)"),
                            "true",
                        ),
                    ],
                );
            }
        }
    };
}

signed_boundary_tests!(i8_boundaries, "i8", "-128", "127");
signed_boundary_tests!(i16_boundaries, "i16", "-32768", "32767");
signed_boundary_tests!(i32_boundaries, "i32", "-2147483648", "2147483647");
signed_boundary_tests!(
    i64_boundaries,
    "i64",
    "-9223372036854775808",
    "9223372036854775807"
);
unsigned_boundary_tests!(u8_boundaries, "u8", "255", "127");
unsigned_boundary_tests!(u16_boundaries, "u16", "65535", "32767");
unsigned_boundary_tests!(u32_boundaries, "u32", "4294967295", "2147483647");
unsigned_boundary_tests!(
    u64_boundaries,
    "u64",
    "18446744073709551615",
    "9223372036854775807"
);

#[test]
fn llvm_checked_integer_ir_keeps_all_arithmetic_functions() {
    use avocet_codegen_mlir::{MlirLowerOptions, native_release_ir, prepare_native_release};
    let mut code = String::new();
    for ty in ["i64", "u64"] {
        for (name, op) in [
            ("add", "+"),
            ("sub", "-"),
            ("mul", "*"),
            ("div", "/"),
            ("rem", "%"),
        ] {
            code.push_str(&format!(
                "pub fn {name}_{ty}(a: {ty}, b: {ty}) -> {ty} {{ return a {op} b }}\n"
            ));
        }
    }
    code.push_str("pub fn neg(a: i64) -> i64 { return -a }\n");
    let sf = avocet_diag::SourceFile::new("checked_integer.avo", &code);
    let parsed = avocet_parser::parse(&sf);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&sf, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let mir = avocet_mir::lower_and_check(&sf, &hir.program);
    assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
    let native = avocet_codegen_cranelift::prepare_native_mir(&mir.program);
    let release = prepare_native_release(
        &native,
        &MlirLowerOptions {
            module_name: "checked_integer".into(),
            include_tests: false,
        },
    )
    .unwrap();
    assert!(
        release.cranelift_fns.is_empty(),
        "{:?}",
        release.cranelift_fns
    );
    assert_eq!(release.llvm_symbols.len(), 11);
    let ir = native_release_ir(&release).unwrap();
    for intrinsic in ["sadd", "ssub", "smul", "uadd", "usub", "umul"] {
        assert!(
            ir.contains(&format!("@llvm.{intrinsic}.with.overflow.i64")),
            "{ir}"
        );
    }
    for op in ["sdiv", "srem", "udiv", "urem"] {
        assert!(ir.contains(&format!(" = {op} i64 ")), "{ir}");
    }
    assert!(ir.contains("call void @avocet_aot_trap"));
}

#[test]
fn contract_arithmetic_overflow_is_checked_before_the_condition() {
    let dir = std::env::temp_dir().join(format!("avocet_cor6_contract_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    check_trap(
        &dir,
        "i64",
        "requires_overflow",
        "fn calc(a: i64) -> i64\n    requires a + 1 > 0\n{ return a }",
        "calc(9223372036854775807)",
        "E3021",
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn integer_reduce_does_not_bypass_checks_via_simd() {
    let dir = std::env::temp_dir().join(format!("avocet_cor6_reduce_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("reduce.avo");
    fs::write(
        &source,
        r#"use std.par
fn sum() -> i64 {
    let xs: [i64] = [9223372036854775807, 1, -1]
    return par.reduce(xs, 0, |acc, x| acc + x)
}
pub fn main() { println(sum()) }
test "overflow" { println(sum()) }
"#,
    )
    .unwrap();
    let jit = avocet()
        .args(["test", "--error-format=ai-json"])
        .arg(&source)
        .output()
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&jit.stdout).unwrap();
    assert!(!jit.status.success(), "{report}");
    assert_eq!(report["diagnostics"][0]["code"], "E3021", "{report}");
    let exe = dir.join(if cfg!(windows) {
        "reduce.exe"
    } else {
        "reduce"
    });
    build(&source, &exe, &[]);
    let run = Command::new(&exe).output().unwrap();
    assert_eq!(run.status.code(), Some(101), "{}", text(&run));
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("E3021"),
        "{}",
        text(&run)
    );
    fs::remove_dir_all(dir).unwrap();
}

mod i64_compound_traps {
    use super::*;

    trap_tests! { "i64":
        sub(
            "fn calc(a: i64, b: i64) -> i64 {\n    let mut value = a\n    value -= b\n    return value\n}",
            "calc(-9223372036854775808, 1)"
        ) => "E3021";
        mul(
            "fn calc(a: i64, b: i64) -> i64 {\n    let mut value = a\n    value *= b\n    return value\n}",
            "calc(9223372036854775807, 2)"
        ) => "E3021";
        div(
            "fn calc(a: i64, b: i64) -> i64 {\n    let mut value = a\n    value /= b\n    return value\n}",
            "calc(-9223372036854775808, -1)"
        ) => "E3021";
    }
}

mod u64_compound_traps {
    use super::*;

    trap_tests! { "u64":
        sub(
            "fn calc(a: u64, b: u64) -> u64 {\n    let mut value = a\n    value -= b\n    return value\n}",
            "calc(0, 1)"
        ) => "E3021";
        mul(
            "fn calc(a: u64, b: u64) -> u64 {\n    let mut value = a\n    value *= b\n    return value\n}",
            "calc(18446744073709551615, 2)"
        ) => "E3021";
        div(
            "fn calc(a: u64, b: u64) -> u64 {\n    let mut value = a\n    value /= b\n    return value\n}",
            "calc(1, 0)"
        ) => "E3020";
    }
}

#[test]
fn const_arithmetic_diagnostics_match_across_commands() {
    let dir = std::env::temp_dir().join(format!("avocet_cor6_const_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("const.avo");
    for (ty, base, expression, code) in [
        ("i8", "127", "BASE + 1", "E3021"),
        ("i16", "32767", "BASE + 1", "E3021"),
        ("i32", "2147483647", "BASE + 1", "E3021"),
        ("i64", "-9223372036854775808", "-BASE", "E3021"),
        ("i64", "-9223372036854775808", "BASE / -1", "E3021"),
        ("u8", "255", "BASE + 1", "E3021"),
        ("u16", "65535", "BASE + 1", "E3021"),
        ("u32", "4294967295", "BASE + 1", "E3021"),
        ("u64", "18446744073709551615", "BASE * BASE", "E3021"),
        ("u64", "0", "BASE - 1", "E3021"),
        ("u8", "0", "u8(256)", "E3021"),
        ("i64", "0", "1 / BASE", "E3020"),
        ("u64", "0", "1 % BASE", "E3020"),
    ] {
        for local in [false, true] {
            let base = format!("const BASE: {ty} = {base}");
            let invalid = format!("const INVALID: {ty} = {expression}");
            let program = if local {
                format!(
                    "pub fn main() {{\n    {base}\n    if false {{\n        {invalid}\n    }}\n}}\n"
                )
            } else {
                format!("{base}\n{invalid}\npub fn main() {{}}\n")
            };
            fs::write(&source, &program).unwrap();
            let mut expected = None;
            for flags in [
                &["check"][..],
                &["run"],
                &["build"],
                &["build", "--release"],
                &["build", "--target=wasm32-wasip2"],
            ] {
                let output = avocet()
                    .args(flags)
                    .arg("--error-format=ai-json")
                    .arg(&source)
                    .output()
                    .unwrap();
                assert_eq!(output.status.code(), Some(1), "{}", text(&output));
                let report: serde_json::Value = serde_json::from_slice(&output.stdout)
                    .unwrap_or_else(|_| panic!("{}", text(&output)));
                let diagnostics = report["diagnostics"].as_array().unwrap();
                assert_eq!(diagnostics.len(), 1, "{program}\n{report}");
                let diagnostic = &diagnostics[0];
                assert_eq!(diagnostic["code"], code, "{program}\n{report}");
                let span = &diagnostic["spans"][0];
                assert_eq!(span["role"], "primary", "{report}");
                assert_eq!(span["line"], if local { 4 } else { 2 }, "{report}");
                let column = invalid.find(expression).unwrap() + if local { 9 } else { 1 };
                assert_eq!(span["col_start"], column, "{report}");
                assert_eq!(span["col_end"], column + expression.len(), "{report}");
                if let Some(expected) = &expected {
                    assert_eq!(&report, expected, "{flags:?}\n{program}");
                } else {
                    expected = Some(report);
                }
            }
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn const_arithmetic_keeps_valid_boundaries_and_short_circuiting() {
    let dir = std::env::temp_dir().join(format!("avocet_cor6_const_ok_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("const_ok.avo");
    fs::write(
        &source,
        r#"const MIN: i64 = -9223372036854775808
const MAX: u64 = 18446744073709551615
const SAFE: bool = false and (1 / 0 == 0)
pub fn main() {
    const REM: i64 = MIN % -1
    const TOP: u64 = MAX / 1
    println(REM == 0 and TOP == MAX and not SAFE)
}
"#,
    )
    .unwrap();
    let output = avocet().arg("run").arg(&source).output().unwrap();
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(output.stdout, b"true\n", "{}", text(&output));
    fs::remove_dir_all(dir).unwrap();
}

/// Integer-to-u64, u64-to-integer, u64-to-float and float-to-u64 conversions.
mod u64_conversions {
    use super::*;

    trap_tests! { "u64":
        from_i64_neg(
            "fn calc(x: i64) -> u64 { return u64(x) }",
            "calc(-1)"
        ) => "E3021";
        from_i8_neg(
            "fn calc(x: i8) -> u64 { return u64(x) }",
            "calc(-1)"
        ) => "E3021";
        from_f64_neg(
            "fn calc(x: f64) -> u64 { return u64(x) }",
            "calc(-0.5)"
        ) => "E3021";
        from_f64_nan(
            "fn calc(x: f64) -> u64 { return u64(x) }",
            "calc(0.0 / 0.0)"
        ) => "E3021";
        from_f64_inf(
            "fn calc(x: f64) -> u64 { return u64(x) }",
            "calc(1.0 / 0.0)"
        ) => "E3021";
        from_f64_two_pow_64(
            "fn calc(x: f64) -> u64 { return u64(x) }",
            "calc(18446744073709551616.0)"
        ) => "E3021";
        from_f32_two_pow_64(
            "fn calc(x: f32) -> u64 { return u64(x) }",
            "calc(f32(18446744073709551616.0))"
        ) => "E3021";
    }
    trap_tests! { "i64":
        i64_from_u64_over(
            "fn calc(x: u64) -> i64 { return i64(x) }",
            "calc(9223372036854775808)"
        ) => "E3021";
    }
    trap_tests! { "i32":
        i32_from_u64_max_over(
            "fn calc(x: u64) -> i32 { return i32(x) }",
            "calc(18446744073709551615)"
        ) => "E3021";
    }
    trap_tests! { "u8":
        u8_from_u64_over(
            "fn calc(x: u64) -> u8 { return u8(x) }",
            "calc(256)"
        ) => "E3021";
    }

    #[test]
    fn valid_conversions() {
        check_valid(
            "u64",
            "valid_conversions",
            &[
                (
                    "from_i64_ok",
                    "fn calc(x: i64) -> u64 { return u64(x) }",
                    "calc(9223372036854775807)",
                    "9223372036854775807",
                ),
                (
                    "from_u8_ok",
                    "fn calc(x: u8) -> u64 { return u64(x) }",
                    "calc(255)",
                    "255",
                ),
                (
                    "from_f64_neg_zero",
                    "fn calc(x: f64) -> u64 { return u64(x) }",
                    "calc(-0.0)",
                    "0",
                ),
                (
                    "from_f64_large_ok",
                    "fn calc(x: f64) -> u64 { return u64(x) }",
                    "calc(18446744073709549568.0)",
                    "18446744073709549568",
                ),
                (
                    "from_f32_large_ok",
                    "fn calc(x: f32) -> u64 { return u64(x) }",
                    "calc(f32(18446742974197923840.0))",
                    "18446742974197923840",
                ),
                (
                    "i64_from_u64_max_ok",
                    "fn calc(x: u64) -> i64 { return i64(x) }",
                    "calc(9223372036854775807)",
                    "9223372036854775807",
                ),
                (
                    "f64_from_u64_max",
                    "fn calc(x: u64) -> f64 { return f64(x) }",
                    "calc(18446744073709551615)",
                    "18446744073709551616.0",
                ),
                (
                    "f32_from_u64_max",
                    "fn calc(x: u64) -> f32 { return f32(x) }",
                    "calc(18446744073709551615)",
                    "f32(18446744073709551616.0)",
                ),
            ],
        );
    }
}

/// Const evaluation parity for u64 conversions.
#[test]
fn u64_const_conversions_match_the_runtime() {
    let dir = boundary_dir("u64_casts", "const");
    let const_ok = dir.join("const_u64_ok.avo");
    fs::write(
        &const_ok,
        r#"const MAX_U64: u64 = 18446744073709551615
const AS_F64: f64 = f64(MAX_U64)
const AS_F32: f32 = f32(MAX_U64)
const FROM_F64: u64 = u64(18446744073709549568.0)
const FROM_NEG_ZERO: u64 = u64(-0.0)
pub fn main() {
    println(AS_F64 == 18446744073709551616.0 and AS_F32 == f32(18446744073709551616.0) and FROM_F64 == 18446744073709549568 and FROM_NEG_ZERO == 0)
}
"#,
    )
    .unwrap();
    let run = avocet().arg("run").arg(&const_ok).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(run.stdout, b"true\n", "{}", text(&run));

    let const_bad = dir.join("const_u64_bad.avo");
    for (decl, code) in [
        ("const BAD: u64 = u64(-1)", "E3021"),
        (
            "const MAX_U64: u64 = 18446744073709551615\nconst BAD: i64 = i64(MAX_U64)",
            "E3021",
        ),
        ("const BAD: u64 = u64(-0.5)", "E3021"),
        ("const BAD: u64 = u64(18446744073709551616.0)", "E3021"),
    ] {
        fs::write(&const_bad, format!("{decl}\npub fn main() {{}}\n")).unwrap();
        let check = avocet()
            .args(["check", "--error-format=ai-json"])
            .arg(&const_bad)
            .output()
            .unwrap();
        assert_eq!(check.status.code(), Some(1), "{decl}: {}", text(&check));
        let report: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
        assert_eq!(report["diagnostics"][0]["code"], code, "{decl}: {report}");
    }
    fs::remove_dir_all(dir).unwrap();
}
