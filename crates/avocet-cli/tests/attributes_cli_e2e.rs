//! RFC-0020 language attributes through the CLI: `avocet check` keeps API status warnings
//! non-fatal, and `avocet doc` publishes the status in HTML and `llms.txt`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn cli() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
    command.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    command
}

fn temp_dir(label: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "avocet-attributes-{label}-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

const SAMPLE: &str = r#"/// Computes the area in old units.
@deprecated(since: "1.2.0", replacement: "area", note: "Units changed.")
pub fn old_area(w: i64) -> i64 {
    return w * w
}

@inline
pub fn area(w: i64) -> i64 {
    return w * w
}

@experimental
pub struct Draft {
    pub x: i64
}

pub trait Reader {
    /// Reads one value.
    @deprecated(note: "Use read_all.")
    fn read(self) -> i64
}

@experimental(since: "0.3.0")
pub extern fn external(path: str) -> i64

fn main() {
    print("{old_area(2) + area(3)}")
}
"#;

#[test]
fn check_reports_api_status_warnings_without_failing() {
    let root = temp_dir("check");
    let source = root.join("sample.avo");
    fs::write(&source, SAMPLE).unwrap();
    let output = cli()
        .args(["check", "--error-format=ai-json"])
        .arg(&source)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout.matches("\"W4025\"").count(), 1, "{stdout}");
    assert!(!stdout.contains("\"E4"), "{stdout}");
    fs::remove_dir_all(root).ok();
}

#[test]
fn doc_renders_api_status() {
    let root = temp_dir("doc");
    let source = root.join("sample.avo");
    fs::write(&source, SAMPLE).unwrap();
    let output_dir = root.join("api");
    let result = cli()
        .arg("doc")
        .arg(&source)
        .arg("--output")
        .arg(&output_dir)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    let page = fs::read_to_string(output_dir.join("sample.html")).unwrap();
    let llms = fs::read_to_string(output_dir.join("llms.txt")).unwrap();
    for expected in [
        "<strong>Deprecated</strong> since 1.2.0. Units changed. Use `area` instead.",
        "<strong>Experimental</strong></p>",
        "<strong>Deprecated</strong> Use read_all.",
        "<strong>Experimental</strong> since 0.3.0.",
        "Computes the area in old units.",
        "Reads one value.",
    ] {
        assert!(page.contains(expected), "missing {expected:?} in:\n{page}");
    }
    for expected in [
        "\nDeprecated since 1.2.0. Units changed. Use `area` instead.\n",
        "  Deprecated Use read_all.\n",
        "\nExperimental since 0.3.0.\n",
        "\nExperimental\n",
    ] {
        assert!(llms.contains(expected), "missing {expected:?} in:\n{llms}");
    }
    assert!(
        !page.contains("sample.area</h2><pre><code>pub fn area(w: i64) -&gt; i64</code></pre><p class=\"api-status\""),
        "@inline is not an API status:\n{page}"
    );
    fs::remove_dir_all(root).ok();
}

/// `@inline` and an un-hinted copy of the same program print the same thing on every native
/// path. The helpers end in `if ... { return a } else { return b }`, the shape whose inlined
/// `return`s used to return from the caller.
const INLINE_PROGRAM: &str = r#"@inline
fn scale(x: i64, k: i64) -> i64 {
    return x * k + 1
}

@inline
fn label(n: i64) -> str {
    if n > 10 {
        return "big"
    } else if n > 5 {
        return "mid"
    } else {
        return "small"
    }
}

@inline
fn sign(n: i64) -> i64 {
    if n < 0 {
        return -1
    }
    return 1
}

struct Point {
    x: i64
    y: i64
}

impl Point {
    @inline
    fn sum(self) -> i64 {
        return self.x + self.y
    }
}

fn main() {
    let a = scale(3, 4)
    let p = Point { x: a, y: scale(a, 2) }
    let mut total = 0
    let mut i = 0
    while i < 5 {
        total += scale(i, 3) * sign(i - 2)
        print(label(i * 4))
        i += 1
    }
    print("{a} {p.sum()} {total} {label(a)} {label(1)} {sign(-3)}")
}

test "hinted helpers" {
    assert scale(2, 5) == 11
    assert label(20) == "big"
    assert label(7) == "mid"
    assert sign(-1) == -1
}
"#;

/// Builds `source` for `wasm32-wasip2` and, when Wasmtime is installed, runs the component.
/// `AVOCET_REQUIRE_WASMTIME` turns a missing Wasmtime into a failure.
fn assert_wasm_output(root: &Path, name: &str, source: &Path) {
    let wasm = root.join(format!("{name}.wasm"));
    let build = cli()
        .args(["build", "--target", "wasm32-wasip2", "-o"])
        .arg(&wasm)
        .arg(source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{name} wasm build: {build:?}");
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required"
    );
    if !available {
        return;
    }
    let run = Command::new("wasmtime")
        .args([
            "run",
            "-C",
            "cache=n",
            "--invoke",
            "wasi:cli/run.run@0.2.3()",
        ])
        .arg(root.join(format!("{name}.component.wasm")))
        .output()
        .unwrap();
    assert!(run.status.success(), "{name} wasm run: {run:?}");
    // `--invoke` prints the `run` result (`ok`) after the program output.
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
        format!("{INLINE_EXPECTED}ok\n"),
        "{name} wasm"
    );
}

const INLINE_EXPECTED: &str = "smallsmallmidbigbig13 40 25 big small -1";

#[test]
fn inline_attribute_keeps_native_output() {
    let root = temp_dir("inline");
    let plain_text: String = INLINE_PROGRAM
        .lines()
        .filter(|line| line.trim() != "@inline")
        .map(|line| format!("{line}\n"))
        .collect();
    for (name, text) in [
        ("hinted", INLINE_PROGRAM.to_string()),
        ("plain", plain_text),
    ] {
        let source = root.join(format!("{name}.avo"));
        fs::write(&source, text).unwrap();
        let run = cli().arg("run").arg(&source).output().unwrap();
        assert!(run.status.success(), "{name} run: {run:?}");
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
            INLINE_EXPECTED,
            "{name} run"
        );
        let test = cli().arg("test").arg(&source).output().unwrap();
        assert!(test.status.success(), "{name} test: {test:?}");
        for flags in [&[][..], &["--release"][..]] {
            let executable =
                root.join(format!("{name}{}", if cfg!(windows) { ".exe" } else { "" }));
            let build = cli()
                .arg("build")
                .args(flags)
                .arg("-o")
                .arg(&executable)
                .arg(&source)
                .output()
                .unwrap();
            assert!(build.status.success(), "{name} build {flags:?}: {build:?}");
            if String::from_utf8_lossy(&build.stderr).contains("falling back to Cranelift") {
                assert!(
                    std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
                    "{name}: LLVM Release is required: {build:?}"
                );
            }
            let output = Command::new(&executable).output().unwrap();
            assert_eq!(
                String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
                INLINE_EXPECTED,
                "{name} build {flags:?}"
            );
        }
        assert_wasm_output(&root, name, &source);
    }
    fs::remove_dir_all(root).ok();
}
