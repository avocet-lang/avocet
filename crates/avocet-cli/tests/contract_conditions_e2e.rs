//! `requires`/`ensures` conditions mean the same in every backend: `and`/`or` skip their right
//! operand, with its traps, and unsigned integers compare as unsigned.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EXPECTED: &str = "1141\n";
const PRECONDITION: &str = "E3012";
const PROPAGATED: &str = "ensures_propagated";

/// Calls that trap: name, parameter type, clause, argument, and diagnostic code. An empty code
/// marks a violated `ensures` so the test can also rule out an arithmetic trap on its skipped arm.
const TRAPS: [(&str, &str, &str, &str, &str); 13] = [
    // An evaluated right operand still traps with its own code.
    (
        "or_evaluated",
        "i64",
        "requires n == 1 or 10 / n > 0",
        "0",
        "E3020",
    ),
    (
        "and_evaluated",
        "i64",
        "requires n == 0 and 10 % n == 0",
        "0",
        "E3020",
    ),
    (
        "overflow_evaluated",
        "i64",
        "requires n == 0 or n + 1 > 0",
        "9223372036854775807",
        "E3021",
    ),
    (
        "negation_evaluated",
        "i64",
        "requires n == 0 or -n > 0",
        "-9223372036854775807 - 1",
        "E3021",
    ),
    // A skipped right operand leaves the condition false.
    (
        "and_skipped",
        "i64",
        "requires n != 0 and 10 / n > 0",
        "0",
        PRECONDITION,
    ),
    (
        "nested_skipped",
        "i64",
        "requires n != 0 and (n > 0 or 10 / n > 0)",
        "0",
        PRECONDITION,
    ),
    (
        "ensures_skipped",
        "i64",
        "ensures result != 0 and 10 / result > 0",
        "0",
        "",
    ),
    (
        "u64_less",
        "u64",
        "requires n < 5",
        "18446744073709551615",
        PRECONDITION,
    ),
    (
        "u64_less_equal",
        "u64",
        "requires n <= 5",
        "9223372036854775808",
        PRECONDITION,
    ),
    (
        "u64_ensures",
        "u64",
        "ensures result < 5",
        "18446744073709551615",
        "",
    ),
    (
        "u32_less",
        "u32",
        "requires n < 5",
        "4000000000",
        PRECONDITION,
    ),
    (
        "i32_greater",
        "i32",
        "requires n > 5 and true",
        "-1",
        PRECONDITION,
    ),
    // `?` leaves the function like any other return.
    (PROPAGATED, "i64", "ensures n > 5", "1", ""),
];

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/ui/pass/contract_condition_semantics.avo")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "avocet_contract_conditions_{name}_{}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A function `checked_<case>` with the clause and a caller `call_<case>` that passes `argument`.
fn functions((case, ty, clause, argument, _): (&str, &str, &str, &str, &str)) -> String {
    if case == PROPAGATED {
        return format!(
            r#"fn failing() -> Result<i64, str> {{
    return Err("stop")
}}

fn checked_{case}(n: {ty}) -> Result<i64, str>
    {clause}
{{
    let value = failing()?
    return Ok(value)
}}

fn call_{case}() -> i64 {{
    return checked_{case}({argument}) ?? 1
}}
"#
        );
    }
    format!(
        r#"fn checked_{case}(n: {ty}) -> {ty}
    {clause}
{{
    return n
}}

fn call_{case}() -> i64 {{
    let n: {ty} = {argument}
    let kept = checked_{case}(n)
    if kept == n {{
        return 1
    }}
    return 0
}}
"#
    )
}

/// One program with every trap, which runs the case named on standard input. Linking an
/// executable for each case would take most of the test's time.
fn selector() -> String {
    let mut text = String::from("use std.io\n\n");
    for case in TRAPS {
        text.push_str(&functions(case));
        text.push('\n');
    }
    text.push_str(
        r#"fn chosen() -> str {
    match io.read_line() {
        Ok(line) => { return line ?? "" }
        Err(_) => { return "" }
    }
}

pub fn main() {
    let name = chosen().trim()
    println("start")
"#,
    );
    for (case, ..) in TRAPS {
        text.push_str(&format!(
            "    if name == \"{case}\" {{\n        println(call_{case}())\n    }}\n"
        ));
    }
    text.push_str("}\n");
    text
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

/// Builds the fixture and the traps with `flags`, runs them, and compares the results.
/// Returns early if `build` reports that the LLVM compiler is missing.
fn check(name: &str, flags: &[&str], extension: &str, run: impl Fn(&Path) -> Command) {
    let dir = scratch(name);
    let build = |source: &Path, target: &Path| {
        let output = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(target)
            .arg(source)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            stdout(&output),
            String::from_utf8_lossy(&output.stderr)
        );
        if text.contains("LLVM compiler unavailable")
            && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
        {
            return false;
        }
        assert!(output.status.success(), "{name}: {source:?}: {text}");
        true
    };
    let target = dir.join(format!("values{extension}"));
    if build(&fixture(), &target) {
        let output = run(&target).output().unwrap();
        assert!(output.status.success(), "{name}: {output:?}");
        assert_eq!(stdout(&output), EXPECTED, "{name}");
        let source = dir.join("traps.avo");
        fs::write(&source, selector()).unwrap();
        let target = dir.join(format!("traps{extension}"));
        assert!(build(&source, &target));
        for (case, _, _, _, code) in TRAPS {
            let input = dir.join("case.txt");
            fs::write(&input, format!("{case}\n")).unwrap();
            let output = run(&target)
                .stdin(fs::File::open(&input).unwrap())
                .output()
                .unwrap();
            assert!(!output.status.success(), "{name}: {case}: {output:?}");
            assert_eq!(stdout(&output), "start\n", "{name}: {case}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(code), "{name}: {case}: {stderr}");
            if code.is_empty() {
                assert!(
                    !stderr.contains("E3020") && !stderr.contains("E3021"),
                    "{name}: {case}: {stderr}"
                );
            }
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn contract_conditions_in_the_jit() {
    let values = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(fixture())
        .output()
        .unwrap();
    assert!(stdout(&values).contains("1 passed; 0 failed"), "{values:?}");
    let dir = scratch("jit");
    for trap in TRAPS {
        let (case, .., code) = trap;
        let source = dir.join(format!("{case}.avo"));
        let test = format!("\ntest \"trap\" {{\n    assert call_{case}() == 1\n}}\n");
        fs::write(&source, functions(trap) + &test).unwrap();
        let output = avocet()
            .args(["test", "--error-format=ai-json"])
            .arg(&source)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{case}: {output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let code = if code.is_empty() { "E3013" } else { code };
        assert_eq!(report["diagnostics"][0]["code"], code, "{case}: {report}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn contract_conditions_in_debug() {
    check("debug", &[], std::env::consts::EXE_SUFFIX, |path| {
        Command::new(path)
    });
}

/// Without `--allow-cranelift-fallback`, the build fails unless LLVM compiles every function.
#[test]
fn contract_conditions_in_llvm_release() {
    check(
        "release",
        &["--release"],
        std::env::consts::EXE_SUFFIX,
        |path| Command::new(path),
    );
}

#[cfg(feature = "mlir")]
#[test]
fn contract_conditions_in_wasm() {
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required"
    );
    if available {
        check("wasm", &["--target=wasm32-wasip2"], ".wasm", |path| {
            let mut command = Command::new("wasmtime");
            // Reading standard input needs the component, not the core module.
            command
                .args(["run", "-C", "cache=n"])
                .arg(path.with_extension("component.wasm"));
            command
        });
    }
}
