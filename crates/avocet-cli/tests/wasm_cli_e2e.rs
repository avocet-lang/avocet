//! Week 38 End-to-End WebAssembly (`wasm32-wasip2`) & WIT Component Model CLI Suite.
//!
//! Verifies:
//! 1. `avocet build --target=wasm32-wasip2` produces valid `.wasm`, `.wit`, `.component.wasm`,
//!    and `wasm32-wasip2` LLVM IR (`.ll`) with 0 atomic RC operations.
//! 2. `avocet emit-mlir --emit-wit` and `avocet emit-mlir --wasm --emit-llvm` CLI commands.
//! 3. Zero-wrapper execution of the compiled Avocet `.wasm` binary inside **Node.js** V8
//!    (`tests/wasm/host_node.mjs`) and **Python `wasmtime`** (`tests/wasm/host_python_wasmtime.py`
//!    when installed on the host/CI).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SEQ: AtomicU64 = AtomicU64::new(1);
const HEAP_RUNTIME_STDOUT: &str =
    "한글 51 9 0 149999\n20\n-9223372036854775808\ntrue\n36\ntrue\n12\n가 다 나\n";

struct TestTempDir(PathBuf);

impl TestTempDir {
    fn new(name: &str) -> Self {
        loop {
            let path = temp_file(name, "");
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!(
                    "create temporary test directory {}: {error}",
                    path.display()
                ),
            }
        }
    }

    fn join(&self, name: impl AsRef<Path>) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives under <root>/crates/avocet-cli")
        .to_path_buf()
}

fn avocet_bin() -> &'static str {
    env!("CARGO_BIN_EXE_avocet")
}

fn temp_file(name: &str, ext: &str) -> PathBuf {
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    std::env::temp_dir().join(format!("avocet_w38_{name}_{pid}_{nonce}_{seq}{ext}"))
}

fn python_with_wasmtime() -> Option<&'static str> {
    let python = ["python3", "python"].into_iter().find(|python| {
        Command::new(python)
            .args(["-c", "import wasmtime"])
            .output()
            .is_ok_and(|output| output.status.success())
    });
    assert!(
        python.is_some() || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Python wasmtime is required for end-to-end WASM verification"
    );
    python
}

fn python_with_wasmtime_path() -> Option<PathBuf> {
    let venv = workspace_root().join(".venv/bin/python3");
    if venv.is_file()
        && Command::new(&venv)
            .args(["-c", "import wasmtime"])
            .output()
            .is_ok_and(|output| output.status.success())
    {
        return Some(venv);
    }
    python_with_wasmtime().map(PathBuf::from)
}

#[test]
fn cli_build_wasm32_wasip2_emits_wit_component_and_executes_in_node_and_python() {
    let root = workspace_root();
    let avo_src = root.join("tests/wasm/math_wallet.avo");
    let out_wasm = temp_file("math_wallet", ".wasm");
    let out_wit = out_wasm.with_extension("wit");
    let out_comp = out_wasm.with_file_name(format!(
        "{}.component.wasm",
        out_wasm.file_stem().unwrap().to_str().unwrap()
    ));
    let out_ll = temp_file("math_wallet_wasm", ".ll");

    // 1. Build with `avocet build --target=wasm32-wasip2 --emit-llvm-ir <ll> -o <out.wasm>`
    let build = Command::new(avocet_bin())
        .args(["build", "--target=wasm32-wasip2", "--emit-llvm-ir"])
        .arg(&out_ll)
        .arg("-o")
        .arg(&out_wasm)
        .arg(&avo_src)
        .output()
        .expect("run avocet build --target=wasm32-wasip2");
    assert!(
        build.status.success(),
        "avocet build --target=wasm32-wasip2 failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );

    assert!(out_wasm.exists(), "missing core .wasm binary");
    assert!(out_wit.exists(), "missing auto-generated .wit file");
    assert!(out_comp.exists(), "missing .component.wasm binary");
    assert!(out_ll.exists(), "missing wasm32-wasip2 .ll file");

    let wit_text = fs::read_to_string(&out_wit).unwrap();
    assert!(wit_text.contains("package avocet:math-wallet@0.1.0;"));
    assert!(wit_text.contains("enum currency {"));
    assert!(wit_text.contains("variant payment-status {"));
    assert!(wit_text.contains("add-i64: func(a: s64, b: s64) -> s64;"));
    assert!(wit_text.contains("safe-withdraw: func(balance: s64, amount: s64) -> s64;"));

    let ll_text = fs::read_to_string(&out_ll).unwrap();
    assert!(ll_text.contains("target triple = \"wasm32-wasip2\""));
    assert!(!ll_text.contains("atomicrmw"));
    assert!(!ll_text.contains("cmpxchg"));

    let comp_bytes = fs::read(&out_comp).unwrap();
    assert_eq!(
        &comp_bytes[0..8],
        &[0x00, 0x61, 0x73, 0x6D, 0x0D, 0x00, 0x01, 0x00]
    );

    // 2. Execute compiled `.wasm` directly in Node.js V8 with zero wrapper!
    let node_ok = Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    assert!(
        node_ok || std::env::var("CI").is_err(),
        "node.js runtime expected for WASM host verification"
    );
    if node_ok {
        let node_host = root.join("tests/wasm/host_node.mjs");
        let run = Command::new("node")
            .arg(&node_host)
            .arg(&out_wasm)
            .arg(&out_wit)
            .output()
            .expect("run node host_node.mjs");
        assert!(
            run.status.success(),
            "Node.js WASM host failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        let stdout = String::from_utf8_lossy(&run.stdout);
        let json: serde_json::Value =
            serde_json::from_str(stdout.trim()).expect("valid JSON from Node WASM host");
        assert_eq!(json["status"], "ok");
        assert_eq!(json["add_i64"], 42);
        assert_eq!(json["sum_upto_100"], 5050);
        assert_eq!(json["fib_10"], 55);
        assert_eq!(json["safe_withdraw"], 600);
        assert_eq!(json["point_sum"], 73);
        assert_eq!(json["contract_trap_verified"], true);
    }

    // 3. Execute compiled `.wasm` in Python `wasmtime` if installed on host/CI;
    //    always verify the Python host fixture exists and references our exports.
    let py_host = root.join("tests/wasm/host_python_wasmtime.py");
    let py_src = fs::read_to_string(&py_host).expect("host_python_wasmtime.py exists");
    assert!(py_src.contains("import wasmtime"));
    assert!(py_src.contains("safe_withdraw"));

    if let Some(python) = python_with_wasmtime() {
        let py_run = Command::new(python)
            .arg(&py_host)
            .arg(&out_wasm)
            .output()
            .expect("run Python wasmtime host");
        assert!(
            py_run.status.success(),
            "Python wasmtime WASM host failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&py_run.stdout),
            String::from_utf8_lossy(&py_run.stderr)
        );
    }

    let _ = fs::remove_file(&out_wasm);
    let _ = fs::remove_file(&out_wit);
    let _ = fs::remove_file(&out_comp);
    let _ = fs::remove_file(&out_ll);
}

#[test]
fn range_and_enumerate_run_on_wasm32_wasip2() {
    let root = workspace_root();
    let source = root.join("tests/wasm/range_enumerate.avo");
    let output = temp_file("range_iteration", ".wasm");
    let build = Command::new(avocet_bin())
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&output)
        .arg(&source)
        .output()
        .expect("run Avocet WASM build");
    assert!(
        build.status.success(),
        "WASM build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(
        output.is_file(),
        "missing WASM artifact {}",
        output.display()
    );
    let component = output.with_file_name(format!(
        "{}.component.wasm",
        output.file_stem().unwrap().to_string_lossy()
    ));
    if let Some(python) = python_with_wasmtime_path() {
        let host = root.join("tests/wasm/host_component.py");
        let run = Command::new(python)
            .arg(host)
            .arg("command")
            .arg(&component)
            .output()
            .expect("run Range/enumerate WASM component");
        assert!(
            run.status.success(),
            "WASM component failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&run.stdout), "12\n6\n");
    }
    let _ = fs::remove_file(&component);
    let _ = fs::remove_file(output.with_extension("wit"));
    let _ = fs::remove_file(output);
}

#[test]
fn heap_runtime_stdout_matches_across_native_wasi_and_component() {
    let source = workspace_root().join("tests/wasm/heap_runtime.avo");
    let temp = TestTempDir::new("heap_runtime_stdout");
    let wasm = temp.join("heap_runtime.wasm");
    build_wasip2(&source, &wasm);

    let native_bin = temp.join(format!("heap_runtime{}", std::env::consts::EXE_SUFFIX));
    let native_build = Command::new(avocet_bin())
        .arg("build")
        .arg("-o")
        .arg(&native_bin)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        native_build.status.success(),
        "{}",
        String::from_utf8_lossy(&native_build.stderr)
    );
    let native = Command::new(&native_bin).output().unwrap();
    assert!(
        native.status.success(),
        "{}",
        String::from_utf8_lossy(&native.stderr)
    );
    assert_eq!(native.stdout, HEAP_RUNTIME_STDOUT.as_bytes());

    if let Some(python) = python_with_wasmtime() {
        let run = Command::new(python)
            .args([
                "-c",
                r#"
import sys
import wasmtime

store = wasmtime.Store()
wasi = wasmtime.WasiConfig()
wasi.inherit_stdout()
store.set_wasi(wasi)
linker = wasmtime.Linker(store.engine)
linker.define_wasi()
module = wasmtime.Module.from_file(store.engine, sys.argv[1])
instance = linker.instantiate(store, module)
exports = instance.exports(store)
exports['_start'](store)
"#,
            ])
            .arg(&wasm)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.stdout, HEAP_RUNTIME_STDOUT.as_bytes());
        assert_eq!(run.stdout, native.stdout);
        let component = run_component(python, "command", &wasm.with_extension("component.wasm"));
        assert_eq!(component.stdout, HEAP_RUNTIME_STDOUT.as_bytes());
    }
}

