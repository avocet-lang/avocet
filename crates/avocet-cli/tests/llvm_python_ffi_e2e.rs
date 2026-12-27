//! Differential, ownership, trap, and WASM rejection tests for the Python FFI dynamic bridge
//! across JIT, Debug, LLVM Release (without Cranelift fallback), and `wasm32-wasip2`.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const TRAPS: &[(&str, &str)] = &[
    ("requires", "E3012"),
    ("divide", "E3020"),
    ("overflow", "E3021"),
];

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(case: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("avocet_py_ffi_{case}_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("avocet-cli lives under <root>/crates/avocet-cli")
        .to_path_buf()
}

fn fixture() -> PathBuf {
    workspace_root().join("tests/llvm_values/python_ffi.avo")
}

fn include_dir() -> PathBuf {
    workspace_root().join("tests/ui/include")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn python_available(dir: &Path) -> bool {
    let probe = dir.join("py_probe.avo");
    fs::write(&probe, "pub fn main() { println(py.available()) }\n").unwrap();
    let out = avocet().arg("run").arg(&probe).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let ok = stdout(&out).trim() == "true";
    if !ok {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_PYTHON").is_none(),
            "CPython runtime was unavailable"
        );
    }
    ok
}

fn run_cases(dir: &Path, run: impl Fn() -> Command) -> Output {
    let execute = |case| {
        let input = dir.join("case.txt");
        fs::write(&input, format!("{case}\n")).unwrap();
        run().stdin(File::open(&input).unwrap()).output().unwrap()
    };
    let success = execute("values");
    assert!(success.status.success(), "{success:?}");
    assert_eq!(stdout(&success), "true\n", "{success:?}");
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
fn python_ffi_jit_values_traps_and_strict_audit() {
    let scratch = Scratch::new("jit");
    if !python_available(&scratch.0) {
        return;
    }
    let output = avocet()
        .arg("test")
        .arg("-I")
        .arg(include_dir())
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg(fixture())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(stdout(&output).contains("1 passed; 0 failed"), "{output:?}");

    let mut source = fs::read_to_string(fixture()).unwrap();
    for (case, _) in TRAPS {
        source.push_str(&format!(
            "\ntest \"trap {case}\" {{ run_trap(\"{case}\") }}\n"
        ));
    }
    let traps_path = scratch.0.join("traps.avo");
    fs::write(&traps_path, source).unwrap();
    for (case, code) in TRAPS {
        let output = avocet()
            .args([
                "test",
                "--error-format=ai-json",
                "--filter",
                &format!("trap {case}"),
                "-I",
            ])
            .arg(include_dir())
            .arg(&traps_path)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{case}: {output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|err| panic!("{case}: {err}: {output:?}"));
        assert_eq!(report["diagnostics"][0]["code"], *code, "{case}: {report}");
    }
}

#[test]
fn python_ffi_debug_and_llvm_release_parity() {
    let scratch = Scratch::new("aot");
    if !python_available(&scratch.0) {
        return;
    }
    for mode in ["debug", "release"] {
        let exe = scratch
            .0
            .join(format!("{mode}{}", std::env::consts::EXE_SUFFIX));
        let ir = scratch.0.join("release.ll");
        let mut build = avocet();
        build
            .arg("build")
            .arg("-I")
            .arg(include_dir())
            .arg(fixture())
            .arg("-o")
            .arg(&exe);
        if mode == "release" {
            // Strict Release without `--allow-cranelift-fallback`.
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
            let build_stdout = stdout(&build);
            assert!(
                build_stdout.contains("llvm-modules=1/1"),
                "expected 100% LLVM compilation without fallback:\n{build_stdout}"
            );
            let ir_text = fs::read_to_string(&ir).unwrap();
            for sym in [
                "@avocet_py_available",
                "@avocet_py_free_threaded",
                "@avocet_py_version",
                "@avocet_py_arg",
                "@avocet_py_call",
                "@avocet_py_getattr",
                "@avocet_py_len",
                "@avocet_py_convert",
                "@avocet_py_as_buffer",
                "@avocet_py_as_writable_buffer",
                "@avocet_py_to_dlpack",
                "@avocet_py_from_dlpack",
                "@avocet_py_dlpack_to_list",
                "@avocet_py_err_type",
                "@avocet_py_err_message",
                "@avocet_py_object_drop",
                "@avocet_py_error_drop",
            ] {
                assert!(ir_text.contains(sym), "emitted LLVM IR missing {sym}");
            }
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
                counts["alloc_count"].as_u64().unwrap() >= 100,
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

#[cfg(feature = "mlir")]
#[test]
fn python_ffi_wasm_rejection_e4017() {
    let scratch = Scratch::new("wasm");
    let src = scratch.0.join("py_wasm.avo");
    let wasm = scratch.0.join("py_wasm.wasm");
    fs::write(
        &src,
        r#"use py "math" as math

fn eval_and_buf() -> Result<i64, PyError> {
    let x: f64 = math.sqrt(9.0)?
    let obj: py.Object = py.eval("1 + 2")?
    let buf = py.as_writable_buffer([1.0, x])?
    let n: i64 = buf.len()?
    return Ok(n + obj.to_i64()?)
}

pub fn main() {
    match eval_and_buf() {
        Ok(v) => println(v)
        Err(e) => println(e.type_name())
    }
}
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
        assert_eq!(
            output.status.code(),
            Some(if command == "check" { 1 } else { 2 }),
            "{command}: {output:?}"
        );
        let report = format!(
            "{}{}",
            stdout(&output),
            String::from_utf8_lossy(&output.stderr)
        );
        let diagnostic = if command == "check" {
            "E4017"
        } else {
            "WebAssembly (wasm32-wasip2) lowering failed"
        };
        assert!(report.contains(diagnostic), "{command}: {report}");
    }
    assert!(!wasm.exists());
}
