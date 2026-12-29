//! Week 29 Release Mode Native Binary E2E Tests (`avocet build --release` & `avocet run --release`).

use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn avocet_bin() -> &'static str {
    env!("CARGO_BIN_EXE_avocet")
}

fn temp_file(prefix: &str, ext: &str) -> std::path::PathBuf {
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    std::env::temp_dir().join(format!("{prefix}_{pid}_{id}.{ext}"))
}

#[test]
fn release_while_keeps_the_check_after_an_index_overwrite() {
    let source = temp_file("avocet_llvm_while_guard", "avo");
    fs::write(
        &source,
        r#"
fn make_list() -> [i64] {
    return [10, 20]
}

fn collect(xs: [i64], rounds: i64, reset: bool) -> i64 {
    let mut pos = 0
    let mut remaining = rounds
    let mut total = 0
    while remaining > 0 {
        total += xs[pos]
        if reset {
            pos = -1
        }
        total += xs[pos]
        total += xs[pos]
        remaining -= 1
    }
    return total
}

pub fn main() {
    println(collect(make_list(), 2, true))
}
"#,
    )
    .unwrap();
    let output = Command::new(avocet_bin())
        .args(["run", "--release"])
        .arg(&source)
        .output()
        .unwrap();
    let fallback = String::from_utf8_lossy(&output.stderr).contains("falling back to Cranelift");
    if fallback {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
            "{output:?}"
        );
    } else {
        assert_eq!(output.status.code(), Some(101), "{output:?}");
    }
    fs::remove_file(source).unwrap();
}

const RUNTIME_CALLS: &str = r#"
fn source() -> [i64] {
    return [1, 2, 3]
}

fn show_first(values: [i64]) {
    println(values[0])
}

fn limit(n: i64) -> bool
    requires n >= 0
{
    return n < 10
}

pub fn main() {
    let original = source()
    let mut copy = original
    copy[0] = 42
    let label = "LLVM " + "✓"
    print(label)
    println("")
    show_first(original)
    show_first(copy)
    println(copy.len)
    println(limit(label.len))
}
"#;
const RUNTIME_CALLS_OUTPUT: &str = "LLVM ✓\n1\n42\n3\ntrue\n";

