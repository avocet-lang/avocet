//! RFC-0020 language attributes through the CLI: `avocet check` keeps API status warnings
//! non-fatal, and `avocet doc` publishes the status in HTML and `llms.txt`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_TEMP_DIR: AtomicU64 = AtomicU64::new(0);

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
    let seq = NEXT_TEMP_DIR.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "avocet-attributes-{label}-{}-{nonce}-{seq}",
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

#[test]
fn workspace_check_reports_dependency_api_status_warnings() {
    let root = temp_dir("dependency-status");
    fs::create_dir_all(root.join("api/src")).unwrap();
    fs::write(
        root.join("api/Avocet.toml"),
        "[package]\nname = \"api\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        root.join("api/src/lib.avo"),
        "@deprecated(since: \"0.1.0\")\npub fn legacy() -> i64 { return 1 }\n@experimental\npub struct Draft { pub value: i64 }\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("app/src")).unwrap();
    fs::write(
        root.join("app/Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\napi = { path = \"../api\" }\n",
    )
    .unwrap();
    fs::write(
        root.join("app/src/main.avo"),
        "use api\nfn main() { let d = api.Draft { value: api.legacy() }\n    print(\"{d.value}\")\n}\n",
    )
    .unwrap();
    let result = cli()
        .arg("check")
        .arg("--error-format=ai-json")
        .arg("--manifest-path")
        .arg(root.join("app/Avocet.toml"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(stdout.matches("\"W4025\"").count(), 1, "{stdout}");
    assert_eq!(stdout.matches("\"W4026\"").count(), 1, "{stdout}");
    assert!(stdout.contains("api/src/lib.avo"), "{stdout}");
    fs::remove_dir_all(root).ok();
}

const STATUS_LIB: &str = "@deprecated(since: \"0.1.0\")\npub fn legacy() -> i64 { return 1 }\n@experimental\npub struct Draft { pub value: i64 }\n";
const STATUS_TEST: &str = "test \"plain\" {\n    assert 1 + 1 == 2\n}\n";

/// A program using one deprecated function and one experimental type: as one file, or as an
/// `app` package depending on an `api` package. Returns the arguments that select it.
fn status_fixture(root: &Path, workspace: bool) -> Vec<String> {
    if !workspace {
        let source = root.join("main.avo");
        let main = "fn main() { let d = Draft { value: legacy() }\n    print(\"{d.value}\")\n}\n";
        fs::write(&source, format!("{STATUS_LIB}{main}{STATUS_TEST}")).unwrap();
        return vec![source.display().to_string()];
    }
    fs::create_dir_all(root.join("api/src")).unwrap();
    fs::write(
        root.join("api/Avocet.toml"),
        "[package]\nname = \"api\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(root.join("api/src/lib.avo"), STATUS_LIB).unwrap();
    fs::create_dir_all(root.join("app/src")).unwrap();
    fs::write(
        root.join("app/Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\napi = { path = \"../api\" }\n",
    )
    .unwrap();
    let main = "use api\nfn main() { let d = api.Draft { value: api.legacy() }\n    print(\"{d.value}\")\n}\n";
    fs::write(
        root.join("app/src/main.avo"),
        format!("{main}{STATUS_TEST}"),
    )
    .unwrap();
    vec![
        "--manifest-path".into(),
        root.join("app/Avocet.toml").display().to_string(),
    ]
}

/// Where a command puts its compiler report: standard output, except for a `run` that
/// starts the program, whose standard output is the program's own.
fn report_stream<'a>(args: &[&str], output: &'a std::process::Output) -> std::borrow::Cow<'a, str> {
    if args[0] == "run" {
        String::from_utf8_lossy(&output.stderr)
    } else {
        String::from_utf8_lossy(&output.stdout)
    }
}

/// The AI-JSON report of a successful command: all of standard output, or for `run` the
/// first line of standard error.
fn json_report(args: &[&str], output: &std::process::Output) -> serde_json::Value {
    let stream = report_stream(args, output);
    let text = if args[0] == "run" {
        stream.lines().next().unwrap_or_default().to_string()
    } else {
        stream.into_owned()
    };
    serde_json::from_str(&text).unwrap_or_else(|err| panic!("{err}: {text}"))
}

/// The codes of a report's diagnostics, sorted (a report orders them by source position).
fn report_codes(report: &serde_json::Value) -> Vec<String> {
    let mut codes: Vec<String> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["code"].as_str().unwrap().to_string())
        .collect();
    codes.sort();
    codes
}

/// RFC-0020 warnings through every command, as one file and as a workspace, in both formats:
/// each warning is reported exactly once, a warnings-only result keeps `status: ok` and exit 0,
/// `build` and `run` report warnings like `check`, and `run` keeps the program's standard
/// output free of compiler output. `--dump-mir` keeps its documented contract.
fn assert_api_status_warnings_once(workspace: bool, cases: &[(&str, &[&str])]) {
    for (label, args) in cases {
        let root = temp_dir(&format!("once-{label}-{workspace}"));
        let target = status_fixture(&root, workspace);
        let mut command = cli();
        command.args(*args).args(&target);
        if args[0] == "build" && !workspace {
            command.arg("-o").arg(root.join("main-bin"));
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let context = format!(
            "{label} (workspace: {workspace})\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.status.code(), Some(0), "{context}");
        if args.contains(&"--error-format=ai-json") {
            let report = json_report(args, &output);
            assert_eq!(report["status"], "ok", "{context}");
            assert_eq!(report["summary"]["warnings"], 2, "{context}");
            assert_eq!(report_codes(&report), ["W4025", "W4026"], "{context}");
            assert_eq!(
                report.get("schema_version").and_then(|v| v.as_str()),
                Some("1.0")
            );
        } else {
            let stream = report_stream(args, &output);
            for code in ["W4025", "W4026"] {
                let needle = format!("warning[{code}]");
                assert_eq!(stream.matches(&needle).count(), 1, "{code}: {context}");
            }
        }
        match *label {
            // The documented `--dump-mir` contract: any diagnostic, even a warning,
            // replaces the MIR with the report.
            "dump-mir" => assert!(!stdout.contains("=== module"), "{context}"),
            "build" => assert!(stdout.contains("Built [debug]"), "{context}"),
            "run" | "run-json" => assert_eq!(stdout, "1", "{context}"),
            _ => {}
        }
        fs::remove_dir_all(root).ok();
    }
}

const CHECK_AND_TEST_CASES: &[(&str, &[&str])] = &[
    ("check", &["check"]),
    ("check-json", &["check", "--error-format=ai-json"]),
    ("dump-mir", &["check", "--dump-mir"]),
    ("test", &["test"]),
    ("test-json", &["test", "--error-format=ai-json"]),
];

const BUILD_CASES: &[(&str, &[&str])] = &[
    ("build", &["build"]),
    ("build-json", &["build", "--error-format=ai-json"]),
];

const RUN_CASES: &[(&str, &[&str])] = &[
    ("run", &["run"]),
    ("run-json", &["run", "--error-format=ai-json"]),
];

#[test]
fn api_status_warnings_once_in_single_file_check_and_test() {
    assert_api_status_warnings_once(false, CHECK_AND_TEST_CASES);
}

#[test]
fn api_status_warnings_once_in_workspace_check_and_test() {
    assert_api_status_warnings_once(true, CHECK_AND_TEST_CASES);
}

#[test]
fn api_status_warnings_once_in_single_file_build() {
    assert_api_status_warnings_once(false, BUILD_CASES);
}

#[test]
fn api_status_warnings_once_in_workspace_build() {
    assert_api_status_warnings_once(true, BUILD_CASES);
}

#[test]
fn api_status_warnings_once_in_single_file_run() {
    assert_api_status_warnings_once(false, RUN_CASES);
}

#[test]
fn api_status_warnings_once_in_workspace_run() {
    assert_api_status_warnings_once(true, RUN_CASES);
}

/// A workspace build cache hit reports the warnings of the build that wrote it, without
/// running the frontend, for `build` and `run` in both formats; a status-only edit misses the
/// cache and reports the new warnings.
fn assert_build_cache_replays_warnings(label: &str, args: &[&str]) {
    let root = temp_dir(&format!("cache-{label}"));
    let target = status_fixture(&root, true);
    let invoke = || {
        let output = cli()
            .args(args)
            .arg("--verbose")
            .args(&target)
            .output()
            .unwrap();
        let context = format!(
            "{label}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.status.code(), Some(0), "{context}");
        (output, context)
    };
    // The compiler report without the `--verbose` stage times, which differ per build.
    let report = |output: &std::process::Output| -> String {
        if args.contains(&"--error-format=ai-json") {
            return json_report(args, output).to_string();
        }
        let stream = report_stream(args, output);
        let lines: Vec<&str> = stream
            .lines()
            .skip_while(|line| !line.starts_with("warning["))
            .collect();
        let end = lines
            .iter()
            .position(|line| line.starts_with("summary:"))
            .map_or(0, |at| at + 1);
        lines[..end].join("\n")
    };
    let (clean, clean_context) = invoke();
    assert!(
        String::from_utf8_lossy(&clean.stderr).contains("frontend"),
        "{clean_context}"
    );
    let (cached, cached_context) = invoke();
    let cached_err = String::from_utf8_lossy(&cached.stderr);
    assert!(
        !cached_err.contains("frontend"),
        "a hit runs no frontend: {cached_context}"
    );
    assert!(cached_err.contains("build cache"), "{cached_context}");
    assert!(!report(&clean).is_empty(), "{clean_context}");
    assert_eq!(report(&clean), report(&cached), "{cached_context}");
    if args[0] == "run" {
        assert_eq!(
            String::from_utf8_lossy(&cached.stdout),
            "1",
            "{cached_context}"
        );
    }

    // Only the status changes: the cache misses and the new warning replaces the old one.
    let lib = root.join("api/src/lib.avo");
    let edited = STATUS_LIB.replace("@deprecated(since: \"0.1.0\")", "@experimental");
    fs::write(&lib, edited).unwrap();
    let (changed, changed_context) = invoke();
    assert!(
        String::from_utf8_lossy(&changed.stderr).contains("frontend"),
        "{changed_context}"
    );
    let changed_report = report(&changed);
    assert!(!changed_report.contains("W4025"), "{changed_context}");
    assert!(changed_report.contains("W4026"), "{changed_context}");
    let (recached, recached_context) = invoke();
    assert_eq!(report(&changed), report(&recached), "{recached_context}");
    fs::remove_dir_all(root).ok();
}

#[test]
fn build_cache_hits_replay_warnings_for_build() {
    assert_build_cache_replays_warnings("build", &["build"]);
}

#[test]
fn build_cache_hits_replay_warnings_for_build_json() {
    assert_build_cache_replays_warnings("build-json", &["build", "--error-format=ai-json"]);
}

#[test]
fn build_cache_hits_replay_warnings_for_run() {
    assert_build_cache_replays_warnings("run", &["run"]);
}

#[test]
fn build_cache_hits_replay_warnings_for_run_json() {
    assert_build_cache_replays_warnings("run-json", &["run", "--error-format=ai-json"]);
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

fn inline_program_variants() -> [(&'static str, String); 2] {
    let plain_text: String = INLINE_PROGRAM
        .lines()
        .filter(|line| line.trim() != "@inline")
        .map(|line| format!("{line}\n"))
        .collect();
    [
        ("hinted", INLINE_PROGRAM.to_string()),
        ("plain", plain_text),
    ]
}

fn assert_inline_build_output(label: &str, flags: &[&str]) {
    let root = temp_dir(&format!("inline-{label}"));
    for (name, text) in inline_program_variants() {
        let source = root.join(format!("{name}.avo"));
        fs::write(&source, text).unwrap();
        let executable = root.join(format!("{name}{}", if cfg!(windows) { ".exe" } else { "" }));
        let build = cli()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&executable)
            .arg(&source)
            .output()
            .unwrap();
        assert!(build.status.success(), "{name} build {flags:?}: {build:?}");
        if !flags.is_empty() {
            // A full or partial Cranelift fallback is not an LLVM result.
            let stdout = String::from_utf8_lossy(&build.stdout);
            let stderr = String::from_utf8_lossy(&build.stderr);
            let all_llvm = stdout
                .split("llvm-fns=")
                .nth(1)
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|count| count.split_once('/'))
                .is_some_and(|(done, all)| done == all)
                && !stderr.contains("to Cranelift");
            assert!(
                all_llvm || std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
                "{name}: LLVM Release is required for every function: {build:?}"
            );
        }
        let output = Command::new(&executable).output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
            INLINE_EXPECTED,
            "{name} build {flags:?}"
        );
    }
    fs::remove_dir_all(root).ok();
}

#[test]
fn inline_attribute_keeps_run_and_test_output() {
    let root = temp_dir("inline-run-test");
    for (name, text) in inline_program_variants() {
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
    }
    fs::remove_dir_all(root).ok();
}

#[test]
fn inline_attribute_keeps_debug_build_output() {
    assert_inline_build_output("debug", &[]);
}

#[test]
fn inline_attribute_keeps_release_build_output() {
    assert_inline_build_output("release", &["--release"]);
}

#[test]
fn inline_attribute_keeps_wasm_output() {
    let root = temp_dir("inline-wasm");
    for (name, text) in inline_program_variants() {
        let source = root.join(format!("{name}.avo"));
        fs::write(&source, text).unwrap();
        assert_wasm_output(&root, name, &source);
    }
    fs::remove_dir_all(root).ok();
}

/// RFC-0020 "증분 컴파일과 캐시" through the LLVM Release object cache of a workspace, keyed by
/// each module's LLVM IR: a status-only edit of `api` reuses both modules' objects and reports
/// the new warning (no stale diagnostic); adding `@inline` to a function the LLVM heuristics do
/// not already mark changes `api`'s IR (`inlinehint`), so only `api` is compiled again.
/// Without LLVM the build falls back to Cranelift and the cache is not used: the test then
/// requires `AVOCET_TEST_REQUIRE_LLVM` to be unset.
fn setup_release_cache_workspace(label: &str) -> PathBuf {
    let root = temp_dir(label);
    fs::create_dir_all(root.join("api/src")).unwrap();
    fs::write(
        root.join("api/Avocet.toml"),
        "[package]\nname = \"api\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("app/src")).unwrap();
    fs::write(
        root.join("app/Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\napi = { path = \"../api\" }\n",
    )
    .unwrap();
    fs::write(
        root.join("app/src/main.avo"),
        "use api\nfn main() { print(\"{api.pick([1, 2, 3], 1)}\") }\n",
    )
    .unwrap();
    root
}

fn build_release_cache_workspace(root: &Path, attrs: &str) -> (Option<String>, String, String) {
    let lib = format!(
        "fn twice(x: i64) -> i64 {{\n    return x * 2\n}}\n\n{attrs}\npub fn pick(xs: [i64], i: i64) -> i64 {{\n    return twice(xs[i])\n}}\n"
    );
    fs::write(root.join("api/src/lib.avo"), lib).unwrap();
    let output = cli()
        .args(["build", "--release", "--manifest-path"])
        .arg(root.join("app/Avocet.toml"))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(output.status.success(), "{stdout}\n{stderr}");
    let cache = stdout
        .split("llvm-cache=")
        .nth(1)
        .and_then(|rest| rest.split(',').next())
        .map(str::to_string);
    (cache, stdout, stderr)
}

#[test]
fn release_object_cache_reuses_objects_after_status_edit() {
    let root = setup_release_cache_workspace("llvm-cache-status");
    let (first, stdout, stderr) = build_release_cache_workspace(&root, "@deprecated(note: \"aa\")");
    let Some(first) = first else {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
            "LLVM Release is required:\n{stdout}\n{stderr}"
        );
        fs::remove_dir_all(root).ok();
        return;
    };
    assert_eq!(first, "0/2", "{stdout}");
    assert!(stdout.contains("'pick' is deprecated. aa."), "{stdout}");

    let (status, stdout, _) = build_release_cache_workspace(&root, "@deprecated(note: \"bb\")");
    assert_eq!(status.as_deref(), Some("2/2"), "{stdout}");
    assert!(stdout.contains("'pick' is deprecated. bb."), "{stdout}");
    assert!(!stdout.contains(". aa."), "stale warning: {stdout}");
    fs::remove_dir_all(root).ok();
}

#[test]
fn release_object_cache_recompiles_module_when_inline_changes() {
    let root = setup_release_cache_workspace("llvm-cache-inline");
    let (first, stdout, stderr) = build_release_cache_workspace(&root, "@deprecated(note: \"bb\")");
    let Some(first) = first else {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
            "LLVM Release is required:\n{stdout}\n{stderr}"
        );
        fs::remove_dir_all(root).ok();
        return;
    };
    assert_eq!(first, "0/2", "{stdout}");

    let (hinted, stdout, _) =
        build_release_cache_workspace(&root, "@deprecated(note: \"bb\") @inline");
    assert_eq!(hinted.as_deref(), Some("1/2"), "{stdout}");
    let program = Command::new(root.join("app/target/release/app"))
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&program.stdout), "4");
    fs::remove_dir_all(root).ok();
}

/// The IR of a module depends on that module alone: another record built in `api`, which is
/// emitted first, leaves the object of `app` valid, and `--verbose`, which analyses the
/// functions before the build does, leaves both.
#[test]
fn release_object_cache_is_independent_of_other_modules_and_verbose() {
    let root = setup_release_cache_workspace("llvm-cache-names");
    let point = |name: &str, x: i64| {
        format!(
            "pub fn {name}(y: i64) -> Point {{\n    let mut p = Point {{ x: {x}, y: y }}\n    p.x += y\n    return p\n}}\n"
        )
    };
    let api = format!(
        "pub struct Point {{\n    pub x: i64\n    pub y: i64\n}}\n\n{}",
        point("near", 1)
    );
    fs::write(root.join("api/src/lib.avo"), &api).unwrap();
    fs::write(
        root.join("app/src/main.avo"),
        "use api\nstruct Pair {\n    first: api.Point\n    second: i64\n}\nfn pair(n: i64) -> Pair {\n    return Pair { first: api.near(n), second: n }\n}\nfn main() {\n    let p = pair(2)\n    print(\"{p.first.x + p.second}\")\n}\n",
    )
    .unwrap();
    let program = root.join(if cfg!(windows) {
        "app/target/release/app.exe"
    } else {
        "app/target/release/app"
    });
    let build = |args: &[&str]| {
        // Only the object cache is under test: the whole build must not be reused.
        let mut marker = program.clone().into_os_string();
        marker.push(".avocet-cache");
        fs::remove_file(marker).ok();
        let output = cli()
            .args(["build", "--release"])
            .args(args)
            .arg("--manifest-path")
            .arg(root.join("app/Avocet.toml"))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}\n{stderr}");
        let cache = stdout
            .split("llvm-cache=")
            .nth(1)
            .and_then(|rest| rest.split([',', '\n']).next())
            .map(|cache| cache.trim().to_string());
        (cache, stdout)
    };
    let (first, stdout) = build(&[]);
    let Some(first) = first else {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
            "LLVM Release is required:\n{stdout}"
        );
        fs::remove_dir_all(root).ok();
        return;
    };
    assert_eq!(first, "0/2", "{stdout}");
    for args in [&["--verbose"][..], &[]] {
        let (cache, stdout) = build(args);
        assert_eq!(cache.as_deref(), Some("2/2"), "{args:?}: {stdout}");
    }

    fs::write(
        root.join("api/src/lib.avo"),
        format!("{api}\n{}", point("far", 100)),
    )
    .unwrap();
    let (cache, stdout) = build(&[]);
    assert_eq!(cache.as_deref(), Some("1/2"), "{stdout}");
    let run = Command::new(&program).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&run.stdout), "5");
    fs::remove_dir_all(root).ok();
}

