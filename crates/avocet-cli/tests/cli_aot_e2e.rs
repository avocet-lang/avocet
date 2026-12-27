use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static CLI_SEQ: AtomicU64 = AtomicU64::new(1);

fn avocet_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_avocet"))
}

fn write_temp_avo(prefix: &str, content: &str) -> PathBuf {
    let seq = CLI_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let path = std::env::temp_dir().join(format!("{prefix}_{pid}_{seq}.avo"));
    fs::write(&path, content).expect("write temp .avo");
    path
}

#[test]
fn cli_build_and_run_produce_working_standalone_native_binary() {
    let avo = write_temp_avo(
        "avocet_cli_aot",
        r#"
pub fn fib(n: i64) -> i64 {
    if n <= 1 {
        return n
    }
    return fib(n - 1) + fib(n - 2)
}

pub fn main() {
    let v = fib(10)
    println("fib10={v}")
}
"#,
    );

    let seq = CLI_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let obj_ext = if cfg!(windows) { "obj" } else { "o" };
    let exe_ext = if cfg!(windows) { ".exe" } else { "" };
    let obj_out = std::env::temp_dir().join(format!("avocet_cli_out_{pid}_{seq}.{obj_ext}"));
    let exe_out = std::env::temp_dir().join(format!("avocet_cli_out_{pid}_{seq}{exe_ext}"));

    // 1. `avocet build --emit-obj`
    let build_obj = Command::new(avocet_bin())
        .args([
            "build",
            avo.to_str().unwrap(),
            "--emit-obj",
            "-o",
            obj_out.to_str().unwrap(),
        ])
        .output()
        .expect("run avocet build --emit-obj");
    assert!(
        build_obj.status.success(),
        "avocet build --emit-obj failed:\nstderr: {}",
        String::from_utf8_lossy(&build_obj.stderr)
    );
    assert!(obj_out.exists() && fs::metadata(&obj_out).unwrap().len() > 128);
    let _ = fs::remove_file(&obj_out);

    // 2. `avocet build -o <exe>` -> execute standalone binary directly
    let build_exe = Command::new(avocet_bin())
        .args([
            "build",
            avo.to_str().unwrap(),
            "-o",
            exe_out.to_str().unwrap(),
        ])
        .output()
        .expect("run avocet build");
    assert!(
        build_exe.status.success(),
        "avocet build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build_exe.stdout),
        String::from_utf8_lossy(&build_exe.stderr)
    );
    assert!(exe_out.exists());

    let run_standalone = Command::new(&exe_out)
        .output()
        .expect("execute standalone binary");
    let _ = fs::remove_file(&exe_out);
    assert!(run_standalone.status.success());
    assert_eq!(
        String::from_utf8_lossy(&run_standalone.stdout).replace("\r\n", "\n"),
        "fib10=55\n"
    );

    // 3. `avocet run <file>` builds & runs directly
    let run_cli = Command::new(avocet_bin())
        .args(["run", avo.to_str().unwrap()])
        .output()
        .expect("run avocet run");
    let _ = fs::remove_file(&avo);
    assert!(
        run_cli.status.success(),
        "avocet run failed:\nstderr: {}",
        String::from_utf8_lossy(&run_cli.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run_cli.stdout).replace("\r\n", "\n"),
        "fib10=55\n"
    );
}

#[test]
fn cli_build_emits_ai_json_on_static_error() {
    let broken = write_temp_avo(
        "avocet_cli_err",
        r#"
pub fn main() {
    let x: i64 = "not_an_int"
}
"#,
    );

    let out = Command::new(avocet_bin())
        .args([
            "build",
            broken.to_str().unwrap(),
            "--error-format",
            "ai-json",
        ])
        .output()
        .expect("run avocet build on broken file");
    let _ = fs::remove_file(&broken);

    assert_eq!(out.status.code(), Some(1));
    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("valid AI-JSON stdout");
    assert_eq!(json["schema_version"], "1.0");
    assert_eq!(json["status"], "error");
    assert_eq!(json["diagnostics"][0]["code"], "E4001");
}