#[test]
fn wasip2_heap_exports_check_bounds_and_reallocate_memory() {
    let temp = TestTempDir::new("heap_runtime_exports");
    let source = temp.join("heap_exports.avo");
    fs::write(&source, "pub fn indexed(index: i64) -> i64 {\n    let values = [4, 8]\n    return values[index]\n}\n").unwrap();
    let wasm = temp.join("heap_runtime.wasm");
    build_wasip2(&source, &wasm);

    if let Some(python) = python_with_wasmtime() {
        let run = Command::new(python)
            .args([
                "-c",
                r#"
import sys
import wasmtime

store = wasmtime.Store()
wasi = wasmtime.WasiConfig()
store.set_wasi(wasi)
linker = wasmtime.Linker(store.engine)
linker.define_wasi()
module = wasmtime.Module.from_file(store.engine, sys.argv[1])
instance = linker.instantiate(store, module)
exports = instance.exports(store)
assert exports['indexed'](store, 1) == 8
for index in (-1, 2):
    try:
        exports['indexed'](store, index)
    except wasmtime.Trap:
        continue
    raise AssertionError(f'out-of-bounds index {index} did not trap')

realloc = exports['cabi_realloc']
memory = exports['memory']
old = realloc(store, 0, 0, 8, 3)
memory.write(store, b'abc', old)
new = realloc(store, old, 3, 16, 2 * 1024 * 1024)
assert new % 16 == 0
assert memory.read(store, new, new + 3) == b'abc'
"#,
            ])
            .arg(&wasm)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
    }
}

fn run_component(python: &str, mode: &str, path: &Path) -> std::process::Output {
    let run = Command::new(python)
        .arg(workspace_root().join("tests/wasm/host_component.py"))
        .arg(mode)
        .arg(path)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    run
}

fn build_wasip2(source: &Path, output: &Path) {
    let build = Command::new(avocet_bin())
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(output)
        .arg(source)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
}