/// Within one package: a use in another module of the same package warns with the declaring
/// file as the secondary span; `since` is checked for form against a real manifest, and a
/// version above the package's own (`0.1.0`) is accepted, never compared.
#[test]
fn same_package_modules_warn_and_since_is_checked_in_a_package() {
    let root = temp_dir("same-package");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        root.join("src/main.avo"),
        "use util\nfn main() { print(\"{util.stale()}\") }\n",
    )
    .unwrap();
    let check = |since: &str| {
        fs::write(
            root.join("src/util.avo"),
            format!("@deprecated(since: \"{since}\", note: \"x\")\npub fn stale() -> i64 {{ return 1 }}\n"),
        )
        .unwrap();
        cli()
            .args(["check", "--error-format=ai-json", "--manifest-path"])
            .arg(root.join("Avocet.toml"))
            .output()
            .unwrap()
    };
    let ok = check("9.0.0");
    let stdout = String::from_utf8_lossy(&ok.stdout);
    assert!(ok.status.success(), "{stdout}");
    assert_eq!(stdout.matches("\"W4025\"").count(), 1, "{stdout}");
    assert!(
        stdout.contains("'stale' is deprecated since 9.0.0. x."),
        "{stdout}"
    );
    assert!(
        stdout.contains("src/main.avo") && stdout.contains("src/util.avo"),
        "{stdout}"
    );

    let bad = check("1 0");
    let stdout = String::from_utf8_lossy(&bad.stdout);
    assert_eq!(bad.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("\"E4021\""), "{stdout}");
    fs::remove_dir_all(root).ok();
}