#[test]
fn release_uses_llvm_for_runtime_calls_and_matches_debug_and_fallback() {
    let source = temp_file("avocet_llvm_runtime", "avo");
    let exe_ext = if cfg!(windows) { "exe" } else { "bin" };
    let debug = temp_file("avocet_llvm_debug", exe_ext);
    let release = temp_file("avocet_llvm_release", exe_ext);
    let ir = temp_file("avocet_llvm_runtime", "ll");
    fs::write(&source, RUNTIME_CALLS).unwrap();

    let build = |dest: &std::path::Path, profile: &[&str]| {
        let mut command = Command::new(avocet_bin());
        command
            .arg("build")
            .args(profile)
            .arg(&source)
            .arg("-o")
            .arg(dest);
        if dest == release {
            command.arg("--emit-llvm-ir").arg(&ir);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        output
    };
    let run = |path: &std::path::Path| {
        let output = Command::new(path).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .replace("\r\n", "\n")
    };

    let emitted = Command::new(avocet_bin())
        .args(["emit-mlir", "--emit-llvm"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(emitted.status.success(), "{emitted:?}");
    let llvm_ir = String::from_utf8(emitted.stdout).unwrap();
    assert!(
        llvm_ir.contains("call ptr @avocet_str_concat("),
        "{llvm_ir}"
    );
    assert!(
        llvm_ir.contains("call void @avocet_aot_print_str("),
        "{llvm_ir}"
    );

    build(&debug, &[]);
    let optimized = build(&release, &["--release"]);
    let stdout = String::from_utf8_lossy(&optimized.stdout);
    let llvm_used = stdout.contains("LLVM -O3:");
    if llvm_used || std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_some() {
        assert!(llvm_used, "{optimized:?}");
        let ir = fs::read_to_string(&ir).unwrap();
        assert!(ir.contains("define internal void @avocet_native_main()"));
        assert!(ir.contains("call ptr @avocet_cow_list("));
        // The common SCF/memref lowering expands list indexing into a bounds
        // check and a direct load, so the LLVM IR has no avocet_list_get call.
        assert!(ir.contains("call void @avocet_trap_list_bounds(i64"));
        assert!(ir.contains("call void @avocet_aot_print_str("));
        assert!(ir.contains("call void @avocet_aot_print_bool("));
        let run_cli = Command::new(avocet_bin())
            .args(["run", "--release"])
            .arg(&source)
            .output()
            .unwrap();
        assert!(run_cli.status.success(), "{run_cli:?}");
        assert_eq!(
            String::from_utf8(run_cli.stdout)
                .unwrap()
                .replace("\r\n", "\n"),
            run(&debug)
        );
    } else {
        let stderr = String::from_utf8_lossy(&optimized.stderr);
        assert!(
            stderr.contains("LLVM compiler unavailable"),
            "{optimized:?}"
        );
    }
    assert_eq!(run(&debug), RUNTIME_CALLS_OUTPUT);
    assert_eq!(run(&release), run(&debug));
    if llvm_used {
        let body = fs::read_to_string(&source).unwrap();
        fs::write(&source, body.replace("limit(label.len)", "limit(-1)")).unwrap();
        let failure = Command::new(avocet_bin())
            .args(["run", "--release"])
            .arg(&source)
            .output()
            .unwrap();
        assert_eq!(failure.status.code(), Some(101), "{failure:?}");
        let stderr = String::from_utf8_lossy(&failure.stderr);
        assert!(
            stderr.contains("E3012: contract precondition failed"),
            "{failure:?}"
        );
        assert!(!stderr.contains("falling back to Cranelift"), "{failure:?}");
    }
    for path in [source, debug, release, ir] {
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn release_uses_llvm_for_runtime_calls_and_matches_debug_and_fallback_without_an_llvm_compiler() {
    let source = temp_file("avocet_llvm_missing", "avo");
    let exe_ext = if cfg!(windows) { "exe" } else { "bin" };
    let fallback = temp_file("avocet_llvm_fallback", exe_ext);
    fs::write(&source, RUNTIME_CALLS).unwrap();

    // ADR-0026: without `--allow-cranelift-fallback`, a missing LLVM compiler fails closed.
    let strict_missing_dest = temp_file("avocet_llvm_strict_missing", exe_ext);
    let strict_missing = Command::new(avocet_bin())
        .args(["build", "--release"])
        .arg(&source)
        .arg("-o")
        .arg(&strict_missing_dest)
        .env("AVOCET_LLVM_CLANG", source.with_extension("missing-llvm"))
        .output()
        .unwrap();
    assert_eq!(strict_missing.status.code(), Some(2), "{strict_missing:?}");
    assert!(
        !strict_missing_dest.exists(),
        "fail-closed build must not write an output binary"
    );
    let strict_stderr = String::from_utf8_lossy(&strict_missing.stderr);
    assert!(
        strict_stderr.contains("LLVM compiler unavailable")
            && strict_stderr.contains("AVOCET_LLVM_CLANG")
            && strict_stderr.contains("--allow-cranelift-fallback"),
        "{strict_missing:?}"
    );
    let strict_run_missing = Command::new(avocet_bin())
        .args(["run", "--release"])
        .arg(&source)
        .env("AVOCET_LLVM_CLANG", source.with_extension("missing-llvm"))
        .output()
        .unwrap();
    assert_eq!(
        strict_run_missing.status.code(),
        Some(2),
        "{strict_run_missing:?}"
    );
    assert!(
        String::from_utf8_lossy(&strict_run_missing.stderr).contains("--allow-cranelift-fallback"),
        "{strict_run_missing:?}"
    );

    let missing = Command::new(avocet_bin())
        .args(["build", "--release", "--allow-cranelift-fallback"])
        .arg(&source)
        .arg("-o")
        .arg(&fallback)
        .env("AVOCET_LLVM_CLANG", source.with_extension("missing-llvm"))
        .output()
        .unwrap();
    assert!(missing.status.success(), "{missing:?}");
    assert!(String::from_utf8_lossy(&missing.stderr).contains("LLVM compiler unavailable"));
    assert!(String::from_utf8_lossy(&missing.stdout).contains("Cranelift fallback"));
    let fallback_run = Command::new(avocet_bin())
        .args(["run", "--release", "--allow-cranelift-fallback"])
        .arg(&source)
        .env("AVOCET_LLVM_CLANG", source.with_extension("missing-llvm"))
        .output()
        .unwrap();
    assert!(fallback_run.status.success(), "{fallback_run:?}");
    assert_eq!(
        String::from_utf8(fallback_run.stdout)
            .unwrap()
            .replace("\r\n", "\n"),
        RUNTIME_CALLS_OUTPUT
    );
    let run = Command::new(&fallback).output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        String::from_utf8(run.stdout).unwrap().replace("\r\n", "\n"),
        RUNTIME_CALLS_OUTPUT
    );
    for path in [source, fallback] {
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn build_release_emits_verified_llvm_ir_and_runs_native_binary_with_contracts_and_fbip() {
    let src_path = temp_file("avocet_release_full", "avo");
    let exe_ext = if cfg!(windows) { "exe" } else { "bin" };
    let exe_path = temp_file("avocet_release_full_out", exe_ext);
    let ll_path = temp_file("avocet_release_full_ir", "ll");

    let code = r#"
pub struct Node {
    pub val: i64
    pub next: Node?
}

pub enum Status {
    OkVal(i64)
    Empty
}

pub fn increment_head(node: Node) -> Node {
    return Node { val: node.val + 1, next: node.next }
}

pub fn withdraw(balance: mut i64, amount: i64) -> i64
    requires amount > 0
    requires balance >= amount
    ensures balance == old(balance) - amount
    ensures result == balance
{
    balance -= amount
    return balance
}

pub fn sum_loop(n: i64) -> i64
    requires n >= 0
{
    let mut i = 0
    let mut total = 0
    while i < n {
        total += i
        i += 1
    }
    return total
}

pub fn main() {
    let mut bal = 1000
    let rem = withdraw(bal, 350)
    let n0 = Node { val: 41, next: none }
    let n1 = increment_head(n0)
    let st = Status.OkVal(n1.val)
    let extracted = match st {
        Status.OkVal(v) => v
        Status.Empty => 0
    }
    let loop_sum = sum_loop(10)
    println("rem={rem}, node={extracted}, sum={loop_sum}")
}
"#;
    fs::write(&src_path, code).unwrap();

    // 1. Strict Release includes the entry snapshot in withdraw's executable LLVM IR.
    let build = |fallback| {
        let mut command = Command::new(avocet_bin());
        command.args(["build", "--release", "--verbose"]);
        if fallback {
            command.arg("--allow-cranelift-fallback");
        }
        command
            .arg(&src_path)
            .arg("-o")
            .arg(&exe_path)
            .arg("--emit-llvm-ir")
            .arg(&ll_path)
            .output()
            .expect("failed to execute avocet build --release")
    };
    let strict_out = build(false);
    let fallback = std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
        && !strict_out.status.success()
        && String::from_utf8_lossy(&strict_out.stderr).contains("LLVM compiler unavailable");
    let build_out = if fallback { build(true) } else { strict_out };

    assert!(
        build_out.status.success(),
        "avocet build --release failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&build_out.stdout),
        String::from_utf8_lossy(&build_out.stderr)
    );
    let build_stdout = String::from_utf8_lossy(&build_out.stdout);
    assert!(
        build_stdout.contains("[release]") && build_stdout.contains("MLIR->LLVM: noalias="),
        "expected Release MLIR->LLVM summary in build output, got:\n{build_stdout}"
    );

    let ll = fs::read_to_string(&ll_path).expect("expected emitted .ll file");
    if !fallback {
        assert!(build_stdout.contains("llvm-fns=4/4"), "{build_stdout}");
        assert!(
            ll.contains("define internal i64 @avocet_native_withdraw("),
            "{ll}"
        );
        assert!(
            ll.contains("define internal ptr @avocet_native_increment_head(ptr %arg0)"),
            "{ll}"
        );
    }
    assert!(ll.contains("call void @llvm.assume(i1 "), "{ll}");

    // 2. Execute the standalone Release native binary and verify stdout!
    let run_out = Command::new(&exe_path)
        .output()
        .expect("failed to execute Release native binary");
    assert!(
        run_out.status.success(),
        "Release native binary exited with error:\nstderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let run_stdout = String::from_utf8_lossy(&run_out.stdout).replace("\r\n", "\n");
    assert_eq!(run_stdout.trim(), "rem=650, node=42, sum=45");

    // 3. Run the same Release build directly.
    let mut run_cli = Command::new(avocet_bin());
    run_cli.args(["run", "--release"]);
    if fallback {
        run_cli.arg("--allow-cranelift-fallback");
    }
    let run_cli = run_cli
        .arg(&src_path)
        .output()
        .expect("failed to execute avocet run --release");
    assert!(
        run_cli.status.success(),
        "avocet run --release failed:\nstderr={}",
        String::from_utf8_lossy(&run_cli.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run_cli.stdout)
            .replace("\r\n", "\n")
            .trim(),
        "rem=650, node=42, sum=45"
    );

    // 4. The analysis IR of a Debug build covers every function with MVS `noalias`.
    let debug_out = Command::new(avocet_bin())
        .args([
            "build",
            &src_path.to_string_lossy(),
            "-o",
            &exe_path.to_string_lossy(),
            "--emit-llvm-ir",
            &ll_path.to_string_lossy(),
        ])
        .output()
        .expect("failed to execute avocet build --emit-llvm-ir");
    assert!(debug_out.status.success(), "{debug_out:?}");
    let ll = fs::read_to_string(&ll_path).expect("expected emitted .ll file");
    assert!(ll.contains("define i64 @withdraw(ptr noalias %arg0.ptr, i64 %arg1)"));
    assert!(ll.contains("define ptr @increment_head(ptr noalias %arg0)"));
    assert!(ll.contains("call void @llvm.assume(i1 "));

    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&exe_path);
    let _ = fs::remove_file(&ll_path);
}

/// The MLIR analysis only informs: `--verbose` runs it, and an ordinary build has the same
/// backend, exit code and artifact without it.
#[test]
fn mlir_analysis_runs_only_on_request() {
    let dir = temp_file("avocet_mlir_analysis", "dir");
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("app.avo");
    fs::write(
        &src,
        "fn half(xs: [i64], i: i64) -> i64 {\n    return xs[i] / 2\n}\n\n\
         fn main() {\n    println(\"{half([4, 6], 1)}\")\n}\n",
    )
    .unwrap();
    let build = |args: &[&str], out: &str| {
        let out = dir.join(out);
        let output = Command::new(avocet_bin())
            .args(["build", "--release", "--allow-cranelift-fallback"])
            .args(args)
            .arg(&src)
            .arg("-o")
            .arg(&out)
            .output()
            .expect("run avocet build --release");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{args:?}:\n{stdout}\n{stderr}");
        (stdout, stderr, fs::read(out).unwrap())
    };

    // Debug information names the output, so both builds write the same path. An object file is
    // a Cranelift build; an executable is an LLVM build where clang exists.
    for (kind, ext) in [(&[][..], "exe"), (&["--emit-obj"][..], "obj")] {
        let (stdout, stderr, plain) = build(kind, &format!("app.{ext}"));
        assert!(!stdout.contains("MLIR->LLVM:"), "{stdout}");
        assert!(!stderr.contains("MLIR analysis"), "{stderr}");
        let backend = |out: &str| out.contains("backend:");

        let args = [kind, &["--verbose"]].concat();
        let (stdout_verbose, stderr, verbose) = build(&args, &format!("app.{ext}"));
        assert!(
            stdout_verbose.contains("MLIR->LLVM:") && stdout_verbose.contains("bce="),
            "{stdout_verbose}"
        );
        assert!(stderr.contains("MLIR analysis"), "{stderr}");
        assert_eq!(backend(&stdout), backend(&stdout_verbose));
        if ext == "obj" {
            assert!(plain == verbose, "--verbose changed the object");
        }
    }

    // The analysis IR of a build that Cranelift compiles needs the analysis, not its summary.
    let ll = dir.join("app.ll");
    let ll_arg = ll.to_string_lossy();
    let (stdout, _, _) = build(&["--emit-obj", "--emit-llvm-ir", &ll_arg], "app.obj");
    assert!(!stdout.contains("MLIR->LLVM:"), "{stdout}");
    assert!(
        fs::read_to_string(&ll)
            .unwrap()
            .contains("define i64 @half(")
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn emit_mlir_cli_outputs_verified_llvm_ir_with_noalias_and_zero_bounds_traps() {
    let sample = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .unwrap()
        .join("tests")
        .join("ui")
        .join("pass")
        .join("mlir_contract_loop_bce.avo");

    let out = Command::new(avocet_bin())
        .args([
            "emit-mlir",
            &sample.to_string_lossy(),
            "--emit-llvm",
            "--verify",
        ])
        .output()
        .expect("failed to execute avocet emit-mlir --emit-llvm");
    assert!(
        out.status.success(),
        "avocet emit-mlir --emit-llvm failed:\nstderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(
        "define double @dot_product(ptr noalias readonly %arg0, ptr noalias readonly %arg1)"
    ));
    assert!(stdout.contains(
        "define ptr @scale_add(ptr noalias readonly %arg0, ptr noalias readonly %arg1, float %arg2)"
    ));
    assert!(stdout.contains("call void @llvm.assume(i1 "));
    assert!(!stdout.contains("avocet_trap_list_bounds(i64"));
}

#[test]
fn native_string_constants_can_be_concatenated() {
    let source = temp_file("avocet_string_const", "avo");
    fs::write(
        &source,
        r#"
const prefix: str = "한"
const text: str = prefix + "글"

pub fn main() {
    println(text)
}

test "constant concatenation and shadowing" {
    let println = |x: i64| x + 1
    assert println(41) == 42
    assert text == "한글"
}
"#,
    )
    .unwrap();
    let tests = Command::new(avocet_bin())
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(tests.status.success(), "{tests:?}");
    let run = Command::new(avocet_bin())
        .arg("run")
        .arg(&source)
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(run.stdout, "한글\n".as_bytes());
    fs::remove_file(source).unwrap();
}