#[test]
fn stdin_reads_the_wasip2_host_stream() {
    let python = python_with_wasmtime();
    let dir = temp_file("stdin", "");
    fs::create_dir_all(&dir).unwrap();
    let wasm = dir.join("stdin.wasm");
    build_wasip2(&workspace_root().join("tests/wasm/stdin.avo"), &wasm);
    let wit = fs::read_to_string(wasm.with_extension("wit")).unwrap();
    assert!(
        wit.contains("read-next: func() -> result<option<string>, std-io-error>"),
        "{wit}"
    );
    if let Some(python) = python {
        run_component(python, "stdin", &wasm.with_extension("component.wasm"));
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn binary_files_url_and_mime_run_with_wasip2() {
    let python = python_with_wasmtime();
    let dir = temp_file("week75_binary", "");
    fs::create_dir(&dir).unwrap();
    let wasm = dir.join("binary_files_and_urls.wasm");
    build_wasip2(
        &workspace_root().join("tests/wasm/binary_files_and_urls.avo"),
        &wasm,
    );
    if let Some(python) = python {
        run_component(python, "binary", &wasm.with_extension("component.wasm"));
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn component_canonical_abi_round_trips_aggregate_values() {
    let dir = temp_file("component_values", "");
    fs::create_dir(&dir).unwrap();
    let wasm = dir.join("values.wasm");
    build_wasip2(
        &workspace_root().join("tests/wasm/component_values.avo"),
        &wasm,
    );
    if let Some(python) = python_with_wasmtime() {
        run_component(python, "values", &wasm.with_extension("component.wasm"));
        run_component(python, "memory", &wasm.with_extension("component.wasm"));
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn component_main_is_callable_without_io_imports() {
    let dir = temp_file("component_main", "");
    fs::create_dir(&dir).unwrap();
    let guest = dir.join("command.avo");
    let wasm = dir.join("command.wasm");
    fs::write(&guest, "pub fn main() {}\n").unwrap();
    build_wasip2(&guest, &wasm);
    if let Some(python) = python_with_wasmtime() {
        let run = run_component(python, "command", &wasm.with_extension("component.wasm"));
        assert!(run.stdout.is_empty());
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn wasm_multiword_id_graph_matches_native_under_wasmtime_cli() {
    let source = workspace_root().join("tests/wasm/multiword_id_graph.avo");
    let wasm = temp_file("week81_multiword_id", ".wasm");
    let debug = temp_file("week81_multiword_id_debug", std::env::consts::EXE_SUFFIX);
    let release = temp_file("week81_multiword_id_release", std::env::consts::EXE_SUFFIX);

    let jit = Command::new(avocet_bin())
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .args(["test"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        jit.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&jit.stdout),
        String::from_utf8_lossy(&jit.stderr)
    );
    assert!(String::from_utf8_lossy(&jit.stdout).contains("1 passed; 0 failed"));

    let native_build = Command::new(avocet_bin())
        .args(["build", "-o"])
        .arg(&debug)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        native_build.status.success(),
        "{}",
        String::from_utf8_lossy(&native_build.stderr)
    );
    let debug_run = Command::new(&debug).output().unwrap();
    assert!(debug_run.status.success());

    let release_build = Command::new(avocet_bin())
        .args(["build", "--release", "-o"])
        .arg(&release)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        release_build.status.success(),
        "{}",
        String::from_utf8_lossy(&release_build.stderr)
    );
    let release_run = Command::new(&release).output().unwrap();
    assert!(release_run.status.success());
    assert_eq!(debug_run.stdout, release_run.stdout);

    let wasm_build = Command::new(avocet_bin())
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&wasm)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        wasm_build.status.success(),
        "{}",
        String::from_utf8_lossy(&wasm_build.stderr)
    );

    let wasmtime_available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        wasmtime_available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required for the multiword ID backend gate"
    );
    if wasmtime_available {
        let component = wasm.with_file_name(format!(
            "{}.component.wasm",
            wasm.file_stem().unwrap().to_string_lossy()
        ));
        let run = Command::new("wasmtime")
            .args([
                "run",
                "-C",
                "cache=n",
                "--invoke",
                "wasi:cli/run.run@0.2.3()",
            ])
            .arg(component)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let mut expected = debug_run.stdout;
        expected.extend_from_slice(b"ok\n");
        assert_eq!(run.stdout, expected);
    }

    let _ = fs::remove_file(&debug);
    let _ = fs::remove_file(&release);
    let _ = fs::remove_file(&wasm);
    let _ = fs::remove_file(wasm.with_extension("wit"));
    let _ = fs::remove_file(wasm.with_file_name(format!(
        "{}.component.wasm",
        wasm.file_stem().unwrap().to_string_lossy()
    )));
}

#[test]
fn wasm_contract_and_narrow_integer_diagnostics_match_native() {
    assert_checks_match_native(
        "cor1_contracts",
        &[
            ("let value = positive(1)\n    println(\"{value}\")", None),
            (
                "let value = positive(0)\n    println(\"{value}\")",
                Some("E3012"),
            ),
        ],
    );
}

#[test]
fn wasm_contract_and_narrow_integer_diagnostics_match_native_for_i8_addition() {
    assert_checks_match_native(
        "cor1_narrow_integers",
        &[
            (
                "let value = add(127, 1)\n    println(\"{value}\")",
                Some("E3021"),
            ),
            ("let value = add(126, 1)\n    println(\"{value}\")", None),
        ],
    );
}

/// Runs each body natively and on WASM and compares the output or the trap code.
fn assert_checks_match_native(name: &str, bodies: &[(&str, Option<&str>)]) {
    let dir = TestTempDir::new(name);
    let source = dir.join("checks.avo");
    let wasm = dir.join("checks.wasm");
    let wasmtime_available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        wasmtime_available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required for COR-1"
    );
    for &(body, error) in bodies {
        fs::write(&source, format!("fn positive(x: i64) -> i64\n    requires x > 0\n{{ return x }}\nfn add(a: i8, b: i8) -> i8 {{ return a + b }}\npub fn main() {{\n    {body}\n}}\ntest \"native check\" {{\n    {body}\n}}\n")).unwrap();
        let native = Command::new(avocet_bin())
            .arg("run")
            .arg(&source)
            .output()
            .unwrap();
        build_wasip2(&source, &wasm);
        if let Some(code) = error {
            assert!(!native.status.success(), "{body}");
            let stderr = String::from_utf8_lossy(&native.stderr);
            assert!(stderr.contains(code), "{native:?}");
            let jit = Command::new(avocet_bin())
                .args(["test", "--error-format=ai-json"])
                .arg(&source)
                .output()
                .unwrap();
            let report: serde_json::Value = serde_json::from_slice(&jit.stdout).unwrap();
            assert!(!jit.status.success(), "{jit:?}");
            assert_eq!(report["diagnostics"][0]["code"], code, "{report}");
        } else {
            assert!(native.status.success(), "{native:?}");
        }
        if wasmtime_available {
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
            if let Some(code) = error {
                assert!(!run.status.success(), "{body}");
                assert!(
                    String::from_utf8_lossy(&run.stderr).contains(code),
                    "{run:?}"
                );
            } else {
                assert!(run.status.success(), "{run:?}");
                // Explicit component invocation prints its `result` after guest stdout.
                let mut expected = native.stdout;
                expected.extend_from_slice(b"ok\n");
                assert_eq!(run.stdout, expected, "{body}");
            }
        }
    }
}

#[test]
fn week_50_file_path_and_time_tests_run_with_wasip2() {
    use std::fmt::Write;

    let dir = temp_file("component_fs", "");
    fs::create_dir(&dir).unwrap();
    let path = workspace_root().join("tests/ui/pass/std_fs_path_time.avo");
    let mut runner = fs::read_to_string(&path).unwrap();
    let source = avocet_diag::SourceFile::new("std_fs_path_time.avo", runner.clone());
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty());
    let cases = parsed
        .program
        .items
        .iter()
        .filter_map(|item| match item {
            avocet_parser::ast::Item::Test(test) => Some(test),
            _ => None,
        })
        .collect::<Vec<_>>();

    // Compile the same assertions as guest functions and drive them through a WIT export.
    assert_eq!(cases.len(), 5);
    for (i, case) in cases.iter().enumerate().rev() {
        runner.replace_range(
            case.span.start..case.body.span.start,
            &format!("fn wasi_case_{i}() "),
        );
    }
    runner.push_str("\npub fn run_cases() -> bool {\n");
    for i in 0..cases.len() {
        writeln!(runner, "    wasi_case_{i}()").unwrap();
    }
    runner.push_str("    return true\n}\n");
    runner.push_str(
        r#"
pub fn can_write(destination: str) -> bool {
    return fs.write_new(destination, "") == Ok(())
}

pub fn move_if_absent(source: str, destination: str) -> bool {
    return fs.rename_new(source, destination) == Ok(())
}

pub fn main() {
    assert run_cases()
    println("WASI fs and time passed")
}
"#,
    );
    let guest = dir.join("week62_fs.avo");
    let wasm = dir.join("system.wasm");
    fs::write(&guest, runner).unwrap();
    build_wasip2(&guest, &wasm);
    if let Some(python) = python_with_wasmtime() {
        let run = run_component(python, "system", &wasm.with_extension("component.wasm"));
        assert_eq!(run.stdout, b"WASI fs and time passed\n");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn async_file_io_requires_native_execution() {
    let source = temp_file("async_file_target", ".avo");
    let wasm = temp_file("async_file_target", ".wasm");
    for (name, args) in [
        ("read_text_async", "\"input\""),
        ("write_text_async", "\"output\", \"text\""),
    ] {
        fs::write(
            &source,
            format!("pub async fn main() {{ let _ = await std.fs.{name}({args}) }}"),
        )
        .unwrap();
        let output = Command::new(avocet_bin())
            .args(["build", "--target", "wasm32-wasip2", "-o"])
            .arg(&wasm)
            .arg(&source)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stdout);
        assert!(!output.status.success(), "{stderr}");
        assert!(stderr.contains(&format!("std.fs.{name}")), "{stderr}");
        assert!(
            stderr.contains("not available on wasm32-wasip2"),
            "{stderr}"
        );
    }
    fs::remove_file(source).unwrap();
}

#[test]
fn cli_emit_mlir_wit_and_wasm_flags_work_cleanly() {
    let avo_src = workspace_root().join("tests/wasm/math_wallet.avo");

    let wit_out = Command::new(avocet_bin())
        .args(["emit-mlir", "--emit-wit"])
        .arg(&avo_src)
        .output()
        .expect("run avocet emit-mlir --emit-wit");
    assert!(
        wit_out.status.success(),
        "emit-mlir --emit-wit failed: {}",
        String::from_utf8_lossy(&wit_out.stderr)
    );
    let wit_txt = String::from_utf8_lossy(&wit_out.stdout);
    assert!(wit_txt.contains("package avocet:math-wallet@0.1.0;"));
    assert!(wit_txt.contains("world math-wallet {"));

    let ll_out = Command::new(avocet_bin())
        .args(["emit-mlir", "--wasm", "--emit-llvm"])
        .arg(&avo_src)
        .output()
        .expect("run avocet emit-mlir --wasm --emit-llvm");
    assert!(
        ll_out.status.success(),
        "emit-mlir --wasm --emit-llvm failed: {}",
        String::from_utf8_lossy(&ll_out.stderr)
    );
    let ll_txt = String::from_utf8_lossy(&ll_out.stdout);
    assert!(ll_txt.contains("target triple = \"wasm32-wasip2\""));
    assert!(ll_txt.contains("@cabi_realloc"));
    assert!(!ll_txt.contains("atomicrmw"));
}

#[test]
fn multiline_concatenation_and_stdout_agree_across_targets() {
    let dir = temp_file("week76_text", "");
    fs::create_dir(&dir).unwrap();
    let source = dir.join("multiline_text.avo");
    let original = fs::read_to_string(workspace_root().join("tests/wasm/multiline_text.avo"))
        .unwrap()
        .replace("\r\n", "\n");
    // Mix LF with a physical CRLF inside the literal without relying on checkout settings.
    fs::write(
        &source,
        original.replace("    {\"\"\"inner", "\r\n    {\"\"\"inner"),
    )
    .unwrap();
    let expected =
        "start42true\n\n    \"Avocet\" 한\n\r\n    inner \": text\n\n  end\nline\n\n\ntail";

    let test = Command::new(avocet_bin())
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(test.status.success(), "{test:?}");
    let jit = std::str::from_utf8(&test.stdout).unwrap();
    assert!(jit.contains(expected), "{jit:?}");

    let machine = Command::new(avocet_bin())
        .args(["test", "--error-format=ai-json"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(machine.status.success(), "{machine:?}");
    let report: serde_json::Value = serde_json::from_slice(&machine.stdout).unwrap();
    assert_eq!(report["status"], "ok");

    for release in [false, true] {
        let mut run = Command::new(avocet_bin());
        run.env("AVOCET_STRICT_ALLOC_AUDIT", "1").arg("run");
        if release {
            run.arg("--release");
        }
        let output = run.arg(&source).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, expected.as_bytes());
    }

    let wasm = dir.join("multiline_text.wasm");
    build_wasip2(&source, &wasm);
    if let Some(python) = python_with_wasmtime() {
        let output = run_component(python, "command", &wasm.with_extension("component.wasm"));
        assert_eq!(output.stdout, expected.as_bytes());
    }
    fs::remove_dir_all(dir).unwrap();
}

fn wasmtime_cli_available(gate: &str) -> bool {
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required for {gate}"
    );
    available
}

fn run_core_wasm(wasm: &Path) -> std::process::Output {
    Command::new("wasmtime")
        .args(["run", "-C", "cache=n"])
        .arg(wasm)
        .output()
        .unwrap()
}

#[test]
fn wasm_invariant_checks_construction_assignment_and_mut_arguments() {
    if !wasmtime_cli_available("record invariants") {
        return;
    }
    let temp = TestTempDir::new("wasm_invariant");
    let header = "struct A { v: i64\n invariant v >= 0\n}\nfn neg() -> i64 { return -1 }\nfn set(x: mut i64) { x = neg() }\n";
    for (name, body) in [
        ("construct", "let a = A { v: neg() }\n println(a.v)"),
        (
            "assign",
            "let mut a = A { v: 1 }\n a.v = neg()\n println(a.v)",
        ),
        (
            "mut_argument",
            "let mut a = A { v: 1 }\n set(a.v)\n println(a.v)",
        ),
    ] {
        let source = temp.join(format!("{name}.avo"));
        let wasm = temp.join(format!("{name}.wasm"));
        fs::write(
            &source,
            format!("{header}\npub fn main() {{\n {body}\n}}\n"),
        )
        .unwrap();
        let check = Command::new(avocet_bin())
            .args(["check", "--target=wasm32-wasip2"])
            .arg(&source)
            .output()
            .unwrap();
        assert!(check.status.success(), "{name}: {check:?}");
        build_wasip2(&source, &wasm);
        let run = run_core_wasm(&wasm);
        assert!(!run.status.success(), "{name}: {run:?}");
        assert!(
            String::from_utf8_lossy(&run.stderr).contains("E3014"),
            "{name}: {run:?}"
        );
    }
}

/// Short circuiting, calls and nested fields: `check` and `build` agree.
#[test]
fn wasm_invariant_accepts_the_conditions_of_contract_clauses() {
    let temp = TestTempDir::new("wasm_invariant_conditions");
    let source = temp.join("conditions.avo");
    fs::write(&source, "fn positive(v: i64) -> bool { return v > 0 }\nstruct Inner { v: i64 }\nstruct A { v: i64\n inner: Inner\n invariant v != 0 and 10 / v > 0\n invariant positive(v)\n invariant inner.v > 0\n}\npub fn main() { let a = A { v: 1, inner: Inner { v: 1 } }\n println(a.inner.v) }\n").unwrap();
    for command in ["check", "build"] {
        let output = Command::new(avocet_bin())
            .args([command, "--target=wasm32-wasip2"])
            .arg(&source)
            .output()
            .unwrap();
        assert!(output.status.success(), "{command}: {output:?}");
    }
}

#[test]
fn wasm_invariant_accepts_valid_records_and_checks_cow() {
    if !wasmtime_cli_available("valid record invariants") {
        return;
    }
    let temp = TestTempDir::new("wasm_invariant_valid");
    let source = temp.join("valid.avo");
    let wasm = temp.join("valid.wasm");
    fs::write(&source, "struct A { v: i64\n invariant v >= 0\n}\nfn bump(a: mut A) { a.v = a.v + 1 }\nfn identity(a: A) -> A { return a }\npub fn main() { let mut a = A { v: 2 }\n let b = a\n bump(a)\n let c = identity(a)\n println(b.v)\n println(c.v)\n}\n").unwrap();
    let (output, stats) = run_with_heap_stats(&source, &wasm);
    assert_eq!(output, b"2\n3\n");
    assert_eq!((stats.allocations - stats.frees, stats.live_bytes), (0, 0));
}

#[test]
fn wasm_invariant_checks_generic_and_narrow_records() {
    if !wasmtime_cli_available("generic record invariants") {
        return;
    }
    let temp = TestTempDir::new("wasm_invariant_generic");
    for (name, header, body) in [
        (
            "generic",
            "struct Checked<T> { value: T\n count: i64\n invariant count >= 0\n}",
            "let a = Checked<str> { value: \"x\", count: -1 }\n println(a.count)",
        ),
        (
            "narrow",
            "struct Checked { value: i8\n invariant value >= 0\n}",
            "let a = Checked { value: i8(-1) }\n println(i64(a.value))",
        ),
    ] {
        let source = temp.join(format!("{name}.avo"));
        let wasm = temp.join(format!("{name}.wasm"));
        fs::write(
            &source,
            format!("{header}\npub fn main() {{\n {body}\n}}\n"),
        )
        .unwrap();
        build_wasip2(&source, &wasm);
        let run = run_core_wasm(&wasm);
        assert!(!run.status.success(), "{name}: {run:?}");
        assert!(
            String::from_utf8_lossy(&run.stderr).contains("E3014"),
            "{name}: {run:?}"
        );
    }
}

#[test]
fn wasm_invariant_checks_directly_imported_record() {
    if !wasmtime_cli_available("imported record invariants") {
        return;
    }
    let temp = TestTempDir::new("wasm_imported_invariant");
    fs::write(
        temp.join("lib.avo"),
        "pub struct A { pub v: i64\n invariant v >= 0\n}\n",
    )
    .unwrap();
    let source = temp.join("main.avo");
    let wasm = temp.join("main.wasm");
    fs::write(
        &source,
        "use lib\npub fn main() { let a = lib.A { v: -1 }\n println(a.v) }\n",
    )
    .unwrap();
    build_wasip2(&source, &wasm);
    let run = run_core_wasm(&wasm);
    assert!(!run.status.success(), "{run:?}");
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("E3014"),
        "{run:?}"
    );
}

#[test]
fn defer_and_option_try_match_native() {
    let temp = TestTempDir::new("defer_try");
    let source = workspace_root().join("tests/wasm/defer_try.avo");
    let wasm = temp.join("defer_try.wasm");
    let check = Command::new(avocet_bin())
        .args(["check", "--target", "wasm32-wasip2"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(check.status.success(), "{check:?}");
    build_wasip2(&source, &wasm);
    let expected = b"success\ninner\nouter\n5\ninner\nouter\n-1\n";
    let jit = Command::new(avocet_bin())
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{jit:?}");
    for release in [false, true] {
        let mut cmd = Command::new(avocet_bin());
        cmd.arg("run");
        if release {
            cmd.arg("--release");
        }
        let native = cmd.arg(&source).output().unwrap();
        assert!(native.status.success(), "{native:?}");
        assert_eq!(native.stdout, expected);
    }
    if wasmtime_cli_available("defer and option propagation") {
        let run = run_core_wasm(&wasm);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, expected);
    }
}

#[test]
fn global_constants_and_trait_method_match_native() {
    let temp = TestTempDir::new("global_const_trait");
    let source = workspace_root().join("tests/wasm/global_const_trait.avo");
    let wasm = temp.join("global_const_trait.wasm");
    let check = Command::new(avocet_bin())
        .args(["check", "--target", "wasm32-wasip2"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(check.status.success(), "{check:?}");
    build_wasip2(&source, &wasm);
    let jit = Command::new(avocet_bin())
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{jit:?}");
    let expected = "50\n상수\ntrue\ntrue\n".as_bytes();
    for release in [false, true] {
        let mut cmd = Command::new(avocet_bin());
        cmd.arg("run");
        if release {
            cmd.arg("--release");
        }
        let native = cmd.arg(&source).output().unwrap();
        assert!(native.status.success(), "{native:?}");
        assert_eq!(native.stdout, expected);
    }
    if wasmtime_cli_available("global constants and trait method") {
        let run = run_core_wasm(&wasm);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, expected);
    }
}

#[test]
fn generic_trait_methods_match_native() {
    assert_wasm_command_matches_native("generic_trait", b"10\n20\n30\n");
}

#[test]
fn multiword_option_try_matches_native() {
    assert_wasm_command_matches_native(
        "option_try_multiword",
        b"forward cleanup\ntrue\nforward cleanup\ntrue\n42\n-1\ntrue\ntrue\n",
    );
}

#[test]
fn result_try_box_sizes_match_native() {
    let temp = TestTempDir::new("result_try");
    let source = workspace_root().join("tests/wasm/result_try.avo");
    let wasm = temp.join("result_try.wasm");
    let check = Command::new(avocet_bin())
        .args(["check", "--target", "wasm32-wasip2"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(check.status.success(), "{check:?}");
    build_wasip2(&source, &wasm);
    let jit = Command::new(avocet_bin())
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{jit:?}");
    let expected = b"7\ngrow cleanup\n9\ngrow cleanup\nerror 17\nshrink cleanup\n42\nshrink cleanup\nerror 18\n11\n9\n9\nheap 19!\nheap 19/heap 19\n12\nerror 17\nerror 17\n";
    for release in [false, true] {
        let mut cmd = Command::new(avocet_bin());
        cmd.arg("run");
        if release {
            cmd.arg("--release");
        }
        let native = cmd.arg(&source).output().unwrap();
        assert!(native.status.success(), "{native:?}");
        assert_eq!(native.stdout, expected);
    }
    if wasmtime_cli_available("Result propagation") {
        let run = run_core_wasm(&wasm);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, expected);
    }
}

fn assert_wasm_command_matches_native(name: &str, expected: &[u8]) {
    let temp = TestTempDir::new(name);
    let source = workspace_root().join(format!("tests/wasm/{name}.avo"));
    let wasm = temp.join(format!("{name}.wasm"));
    let check = Command::new(avocet_bin())
        .args(["check", "--target", "wasm32-wasip2"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(check.status.success(), "{check:?}");
    build_wasip2(&source, &wasm);
    let jit = Command::new(avocet_bin())
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{jit:?}");
    for release in [false, true] {
        let mut cmd = Command::new(avocet_bin());
        cmd.arg("run");
        if release {
            cmd.arg("--release");
        }
        let native = cmd.arg(&source).output().unwrap();
        assert!(native.status.success(), "{native:?}");
        assert_eq!(native.stdout, expected);
    }
    if wasmtime_cli_available(name) {
        let run = run_core_wasm(&wasm);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, expected);
    }
    if let Some(python) = python_with_wasmtime() {
        let run = run_component(python, "command", &wasm.with_extension("component.wasm"));
        assert_eq!(run.stdout, expected);
    }
}

const MAP_VALUES: &str = "\
    417 707731 0 false 8\n\
    low zero high\n\
    8 3 2 0 1\n\
    true false true\n\
    1\n\
    -1\n\
    7\n\
    2 indeed no 2\n\
    -128 127 255 -32768 65535 -2147483648 4294967295 true false\n\
    true true true\n\
    true true\n\
    one two 3 1 2\n\
    point\n\
    circle 4\n\
    tag@9\n\
    2 q r\n\
    s - true false\n\
    - 2\n\
    7 seven\n\
    true true\n\
    1 2 2 1\n\
    1 start 40 v0 v39\n\
    v0 changed v0 1\n\
    0 false 40\n\
    6 3 6 30 3\n\
    15\n\
    yy! none\n\
    true false\n\
    false true\n\
    false false\n\
    false\n\
    true false\n\
    true false\n\
    true true\n\
    ";

#[test]
fn map_values_match_native() {
    assert_wasm_command_matches_native("map_values", MAP_VALUES.as_bytes());
}

#[test]
fn missing_map_key_traps_with_the_native_code() {
    numeric_trap_case(
        "missing_map_key",
        "let m = {\"a\": 1}\n    println(m[\"b\"])",
        "E3099",
        "map key not found",
    );
}

/// What `AVOCET_WASM_HEAP_STATS` reports after `main`.
struct HeapStats {
    allocations: i64,
    frees: i64,
    live_bytes: i64,
    pages: i64,
}

/// Runs a build of `source` that counts its heap and overwrites the objects it frees.
fn run_with_heap_stats(source: &Path, wasm: &Path) -> (Vec<u8>, HeapStats) {
    let build = Command::new(avocet_bin())
        .env("AVOCET_WASM_HEAP_STATS", "1")
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(wasm)
        .arg(source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{source:?}: {build:?}");
    let run = run_core_wasm(wasm);
    assert!(run.status.success(), "{source:?}: {run:?}");
    let report = String::from_utf8(run.stderr).unwrap();
    let values: Vec<i64> = report.lines().map(|line| line.parse().unwrap()).collect();
    let [allocations, frees, _reused, live_bytes, _peak, pages] = values[..] else {
        panic!("{source:?}: {report}");
    };
    let stats = HeapStats {
        allocations,
        frees,
        live_bytes,
        pages,
    };
    (run.stdout, stats)
}

/// Every WASM command fixture prints what native code prints, reads no released object and
/// releases all it allocated. `part` is one of 16 shards of the sorted fixtures; the second
/// half of `part_<n>` is shard `n + 7`. `stdin` needs the host functions of the component.
fn check_fixtures_and_heap(part: usize) {
    if !wasmtime_cli_available("the WASM heap gate") {
        return;
    }
    let temp = TestTempDir::new(&format!("wasm_heap_{part}"));
    let mut sources: Vec<PathBuf> = fs::read_dir(workspace_root().join("tests/wasm"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "avo"))
        .filter(|path| !path.ends_with("stdin.avo"))
        .filter(|path| fs::read_to_string(path).unwrap().contains("fn main()"))
        .collect();
    let shared = [
        "fbip_receiver_reuse",
        "map_composites",
        "map_id_values",
        "map_iteration",
        "map_iteration_kinds",
        "map_mixed",
        "map_narrow_mixed",
        "map_optional_str",
        "map_remove_scalars",
        "maps_nested",
        "multiword_boxes",
        "records_enums",
        "value_eq_composites",
        "value_eq_evaluation",
        "value_eq_functions",
        "value_eq_identities",
        "value_eq_maps",
        "value_eq_recursive",
        "zero_sized_fields",
        "zero_sized_list_literals",
    ];
    let shared = shared.map(|name| {
        workspace_root()
            .join("tests/llvm_values")
            .join(format!("{name}.avo"))
    });
    sources.extend(shared);
    assert!(sources.len() > 40);
    sources.sort();
    for source in sources.iter().skip(part).step_by(16) {
        let (stdout, stats) = run_with_heap_stats(source, &temp.join("fixture.wasm"));
        let native = Command::new(avocet_bin())
            .arg("run")
            .arg(source)
            .output()
            .unwrap();
        assert!(native.status.success(), "{source:?}: {native:?}");
        assert_eq!(
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&native.stdout),
            "{source:?}"
        );
        assert_eq!(
            (stats.allocations - stats.frees, stats.live_bytes),
            (0, 0),
            "{source:?} leaks"
        );
    }
}

mod wasm_fixtures_match_native_and_release_their_heap {
    use super::check_fixtures_and_heap;

    #[test]
    fn part_1() {
        check_fixtures_and_heap(0);
    }

    #[test]
    fn part_1_second_half() {
        check_fixtures_and_heap(8);
    }

    #[test]
    fn part_2() {
        check_fixtures_and_heap(1);
    }

    #[test]
    fn part_2_second_half() {
        check_fixtures_and_heap(9);
    }

    #[test]
    fn part_3() {
        check_fixtures_and_heap(2);
    }

    #[test]
    fn part_3_second_half() {
        check_fixtures_and_heap(10);
    }

    #[test]
    fn part_4() {
        check_fixtures_and_heap(3);
    }

    #[test]
    fn part_4_second_half() {
        check_fixtures_and_heap(11);
    }

    #[test]
    fn part_5() {
        check_fixtures_and_heap(4);
    }

    #[test]
    fn part_5_second_half() {
        check_fixtures_and_heap(12);
    }

    #[test]
    fn part_6() {
        check_fixtures_and_heap(5);
    }

    #[test]
    fn part_6_second_half() {
        check_fixtures_and_heap(13);
    }

    #[test]
    fn part_7() {
        check_fixtures_and_heap(6);
    }

    #[test]
    fn part_7_second_half() {
        check_fixtures_and_heap(14);
    }

    #[test]
    fn part_8() {
        check_fixtures_and_heap(7);
    }

    #[test]
    fn part_8_second_half() {
        check_fixtures_and_heap(15);
    }
}

#[test]
fn list_mutation_matches_native_and_releases_heap() {
    if !wasmtime_cli_available("list mutation") {
        return;
    }
    let temp = TestTempDir::new("list_mutation");
    let source = workspace_root().join("tests/llvm_values/list_mutation.avo");
    let (stdout, stats) = run_with_heap_stats(&source, &temp.join("list_mutation.wasm"));
    let native = Command::new(avocet_bin())
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(native.status.success(), "{native:?}");
    assert_eq!(stdout, native.stdout);
    assert_eq!((stats.allocations - stats.frees, stats.live_bytes), (0, 0));
}

#[test]
fn list_mutation_matrix_matches_native_and_releases_heap() {
    if !wasmtime_cli_available("list mutation matrix") {
        return;
    }
    let temp = TestTempDir::new("list_mutation_matrix");
    let source = workspace_root().join("tests/wasm/list_mutation_matrix.avo");
    let check = Command::new(avocet_bin())
        .args(["check", "--target=wasm32-wasip2"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(check.status.success(), "{check:?}");
    let (stdout, stats) = run_with_heap_stats(&source, &temp.join("matrix.wasm"));
    let native = Command::new(avocet_bin())
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(native.status.success(), "{native:?}");
    assert_eq!(stdout, native.stdout);
    let mut expected = vec!["true"; 36];
    expected[1] = "3";
    expected[2] = "3";
    assert_eq!(
        String::from_utf8_lossy(&stdout).lines().collect::<Vec<_>>(),
        expected
    );
    assert_eq!((stats.allocations - stats.frees, stats.live_bytes), (0, 0));
}

#[test]
fn list_mutation_insert_out_of_bounds_traps() {
    if !wasmtime_cli_available("list insertion bounds") {
        return;
    }
    let temp = TestTempDir::new("list_insert_bounds");
    for index in [-1, 2] {
        let source = temp.join(format!("bounds_{index}.avo"));
        let wasm = temp.join(format!("bounds_{index}.wasm"));
        fs::write(
            &source,
            format!("fn main() {{ let mut xs = [1]\n xs.insert({index}, 3) }}\n"),
        )
        .unwrap();
        build_wasip2(&source, &wasm);
        let run = run_core_wasm(&wasm);
        assert!(!run.status.success(), "{run:?}");
        assert!(
            String::from_utf8_lossy(&run.stderr).contains("E3023"),
            "{run:?}"
        );
    }
}

/// These use `std.time`, whose host functions only the component has.
#[test]
fn wasm_map_fixtures_with_durations_match_native() {
    if !wasmtime_cli_available("Map fixtures with durations") {
        return;
    }
    let temp = TestTempDir::new("wasm_map_durations");
    for name in ["map_projections_contracts", "value_eq_payload_reads"] {
        let source = workspace_root().join(format!("tests/llvm_values/{name}.avo"));
        build_wasip2(&source, &temp.join(format!("{name}.wasm")));
        let run = run_core_wasm(&temp.join(format!("{name}.component.wasm")));
        let native = Command::new(avocet_bin())
            .arg("run")
            .arg(&source)
            .output()
            .unwrap();
        assert!(run.status.success() && native.status.success(), "{run:?}");
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&native.stdout),
            "{name}"
        );
    }
}

/// Released memory is reused: a hundred times the rounds need no more pages.
#[test]
fn wasm_memory_does_not_grow_with_the_number_of_rounds() {
    if !wasmtime_cli_available("the WASM heap gate") {
        return;
    }
    let temp = TestTempDir::new("wasm_memory_reuse");
    let text = fs::read_to_string(workspace_root().join("tests/wasm/memory_reuse.avo")).unwrap();
    let [few, many] = ["200", "20000"].map(|rounds| {
        let source = temp.join(format!("rounds_{rounds}.avo"));
        fs::write(
            &source,
            text.replace("rounds = 200", &format!("rounds = {rounds}")),
        )
        .unwrap();
        run_with_heap_stats(&source, &temp.join("rounds.wasm")).1
    });
    assert!(many.allocations > 50 * few.allocations);
    assert_eq!(few.pages, many.pages);
}

#[test]
fn string_chars_matches_native() {
    assert_wasm_command_matches_native(
        "string_chars",
        "0\n6\nA\né\n한\n😀\ne\ń\n3\n4\n한\n0:가\n1:x\n".as_bytes(),
    );
}

#[test]
fn string_lines_matches_native() {
    assert_wasm_command_matches_native(
        "string_lines",
        "0\n1\n[]\n3\n[가]\n[😀]\n[]\n2\n[hello]\n[world]\n1\ntrue\n2\n3\n".as_bytes(),
    );
}

#[test]
fn string_split_matches_native() {
    assert_wasm_command_matches_native("string_split", "1\n[]\n0\n2\n[가]\n[😀]\n5\n[]\n[a]\n[]\n[b]\n[]\n3\n[]\n[]\n[a]\n3\n[한]\n[한]\n[끝]\n1\n[short]\n2\n3\n".as_bytes());
}

#[test]
fn string_trim_matches_native() {
    assert_wasm_command_matches_native(
        "string_trim",
        b"true\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\n",
    );
}

#[test]
fn string_replace_matches_native() {
    assert_wasm_command_matches_native(
        "string_replace",
        "[XXa]\n[a]\n[abc]\n[]\n[]\n[XYZba]\n[☀é☀]\n[prefix-suffix]\n[abc]\ntrue\ntrue\ntrue\ntrue\n".as_bytes(),
    );
}

#[test]
fn string_replace_matrix_matches_native() {
    let mut expected = Vec::new();
    for text in ["", "a", "aa", "aba", "aaaaa", "é😀é", "a\0b"] {
        for from in ["", "a", "aa", "ab", "é", "😀", "\0", "missing"] {
            for to in ["", "X", "xx", "한"] {
                let replaced = if from.is_empty() {
                    text.to_string()
                } else {
                    text.replace(from, to)
                };
                expected.extend_from_slice(replaced.as_bytes());
                expected.push(b'\n');
            }
        }
    }
    assert_wasm_command_matches_native("string_replace_matrix", &expected);
}

#[test]
fn string_search_matches_native() {
    let mut expected = String::new();
    for text in ["", "a", "aaaa", "aba", "é😀é", "a\0b"] {
        for needle in ["", "a", "aa", "b", "aba", "é", "😀", "\0", "missing"] {
            use std::fmt::Write;
            writeln!(expected, "{}", text.contains(needle)).unwrap();
            writeln!(expected, "{}", text.starts_with(needle)).unwrap();
            writeln!(expected, "{}", text.ends_with(needle)).unwrap();
            writeln!(expected, "{}", text.find(needle).map_or(-1, |i| i as i64)).unwrap();
        }
    }
    assert_wasm_command_matches_native("string_search", expected.as_bytes());
}

#[test]
fn string_slice_repeat_matches_native() {
    let mut expected = String::new();
    let text = "aé한😀z";
    let boundary = |offset: i64| {
        let mut offset = offset.clamp(0, text.len() as i64) as usize;
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    };
    for start in -3..12 {
        for end in -3..12 {
            let start = boundary(start);
            let end = boundary(end).max(start);
            expected.push_str(&text[start..end]);
            expected.push('\n');
        }
    }
    expected.push_str("\naé한😀z\n");
    for value in ["", "a", "é😀"] {
        for count in [-3, 0, 1, 2, 5] {
            expected.push_str(&value.repeat(count.max(0) as usize));
            expected.push('\n');
        }
    }
    expected.push_str("true\n");
    assert_wasm_command_matches_native("string_slice_repeat", expected.as_bytes());
}

#[test]
fn string_join_matches_native() {
    assert_wasm_command_matches_native(
        "string_join",
        "[]\n0\n[one]\n1\n[:a:한:]\n4\n[é😀x]\n3\ntrue\ntrue\ntrue\n".as_bytes(),
    );
}

#[test]
fn string_compare_matches_native() {
    let mut expected = String::new();
    for left in ["", "a", "aa", "a\0", "é", "한", "😀"] {
        for right in ["", "a", "aa", "a\0", "é", "한", "😀"] {
            use std::fmt::Write;
            let comparison = match left.cmp(right) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            };
            writeln!(expected, "{comparison}").unwrap();
            writeln!(expected, "{}", left < right).unwrap();
            writeln!(expected, "{}", left <= right).unwrap();
            writeln!(expected, "{}", left > right).unwrap();
            writeln!(expected, "{}", left >= right).unwrap();
        }
    }
    assert_wasm_command_matches_native("string_compare", expected.as_bytes());
}

#[test]
fn string_upper_matches_native() {
    let mut expected = String::new();
    for text in ["", "hello", "straße", "ﬃ", "ıİ", "ᾀ", "𐐨", "a\0ß"] {
        expected.push_str(&text.to_uppercase());
        expected.push('\n');
    }
    expected.push_str("12STRASSE\n12straße\n");
    assert_wasm_command_matches_native("string_upper", expected.as_bytes());
}

#[test]
fn string_lower_matches_native() {
    let mut expected = String::new();
    for text in [
        "",
        "HELLO",
        "İ",
        "ΟΣ",
        "Σ",
        "AΣA",
        "AΣ B",
        "AΣ\u{301}A",
        "AΣ\u{301} ",
        "AΣ'A",
        "AΣ'!",
        "𐐀",
        "A\0Σ",
    ] {
        expected.push_str(&text.to_lowercase());
        expected.push('\n');
    }
    expected.push_str("12ος\n12ΟΣ\n");
    assert_wasm_command_matches_native("string_lower", expected.as_bytes());
}

#[test]
fn string_lower_matches_unicode_mappings_and_context_boundaries() {
    use std::fmt::Write;
    let mut points = Vec::new();
    let mut previous_kind = 0;
    for point in 0..=0x10FFFF {
        let Some(ch) = char::from_u32(point) else {
            continue;
        };
        let cased = format!("AΣ{ch} ").to_lowercase().starts_with("aσ");
        let transparent = format!("AΣ{ch}A").to_lowercase().starts_with("aσ");
        let kind = if cased {
            1
        } else if transparent {
            2
        } else {
            0
        };
        if kind != previous_kind {
            if let Some(previous) = point.checked_sub(1).and_then(char::from_u32) {
                points.push(previous);
            }
            points.push(ch);
            previous_kind = kind;
        }
        if ch.to_lowercase().collect::<String>() != ch.to_string() {
            points.push(ch);
        }
    }
    points.sort_unstable();
    points.dedup();
    let mut input = String::new();
    for ch in points {
        input.push_str("AΣ");
        input.push(ch);
        input.push_str("A|AΣ");
        input.push(ch);
        input.push_str(" |");
        input.push(ch);
        input.push_str("Σ|");
    }
    let mut literal = String::new();
    for ch in input.chars() {
        write!(literal, "\\u{{{:x}}}", ch as u32).unwrap();
    }
    let expected = format!("{}\n", input.to_lowercase());
    let temp = TestTempDir::new("all_unicode_lower");
    let source = temp.join("lower.avo");
    let wasm = temp.join("lower.wasm");
    fs::write(
        &source,
        format!("pub fn main() {{ println(\"{literal}\".to_lower()) }}\n"),
    )
    .unwrap();
    let check = Command::new(avocet_bin())
        .args(["check", "--target", "wasm32-wasip2"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(check.status.success(), "{check:?}");
    build_wasip2(&source, &wasm);
    for release in [false, true] {
        let mut cmd = Command::new(avocet_bin());
        cmd.arg("run");
        if release {
            cmd.arg("--release");
        }
        let native = cmd.arg(&source).output().unwrap();
        assert!(native.status.success(), "{native:?}");
        assert_eq!(native.stdout, expected.as_bytes());
    }
    if wasmtime_cli_available("Unicode lowercase mappings and context") {
        let run = run_core_wasm(&wasm);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, expected.as_bytes());
    }
}

#[test]
fn string_upper_matches_all_rust_unicode_mappings() {
    use std::fmt::Write;
    let mut source_literal = String::new();
    let mut expected = String::new();
    for point in 0..=0x10FFFF {
        let Some(ch) = char::from_u32(point) else {
            continue;
        };
        let upper: String = ch.to_uppercase().collect();
        if upper != ch.to_string() {
            write!(source_literal, "\\u{{{point:x}}}").unwrap();
            expected.push_str(&upper);
        }
    }
    expected.push('\n');
    let temp = TestTempDir::new("all_unicode_upper");
    let source = temp.join("upper.avo");
    let wasm = temp.join("upper.wasm");
    fs::write(
        &source,
        format!("pub fn main() {{ println(\"{source_literal}\".to_upper()) }}\n"),
    )
    .unwrap();
    let check = Command::new(avocet_bin())
        .args(["check", "--target", "wasm32-wasip2"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(check.status.success(), "{check:?}");
    build_wasip2(&source, &wasm);
    for release in [false, true] {
        let mut cmd = Command::new(avocet_bin());
        cmd.arg("run");
        if release {
            cmd.arg("--release");
        }
        let native = cmd.arg(&source).output().unwrap();
        assert!(native.status.success(), "{native:?}");
        assert_eq!(native.stdout, expected.as_bytes());
    }
    if wasmtime_cli_available("all Unicode uppercase mappings") {
        let run = run_core_wasm(&wasm);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, expected.as_bytes());
    }
}

#[test]
fn string_repeat_rejects_unrepresentable_size_before_allocation() {
    let temp = TestTempDir::new("string_repeat_overflow");
    let source = temp.join("overflow.avo");
    let wasm = temp.join("overflow.wasm");
    fs::write(
        &source,
        "pub fn main() { println(\"a\".repeat(2147483632)) }\n",
    )
    .unwrap();
    build_wasip2(&source, &wasm);
    if wasmtime_cli_available("string repeat overflow") {
        let run = run_core_wasm(&wasm);
        assert!(!run.status.success(), "{run:?}");
        assert!(
            String::from_utf8_lossy(&run.stderr).contains("unreachable"),
            "{run:?}"
        );
    }
}

#[test]
fn shadowed_local_constant_matches_native_scoping() {
    let temp = TestTempDir::new("const_shadow");
    let source = temp.join("shadow.avo");
    let wasm = temp.join("shadow.wasm");
    fs::write(
        &source,
        "const X: i64 = 1\npub fn main() {\n    println(X)\n    const X: i64 = 2\n    println(X)\n}\n",
    )
    .unwrap();
    let check = Command::new(avocet_bin())
        .args(["check", "--target", "wasm32-wasip2"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(check.status.success(), "{check:?}");
    build_wasip2(&source, &wasm);
    for release in [false, true] {
        let mut cmd = Command::new(avocet_bin());
        cmd.arg("run");
        if release {
            cmd.arg("--release");
        }
        let native = cmd.arg(&source).output().unwrap();
        assert!(native.status.success(), "{native:?}");
        assert_eq!(native.stdout, b"1\n2\n");
    }
    if wasmtime_cli_available("shadowed local constant") {
        let run = run_core_wasm(&wasm);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(run.stdout, b"1\n2\n");
    }
}

#[test]
fn string_pad_and_parse_match_native() {
    let expected = "\
[00042]
[42...]
[abc]
[abc]
[abc]
[   hi]
[hi   ]
[★★가나]
[가나😀😀😀]
[ééé]
[]
i0=some(0)
in0=some(0)
ip42=some(42)
in42=some(-42)
imax=some(9223372036854775807)
imin=some(-9223372036854775808)
iover=none
iunder=none
iempty=none
isign=none
ispace=none
itrail=none
ialpha=none
f0=ok:true:true
fn0=ok:true:true
fp1=ok:true:true
fneg=ok:true:true
f01=ok:true:true
f02=ok:true:true
f03=ok:true:true
fpi=ok:true:true
flead=ok:true:true
ftrail=ok:true:true
fsci1=ok:true:true
fsci2=ok:true:true
fsci3=ok:true:true
fmax=ok:true:true
fmin_norm=ok:true:true
fsub_min=ok:true:true
fsub_up=ok:true:true
fsub_down=ok:true:true
fovf=ok:true:true
fnovf=ok:true:true
fuf=ok:true:true
fnuf=ok:true:true
finf=ok:true:true
fpinf=ok:true:true
fninf=ok:true:true
fnan=nan:true
fnnan=nan:true
fb_empty=none
fb_dot=none
fb_sdot=none
fb_e=none
fb_ep=none
fb_space=none
fb_trail=none
fb_dots=none
fb_word=none
";
    assert_wasm_command_matches_native("string_pad_parse", expected.as_bytes());
}

#[test]
fn local_and_non_finite_float_constants_match_native() {
    let expected = "\
-7:500:100:true:global
inf64:true:true:true
inf32:true:true
global:local:true
1
2
367
467
";
    assert_wasm_command_matches_native("const_local_and_floats", expected.as_bytes());
}

#[test]
fn advanced_traits_and_mut_receivers_match_native() {
    let expected = "\
hits:5=10
8
hits:8
22
hits:12
33
wrap
box:9=18
2:12:13
hits!
none
ok:22
err:fail:hits
";
    assert_wasm_command_matches_native("traits_advanced", expected.as_bytes());
}

#[test]
fn defer_and_try_control_flow_match_native() {
    let expected = "\
chained:exit
hello:rec:7
chained:exit
none
chained:exit
none
chained:exit
none
iter:0
iter:1
iter:2
iter:3
for:0
for:1
for:2
block:body
block:inner
block:outer
fn:exit
loop:ok:5
early:for:0
early:for:1
early:for:2
early:fn
early:err:boom
";
    assert_wasm_command_matches_native("defer_try_control_flow", expected.as_bytes());
}

/// RFC-0022 on `wasm32-wasip2` (0.1.4-w10): the WASM output of the numeric matrix equals
/// the JIT output, each trap has the native message, and an explicit format spec, which WASM
/// cannot format yet, is a build error rather than a different result.
#[test]
fn numeric_contract_matches_native_on_wasm32_wasip2() {
    let temp = TestTempDir::new("numeric_contract");
    let source = workspace_root().join("tests/wasm/numeric_contract.avo");
    let wasm = temp.join("numeric_contract.wasm");
    build_wasip2(&source, &wasm);
    let jit = Command::new(avocet_bin())
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{jit:?}");
    let available = wasmtime_cli_available("the RFC-0022 WASM gate");
    if available {
        let run = run_core_wasm(&wasm);
        assert!(run.status.success(), "{run:?}");
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&jit.stdout)
        );
    }
}

/// Runs a program that traps on both targets. WASM writes the native message to standard error,
/// without the IDs that only name native trap sites, and the trap function `name` stops it.
fn trap_case(test_name: &str, source: &str, code: &str, name: &str) {
    let temp = TestTempDir::new(test_name);
    let case = temp.join("trap.avo");
    let case_wasm = temp.join("trap.wasm");
    fs::write(&case, source).unwrap();
    let native = Command::new(avocet_bin())
        .arg("run")
        .arg(&case)
        .output()
        .unwrap();
    assert!(!native.status.success(), "{source}");
    let native = String::from_utf8_lossy(&native.stderr).into_owned();
    let message = native.lines().next().unwrap_or_default();
    let message = message.split(" (trap_id=").next().unwrap();
    assert!(message.contains(code), "{source}: {native}");
    build_wasip2(&case, &case_wasm);
    if wasmtime_cli_available("the WASM trap messages") {
        let run = run_core_wasm(&case_wasm);
        assert!(!run.status.success(), "{source}");
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert_eq!(stderr.lines().next(), Some(message), "{source}: {stderr}");
        assert!(stderr.contains(&format!("!{name}\n")), "{source}: {stderr}");
    }
}

fn numeric_trap_case(test_name: &str, body: &str, code: &str, name: &str) {
    let source = format!("fn main() {{\n    {body}\n}}\n");
    trap_case(test_name, &source, code, &format!("{code}: {name}"));
}

#[test]
fn numeric_shift_location_matches_the_operator_on_wasm() {
    let source =
        "fn shift(n: i64) -> u8 {\n    return u8(1) << n\n}\nfn main() { println(shift(9)) }\n";
    let temp = TestTempDir::new("numeric_shift_location");
    let path = temp.join("location.avo");
    fs::write(&path, source).unwrap();
    let native = Command::new(avocet_bin())
        .arg("run")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&native.stderr).contains("E3024 invalid_shift_count at 2:18"),
        "{native:?}"
    );
    trap_case(
        "numeric_shift_location_wasm",
        source,
        "E3024",
        "E3024: invalid_shift_count",
    );
}

macro_rules! numeric_trap_tests {
    ($( $test:ident: ($body:expr, $code:expr, $name:expr) ),+ $(,)?) => {
        $(
            #[test]
            fn $test() {
                numeric_trap_case(stringify!($test), $body, $code, $name);
            }
        )+
    };
}

numeric_trap_tests! {
    numeric_shift_negative_i64: ("let n: i64 = -1\n    println(u8(1) << n)", "E3024", "invalid_shift_count"),
    numeric_shift_u8_width: ("let n: i64 = 8\n    println(u8(1) << n)", "E3024", "invalid_shift_count"),
    numeric_shift_i64_width: ("let n: u8 = 64\n    println(i64(1) >> n)", "E3024", "invalid_shift_count"),
    numeric_shift_u64_max: ("let n: u64 = 18446744073709551615\n    println(i32(1) << n)", "E3024", "invalid_shift_count"),
    numeric_shift_i32_min: ("let n: i32 = -2147483648\n    println(u16(1) << n)", "E3024", "invalid_shift_count"),
    numeric_shift_compound_width: ("let mut v: u8 = 1\n    let n: i64 = 8\n    v <<= n\n    println(v)", "E3024", "invalid_shift_count"),
    numeric_shift_literal_width: ("println(i8(1) << 8)", "E3024", "invalid_shift_count"),
    numeric_clamp_signed_reversed: ("let lo: i64 = 3\n    println(5.clamp(lo, 2))", "E3025", "invalid_clamp_bounds"),
    numeric_clamp_unsigned_reversed: ("let lo: u32 = 4000000000\n    println(u32(5).clamp(lo, u32(1)))", "E3025", "invalid_clamp_bounds"),
    numeric_clamp_f64_nan_lower: ("let nan: f64 = 0.0 / 0.0\n    println(1.0.clamp(nan, 2.0) > 0.0)", "E3025", "invalid_clamp_bounds"),
    numeric_clamp_f32_nan_upper: ("let nan: f32 = f32(0.0) / f32(0.0)\n    println(f32(1.0).clamp(f32(0.0), nan) > f32(0.0))", "E3025", "invalid_clamp_bounds"),
    numeric_shift_u32_count: ("let n: u32 = 4294967295\n    println(i8(1) >> n)", "E3024", "invalid_shift_count"),
    numeric_shift_i8_count: ("let n: i8 = -128\n    println(u64(1) << n == u64(0))", "E3024", "invalid_shift_count"),
    numeric_shift_u16_and_i16: ("let n: u16 = 65535\n    println(i16(1) << n)", "E3024", "invalid_shift_count"),
    numeric_shift_u32_value: ("let n: i16 = 32\n    println(u32(1) << n)", "E3024", "invalid_shift_count"),
    numeric_clamp_i8_reversed: ("let lo: i8 = -1\n    println(i8(0).clamp(lo, i8(-128)))", "E3025", "invalid_clamp_bounds"),
    numeric_clamp_u64_reversed: ("let lo: u64 = 18446744073709551615\n    println(u64(0).clamp(lo, u64(9223372036854775808)))", "E3025", "invalid_clamp_bounds"),
    numeric_clamp_f32_shortest_text: ("let lo: f32 = f32(0.1)\n    println(f32(1.0).clamp(lo, f32(-16777216.0)) > f32(0.0))", "E3025", "invalid_clamp_bounds"),
    numeric_clamp_f64_shortest_text: ("let lo: f64 = 0.1 + 0.2\n    println(1.0.clamp(lo, -0.0) > 0.0)", "E3025", "invalid_clamp_bounds"),
    numeric_clamp_f64_infinite: ("let lo: f64 = 1.0 / 0.0\n    println(1.0.clamp(lo, -1.0 / 0.0) > 0.0)", "E3025", "invalid_clamp_bounds"),
    numeric_overflow_i8_add: ("let a: i8 = 127\n    println(a + i8(1))", "E3021", "integer_overflow"),
    numeric_overflow_u32_subtract: ("let a: u32 = 0\n    println(a - u32(1))", "E3021", "integer_overflow"),
    numeric_overflow_i8_abs: ("let a: i8 = -128\n    println(a.abs())", "E3021", "integer_overflow"),
    numeric_overflow_i64_divide: ("let a: i64 = -9223372036854775807 - 1\n    let m: i64 = -1\n    println(a / m)", "E3021", "integer_overflow"),
    numeric_overflow_u64_from_neg_i64: ("let m: i64 = -1\n    println(u64(m) == u64(0))", "E3021", "integer_overflow"),
    numeric_overflow_i64_from_u64_max: ("let u: u64 = 18446744073709551615\n    println(i64(u))", "E3021", "integer_overflow"),
    numeric_overflow_u64_from_neg_f64: ("let f: f64 = -0.5\n    println(u64(f) == u64(0))", "E3021", "integer_overflow"),
    numeric_overflow_u64_from_nan: ("let f: f64 = 0.0 / 0.0\n    println(u64(f) == u64(0))", "E3021", "integer_overflow"),
    numeric_overflow_u64_from_two_pow_64: ("let f: f64 = 18446744073709551616.0\n    println(u64(f) == u64(0))", "E3021", "integer_overflow"),
    numeric_remainder_by_zero: ("let z: u8 = 0\n    println(u8(5) % z)", "E3020", "division_by_zero"),
}

fn unsupported_numeric_operation_case(test_name: &str, body: &str, operation: &str) {
    let temp = TestTempDir::new(test_name);
    let case = temp.join("unsupported.avo");
    let case_wasm = temp.join("unsupported.wasm");
    fs::write(&case, format!("fn main() {{\n    {body}\n}}\n")).unwrap();
    let build = Command::new(avocet_bin())
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&case_wasm)
        .arg(&case)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&build.stdout);
    assert!(!build.status.success(), "{body}");
    assert!(
        stderr.contains("unsupported wasm32-wasip2 operations") && stderr.contains(operation),
        "{body}: {stderr}"
    );
}

macro_rules! unsupported_numeric_operation_tests {
    ($( $test:ident: ($body:expr, $operation:expr) ),+ $(,)?) => {
        $(
            #[test]
            fn $test() {
                unsupported_numeric_operation_case(stringify!($test), $body, $operation);
            }
        )+
    };
}

unsupported_numeric_operation_tests! {
    numeric_unsupported_f64_format_spec: ("let x: f64 = 1.5\n    println(\"{x:.2}\")", "__fmt"),
    numeric_unsupported_f32_format_spec: ("let x: f32 = f32(1.5)\n    println(\"{x:8}\")", "__fmt"),
    numeric_unsupported_i64_format_spec: ("let x = 1\n    println(\"{x:5}\")", "__fmt"),
    numeric_unsupported_u64_format_spec: ("let x: u64 = 1\n    println(\"{x:x}\")", "__fmt"),
}

macro_rules! trap_tests {
    ($( $test:ident: ($source:expr, $message:expr, $name:expr) ),+ $(,)?) => {
        $(
            #[test]
            fn $test() {
                trap_case(stringify!($test), $source, $message, $name);
            }
        )+
    };
}

trap_tests! {
    trap_message_requires: (
        "fn f(a: i64) -> i64\n    requires a > 0\n{ return a }\nfn main() { println(f(0)) }\n",
        "E3012: contract precondition failed", "E3012: contract_unmet"
    ),
    trap_message_ensures: (
        "fn f(a: i64) -> i64\n    ensures result > 0\n{ return a }\nfn main() { println(f(0)) }\n",
        "E3013: contract postcondition failed", "E3013: postcondition_failed"
    ),
    trap_message_invariant: (
        "struct P { x: i64\n    invariant x > 0\n}\nfn main() {\n    let mut p = P { x: 1 }\n    p.x = 0\n    println(p.x)\n}\n",
        "E3014: struct invariant failed", "E3014: invariant_failed"
    ),
    trap_message_assert: (
        "fn f(a: i64) { assert a == 1 }\nfn main() { f(0) }\n",
        "contract or assertion failed", "assertion_failed"
    ),
    trap_message_index: (
        "fn f(xs: [i64], i: i64) -> i64 {\n    return xs[i]\n}\nfn main() { println(f([1, 2], -5)) }\n",
        "E3023 index_out_of_bounds at 2:14 (index=-5, len=2)", "E3023: index_out_of_bounds"
    ),
    trap_message_insert: (
        "fn main() {\n    let mut xs = [1]\n    xs.insert(5, 3)\n}\n",
        "E3023 index_out_of_bounds (index=5, len=1)", "E3023: index_out_of_bounds"
    ),
    trap_message_map_key: (
        "fn f(m: {str: i64}) -> i64 { return m[\"zz\"] }\nfn main() { println(f({\"a\": 1})) }\n",
        "E3099: map key not found", "E3099: map key not found"
    ),
}

/// The limits of the WASM memory have no native counterpart. They leave a message too, and the
/// output written before the trap is kept.
#[test]
fn trap_messages_of_memory_limits() {
    if !wasmtime_cli_available("the WASM trap messages") {
        return;
    }
    let temp = TestTempDir::new("trap_memory");
    // A record of 1,600 bytes on the frame stack.
    let fields = |value: &str| -> String { (0..200).map(|i| format!("a{i}: {value}, ")).collect() };
    let recursive = format!(
        "struct P {{ {} }}\nfn f(n: i64) -> i64 {{\n    if n == 0 {{ return 0 }}\n    let p = P {{ {} }}\n    return f(n - 1) + p.a7\n}}\n",
        fields("i64"),
        fields("n")
    );
    for (name, body, message, frame) in [
        (
            "grow",
            "    let mut xs: [i64] = []\n    while true { xs.push(1) }\n".to_string(),
            "avocet runtime error: out of memory",
            "!out_of_memory\n",
        ),
        (
            "text",
            "    println(\"0123456789\".repeat(300000000).len)\n".to_string(),
            "avocet runtime error: out of memory",
            "!out_of_memory\n",
        ),
        (
            "frames",
            "    println(f(1000000))\n".to_string(),
            "avocet runtime error: stack overflow",
            "!stack_overflow\n",
        ),
    ] {
        let source = temp.join(format!("{name}.avo"));
        let wasm = temp.join(format!("{name}.wasm"));
        fs::write(
            &source,
            format!("{recursive}fn main() {{\n    println(\"before\")\n{body}}}\n"),
        )
        .unwrap();
        build_wasip2(&source, &wasm);
        let run = Command::new("wasmtime")
            .args(["run", "-C", "cache=n", "-W", "max-memory-size=16777216"])
            .arg(&wasm)
            .output()
            .unwrap();
        assert!(!run.status.success(), "{name}: {run:?}");
        assert_eq!(run.stdout, b"before\n", "{name}");
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert_eq!(stderr.lines().next(), Some(message), "{name}: {stderr}");
        assert!(stderr.contains(frame), "{name}: {stderr}");
    }
}

/// Both target checking and building accept each list mutation.
#[test]
fn wasm_list_mutation_check_and_build_agree() {
    let temp = TestTempDir::new("list_mutation_target");
    let source = temp.join("mutation.avo");
    fs::write(
        &source,
        "fn main() {\n    let mut xs = [1, 2, 3]\n    xs.push(4)\n    println(xs.pop() ?? 0)\n    xs.insert(0, 9)\n    println(xs.remove(1) ?? 0)\n    xs.clear()\n}\n",
    )
    .unwrap();
    let check = Command::new(avocet_bin())
        .args(["check", "--target=wasm32-wasip2", "--error-format=ai-json"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(check.status.success(), "{check:?}");
    let build = Command::new(avocet_bin())
        .args([
            "build",
            "--target=wasm32-wasip2",
            "--error-format=ai-json",
            "-o",
        ])
        .arg(temp.join("mutation.wasm"))
        .arg(&source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
}
