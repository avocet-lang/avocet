//! Runs one program on every execution path and compares the output.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[allow(dead_code)]
pub(crate) fn text(output: &Output) -> (bool, String) {
    let text = [&output.stdout[..], &output.stderr[..]].concat();
    (
        output.status.success(),
        String::from_utf8_lossy(&text).replace("\r\n", "\n"),
    )
}

#[allow(dead_code)]
pub(crate) fn avocet(args: &[&str], file: &Path) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(args)
        .arg(file)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap();
    text(&output)
}

#[allow(dead_code)]
pub(crate) fn case(name: &str, source: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "avocet_{}_{name}_{}",
        env!("CARGO_CRATE_NAME"),
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("case.avo");
    fs::write(&file, source).unwrap();
    (dir, file)
}

/// Runs `source` with the JIT, as a Debug and a Release program and, if `wasm`, in Wasmtime.
/// Each has to print `expected`, and to succeed unless `trap` is part of its error output.
#[allow(dead_code)]
pub(crate) fn check(name: &str, source: &str, expected: &str, trap: Option<&str>, wasm: bool) {
    let (dir, file) = case(name, source);
    let program = dir.join("case.exe");
    let module = dir.join("case.wasm");
    let build = |args: &[&str], out: &Path| {
        let args = [args, &["-o", out.to_str().unwrap()]].concat();
        let (ok, text) = avocet(&args, &file);
        assert!(ok, "{name} {args:?}: {text}");
    };
    let judge = |backend: &str, (ok, text): (bool, String)| {
        assert_eq!(ok, trap.is_none(), "{name} {backend}: {text}");
        assert!(text.starts_with(expected), "{name} {backend}: {text}");
        let rest = &text[expected.len()..];
        assert!(
            rest.contains(trap.unwrap_or("")) && (trap.is_some() || rest.is_empty()),
            "{name} {backend}: {text}"
        );
    };
    judge("jit", avocet(&["run"], &file));
    build(&["build"], &program);
    let output = Command::new(&program)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap();
    judge("debug", text(&output));
    let release = avocet(&["run", "--release"], &file);
    if !release.1.contains("LLVM compiler unavailable")
        || std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_some()
    {
        judge("release", release);
    }
    if wasm {
        build(&["build", "--target=wasm32-wasip2"], &module);
        let available = Command::new("wasmtime")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success());
        assert!(
            available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
            "Wasmtime CLI is required"
        );
        if available {
            // A program that calls the system is a component next to its module.
            let component = dir.join("case.component.wasm");
            let output = Command::new("wasmtime")
                .args(["run", "-C", "cache=n"])
                .arg(if component.exists() {
                    &component
                } else {
                    &module
                })
                .output()
                .unwrap();
            // Wasmtime reports a trap in its own words.
            let (ok, text) = text(&output);
            assert_eq!(ok, trap.is_none(), "{name} wasm: {text}");
            assert!(text.starts_with(expected), "{name} wasm: {text}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