#[test]
fn cli_run_verbose_prints_exit_code_on_stderr() {
    let ok_avo = write_temp_avo(
        "avocet_cli_verbose_ok",
        "pub fn main() {\n    println(\"ok\")\n}\n",
    );
    let ok_out = Command::new(avocet_bin())
        .args(["run", "--verbose", ok_avo.to_str().unwrap()])
        .output()
        .expect("run avocet run --verbose (0)");
    let _ = fs::remove_file(&ok_avo);
    assert!(ok_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&ok_out.stdout).replace("\r\n", "\n"),
        "ok\n"
    );
    let ok_stderr = String::from_utf8_lossy(&ok_out.stderr);
    assert!(
        ok_stderr.lines().any(|line| line.trim() == "exit code: 0"),
        "expected `exit code: 0` on stderr:\n{ok_stderr}"
    );

    let nz_avo = write_temp_avo(
        "avocet_cli_verbose_nz",
        "pub fn main() -> i64 {\n    return 7\n}\n",
    );
    let nz_out = Command::new(avocet_bin())
        .args(["run", "--verbose", nz_avo.to_str().unwrap()])
        .output()
        .expect("run avocet run --verbose (7)");
    let _ = fs::remove_file(&nz_avo);
    assert_eq!(nz_out.status.code(), Some(7));
    let nz_stderr = String::from_utf8_lossy(&nz_out.stderr);
    assert!(
        nz_stderr.lines().any(|line| line.trim() == "exit code: 7"),
        "expected `exit code: 7` on stderr:\n{nz_stderr}"
    );
}

#[cfg(windows)]
#[test]
fn cli_run_reports_windows_ntstatus_and_native_note() {
    let seq = CLI_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("avocet_ntstatus_{}_{seq}", std::process::id()));
    fs::create_dir_all(root.join("src")).expect("create src dir");
    fs::create_dir_all(root.join("native")).expect("create native dir");
    fs::write(
        root.join("Avocet.toml"),
        r#"[package]
name = "ntstatus-demo"
version = "0.1.0"

[native.windows]
lib-dirs = ["native"]
libs = ["kernel32"]
"#,
    )
    .expect("write manifest");
    fs::write(
        root.join("src/main.avo"),
        "pub fn main() -> i64 {\n    return -1073741515\n}\n",
    )
    .expect("write main.avo");

    let manifest = root.join("Avocet.toml");
    // Check both cold run and cached run reuse path.
    for pass in ["cold", "cached"] {
        let out = Command::new(avocet_bin())
            .args(["run", "--manifest-path", manifest.to_str().unwrap()])
            .output()
            .expect("run avocet run");
        assert_eq!(out.status.code(), Some(1), "{pass}: expected exit code 1");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("0xC0000135") && stderr.contains("STATUS_DLL_NOT_FOUND"),
            "{pass}: expected NTSTATUS diagnostic on stderr, got:\n{stderr}"
        );
        assert!(
            stderr.contains("note: native libraries:") && stderr.contains("kernel32"),
            "{pass}: expected native_failure_note() on stderr, got:\n{stderr}"
        );
    }

    // Normal negative exit code (-1 == 0xFFFFFFFF) must not be treated as NTSTATUS crash.
    let neg_avo = write_temp_avo(
        "avocet_cli_neg_exit",
        "pub fn main() -> i64 {\n    return -1\n}\n",
    );
    let neg_out = Command::new(avocet_bin())
        .args(["run", neg_avo.to_str().unwrap()])
        .output()
        .expect("run avocet run with -1 exit");
    let _ = fs::remove_file(&neg_avo);
    let _ = fs::remove_dir_all(&root);
    assert_eq!(neg_out.status.code(), Some(1));
    let neg_stderr = String::from_utf8_lossy(&neg_out.stderr);
    assert!(
        !neg_stderr.contains("NTSTATUS"),
        "exit code -1 must not emit NTSTATUS error:\n{neg_stderr}"
    );
}
