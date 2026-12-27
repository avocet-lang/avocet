#![cfg(feature = "mlir")]

use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}
fn success(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}
fn output_eq(output: Output, suffix: &str) {
    let expected = format!("{}{suffix}", "true\n".repeat(17));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        expected
    );
}

#[test]
fn sqrt_matches_across_backends() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/wasm/std_math_sqrt.avo");
    let dir = std::env::temp_dir().join(format!("avocet_std_math_sqrt_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let docs = dir.join("docs");
    success(avocet().args(["doc", "--stdlib", "-o"]).arg(&docs));
    assert!(
        fs::read_to_string(docs.join("std_math.html"))
            .unwrap()
            .contains("sqrt")
    );
    success(avocet().args(["check"]).arg(&root));
    success(
        avocet()
            .args(["check", "--target=wasm32-wasip2"])
            .arg(&root),
    );
    output_eq(success(avocet().arg("run").arg(&root)), "");
    success(avocet().arg("test").arg(&root));
    for flags in [&[][..], &["--release"][..]] {
        if !flags.is_empty() && avocet_codegen_mlir::find_llvm_o3_compiler().is_none() {
            assert!(
                std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
                "LLVM required"
            );
            continue;
        }
        let exe = dir.join(if cfg!(windows) { "sqrt.exe" } else { "sqrt" });
        let build = success(
            avocet()
                .arg("build")
                .args(flags)
                .arg("-o")
                .arg(&exe)
                .arg(&root),
        );
        if !flags.is_empty() {
            let summary = String::from_utf8_lossy(&build.stdout);
            let counts = summary
                .split("llvm-fns=")
                .nth(1)
                .and_then(|s| s.split([']', '\n']).next())
                .expect("LLVM selection summary");
            let (actual, total) = counts.split_once('/').unwrap();
            assert_eq!(actual, total, "{summary}");
        }
        output_eq(success(&mut Command::new(exe)), "");
    }
    let wasm = dir.join("sqrt.wasm");
    success(
        avocet()
            .args(["build", "--target=wasm32-wasip2", "-o"])
            .arg(&wasm)
            .arg(&root),
    );
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime required"
    );
    if available {
        output_eq(success(Command::new("wasmtime").arg("run").arg(&wasm)), "");
        output_eq(
            success(
                Command::new("wasmtime")
                    .args([
                        "run",
                        "-C",
                        "cache=n",
                        "--invoke",
                        "wasi:cli/run.run@0.2.3()",
                    ])
                    .arg(wasm.with_extension("component.wasm")),
            ),
            "ok\n",
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sqrt_rejects_wrong_types_and_arities() {
    let dir = std::env::temp_dir().join(format!("avocet_std_math_errors_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for (index, (expression, code)) in [
        ("std.math.sqrt(1)", "E4001"),
        ("std.math.sqrt(true)", "E4001"),
        ("std.math.sqrt()", "E4003"),
        ("std.math.sqrt(1.0, 2.0)", "E4003"),
        ("std.math.sqrt<i64>(1)", "E4001"),
        ("std.math.sqrt<f64>(f32(1.0))", "E4001"),
        ("1.sqrt()", "E4008"),
        ("1.0.sqrt(2.0)", "E4003"),
    ]
    .iter()
    .enumerate()
    {
        let source = dir.join(format!("case{index}.avo"));
        fs::write(
            &source,
            format!("fn main() {{\n    let x = {expression}\n}}\n"),
        )
        .unwrap();
        let result = avocet().arg("check").arg(&source).output().unwrap();
        assert!(!result.status.success(), "{expression}");
        let diagnostics = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(diagnostics.contains(code), "{expression}: {diagnostics}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sqrt_in_parallel_cpu_kernels_and_gpu_diagnostic() {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/llvm_values/std_math_sqrt_par.avo");
    let dir = std::env::temp_dir().join(format!("avocet_sqrt_par_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let expected = "true\ntrue\n";
    let run = success(avocet().arg("run").arg(&source));
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
        expected
    );
    let exe = dir.join(if cfg!(windows) { "sqrt.exe" } else { "sqrt" });
    success(avocet().args(["build", "-o"]).arg(&exe).arg(&source));
    let run = success(&mut Command::new(exe));
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
        expected
    );
    let gpu = avocet()
        .args(["emit-mlir", "--gpu"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(!gpu.status.success());
    let diagnostic = format!(
        "{}{}",
        String::from_utf8_lossy(&gpu.stdout),
        String::from_utf8_lossy(&gpu.stderr)
    );
    assert!(diagnostic.contains("E5010"), "{diagnostic}");
    fs::remove_dir_all(dir).unwrap();
}
