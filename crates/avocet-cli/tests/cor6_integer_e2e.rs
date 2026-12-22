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
fn check_case(
    dir: &Path,
    ty: &str,
    name: &str,
    function: &str,
    expression: &str,
    expected: Option<&str>,
    code: Option<&str>,
) {
    let source = dir.join(format!("{name}.avo"));
    let body = if let Some(expected) = expected {
        format!("let value = {expression}\n    println(value == {expected})")
    } else {
        // Observe the result without requiring WASM's unrelated u64 formatting support.
        format!("let value = {expression}\n    println(value == 0)")
    };
    let test_body = if let Some(expected) = expected {
        format!("assert {expression} == {expected}")
    } else {
        format!("let value = {expression}\n    println(value == 0)")
    };
    fs::write(&source, format!("{function}\npub fn main() {{\n    {body}\n}}\ntest \"boundary\" {{\n    {test_body}\n}}\n")).unwrap();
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
    let exe = dir.join(if cfg!(windows) { "case.exe" } else { "case" });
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
            assert_eq!(run.stdout, b"true\n", "{ty} {name}: {}", text(&run));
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
            assert_eq!(run.stdout, b"true\nok\n", "{ty} {name}: {}", text(&run));
        }
    }
}

fn boundaries(ty: &str, min: &str, max: &str, signed: bool) {
    let dir = std::env::temp_dir().join(format!("avocet_cor6_{ty}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let check =
        |name: &str, op: &str, lhs: &str, rhs: &str, expected: Option<&str>, code: Option<&str>| {
            let function = format!("fn calc(a: {ty}, b: {ty}) -> {ty} {{ return a {op} b }}");
            check_case(
                &dir,
                ty,
                name,
                &function,
                &format!("calc({lhs}, {rhs})"),
                expected,
                code,
            );
        };
    check("add_max", "+", max, "0", Some(max), None);
    check("add_over", "+", max, "1", None, Some("E3021"));
    check("sub_under", "-", min, "1", None, Some("E3021"));
    check("mul_over", "*", max, "2", None, Some("E3021"));
    check("div_zero", "/", max, "0", None, Some("E3020"));
    check("rem_zero", "%", max, "0", None, Some("E3020"));
    check("div_valid", "/", max, "1", Some(max), None);
    if !signed {
        let half = (max.parse::<u64>().unwrap() / 2).to_string();
        check("div_high", "/", max, "2", Some(&half), None);
        check("rem_high", "%", max, "2", Some("1"), None);
    }
    if signed {
        check("div_over", "/", min, "-1", None, Some("E3021"));
        check("rem_min", "%", min, "-1", Some("0"), None);
        check_case(
            &dir,
            ty,
            "neg_min",
            &format!("fn calc(a: {ty}) -> {ty} {{ return -a }}"),
            &format!("calc({min})"),
            None,
            Some("E3021"),
        );
    }
    check_case(
        &dir,
        ty,
        "compound_over",
        &format!(
            "fn calc(a: {ty}, b: {ty}) -> {ty} {{\n    let mut value = a\n    value += b\n    return value\n}}"
        ),
        &format!("calc({max}, 1)"),
        None,
        Some("E3021"),
    );
    if !signed {
        check_case(
            &dir,
            ty,
            "unsigned_order",
            &format!("fn calc(a: {ty}, b: {ty}) -> bool {{ return a > b }}"),
            &format!("calc({max}, 1)"),
            Some("true"),
            None,
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
#[test]
fn i8_boundaries() {
    boundaries("i8", "-128", "127", true);
}
#[test]
fn i16_boundaries() {
    boundaries("i16", "-32768", "32767", true);
}
#[test]
fn i32_boundaries() {
    boundaries("i32", "-2147483648", "2147483647", true);
}
#[test]
fn i64_boundaries() {
    boundaries("i64", "-9223372036854775808", "9223372036854775807", true);
}
#[test]
fn u8_boundaries() {
    boundaries("u8", "0", "255", false);
}
#[test]
fn u16_boundaries() {
    boundaries("u16", "0", "65535", false);
}
#[test]
fn u32_boundaries() {
    boundaries("u32", "0", "4294967295", false);
}
#[test]
fn u64_boundaries() {
    boundaries("u64", "0", "18446744073709551615", false);
}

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
    check_case(
        &dir,
        "i64",
        "requires_overflow",
        "fn calc(a: i64) -> i64\n    requires a + 1 > 0\n{ return a }",
        "calc(9223372036854775807)",
        None,
        Some("E3021"),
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

#[test]
fn unsigned_negation_and_wide_compound_operations_trap() {
    let dir = std::env::temp_dir().join(format!("avocet_cor6_extra_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for ty in ["u8", "u16", "u32", "u64"] {
        check_case(
            &dir,
            ty,
            &format!("neg_{ty}"),
            &format!("fn calc(a: {ty}) -> {ty} {{ return -a }}"),
            "calc(1)",
            None,
            Some("E3021"),
        );
    }
    for (ty, name, op, lhs, rhs, code) in [
        ("i64", "sub", "-=", "-9223372036854775808", "1", "E3021"),
        ("i64", "mul", "*=", "9223372036854775807", "2", "E3021"),
        ("i64", "div", "/=", "-9223372036854775808", "-1", "E3021"),
        ("u64", "sub", "-=", "0", "1", "E3021"),
        ("u64", "mul", "*=", "18446744073709551615", "2", "E3021"),
        ("u64", "div", "/=", "1", "0", "E3020"),
    ] {
        check_case(
            &dir,
            ty,
            &format!("{name}_{ty}"),
            &format!(
                "fn calc(a: {ty}, b: {ty}) -> {ty} {{\n    let mut value = a\n    value {op} b\n    return value\n}}"
            ),
            &format!("calc({lhs}, {rhs})"),
            None,
            Some(code),
        );
    }
    fs::remove_dir_all(dir).unwrap();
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
