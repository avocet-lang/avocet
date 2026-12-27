//! End-to-end tests for library package builds (`avocet build` / `avocet build --release`
//! producing static library archives with Cranelift/LLVM object caches and workspace cache).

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
        "avocet-lib-build-{label}-{}-{nonce}-{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn static_lib_filename(pkg: &str) -> String {
    if cfg!(windows) {
        format!("{pkg}.lib")
    } else {
        format!("lib{pkg}.a")
    }
}

fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn mod_sym(module: &str, func: &str) -> String {
    use std::fmt::Write as _;
    let mut encoded = String::with_capacity(module.len() * 2);
    for byte in module.bytes() {
        let _ = write!(encoded, "{byte:02x}");
    }
    format!("avocet_mod_{encoded}_fn_{func}")
}

fn assert_valid_archive(path: &Path, expected_symbols: &[String]) {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    assert!(
        bytes.starts_with(b"!<arch>\n"),
        "expected static archive header `!<arch>\\n` in {}, got {:?}",
        path.display(),
        &bytes[..bytes.len().min(16)]
    );
    for sym in expected_symbols {
        assert!(
            bytes_contain(&bytes, sym.as_bytes()),
            "archive {} missing expected symbol `{sym}`",
            path.display()
        );
    }
}

fn parse_ratio(text: &str, key: &str) -> (usize, usize) {
    let counts = text
        .split(key)
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit() && c != '/').next())
        .unwrap_or_else(|| panic!("missing `{key}` in:\n{text}"));
    let (reused, total) = counts.split_once('/').unwrap();
    (reused.parse().unwrap(), total.parse().unwrap())
}

fn create_multi_module_lib(root: &Path) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Avocet.toml"),
        r#"[package]
name = "mylib"
version = "0.1.0"
entry = "src/lib.avo"
exports = ["math", "text"]
"#,
    )
    .unwrap();
    fs::write(
        root.join("src/math.avo"),
        r#"@deprecated(since: "0.1.0")
pub fn legacy_double(x: i64) -> i64 {
    return x * 2
}

pub fn add_scaled(a: i64, b: i64) -> i64 {
    return a + b * 3
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("src/text.avo"),
        r#"pub fn measure(x: i64) -> i64 {
    return x + 10
}
"#,
    )
    .unwrap();
    // Include a doc comment containing `fn main(` to verify comment-only mentions
    // do not misclassify a library package as an executable.
    fs::write(
        root.join("src/lib.avo"),
        r#"// Example: fn main() { print("hello") }
use math
use text

pub fn compute_all(x: i64) -> i64 {
    return math.legacy_double(x) + math.add_scaled(x, 2) + text.measure(x)
}
"#,
    )
    .unwrap();
}

#[test]
fn single_library_package_debug_build_archives_all_modules_and_updates_cache() {
    let root = temp_dir("debug-multi");
    create_multi_module_lib(&root);
    let manifest = root.join("Avocet.toml");
    let expected_lib = root.join("target/debug").join(static_lib_filename("mylib"));

    // 1. Cold Debug build compiles all modules, creates static archive and cranelift-objects cache.
    let first = cli()
        .args(["build", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&first.stdout);
    let stderr = String::from_utf8_lossy(&first.stderr);
    assert!(
        first.status.success(),
        "cold library debug build failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("Built [debug]"), "stdout:\n{stdout}");
    assert!(
        stdout.contains("warning[W4025]"),
        "expected deprecation warning:\n{stdout}"
    );
    let (reused, defined) = parse_ratio(&stdout, "cranelift-cache=");
    assert_eq!(
        reused, 0,
        "cold build should have 0 reused functions:\n{stdout}"
    );
    assert!(
        defined >= 4,
        "expected all library functions compiled:\n{stdout}"
    );
    assert!(expected_lib.is_file(), "missing {}", expected_lib.display());
    assert_valid_archive(
        &expected_lib,
        &[
            mod_sym("mylib", "compute_all"),
            mod_sym("mylib.math", "add_scaled"),
            mod_sym("mylib.text", "measure"),
        ],
    );

    let clif_cache = root.join("target/debug/cranelift-objects");
    let pack_count = fs::read_dir(&clif_cache)
        .expect("cranelift-objects dir should exist")
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "clif-pack"))
        .count();
    assert_eq!(
        pack_count,
        3,
        "expected 3 module packs in {}",
        clif_cache.display()
    );

    // 2. Second build hits workspace build cache and replays warnings.
    let second = cli()
        .args(["build", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    let stdout2 = String::from_utf8_lossy(&second.stdout);
    let stderr2 = String::from_utf8_lossy(&second.stderr);
    assert!(
        second.status.success(),
        "cached library debug build failed:\nstdout:\n{stdout2}\nstderr:\n{stderr2}"
    );
    assert!(
        stdout2.contains("Reused cached [debug] build"),
        "expected workspace cache hit:\n{stdout2}"
    );
    assert!(
        stdout2.contains("warning[W4025]"),
        "cached build must replay deprecation warning:\n{stdout2}"
    );

    // 3. AI-JSON output on cached hit reports status ok with diagnostics.
    let ai = cli()
        .args(["build", "--error-format", "ai-json", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    let ai_stdout = String::from_utf8_lossy(&ai.stdout);
    assert!(ai.status.success(), "ai-json build failed:\n{ai_stdout}");
    let json: serde_json::Value = serde_json::from_str(&ai_stdout)
        .unwrap_or_else(|e| panic!("invalid ai-json: {e}\n{ai_stdout}"));
    assert_eq!(json["status"], "ok");
    assert!(
        json["diagnostics"]
            .as_array()
            .is_some_and(|d| d.iter().any(|item| item["code"] == "W4025")),
        "expected W4025 in ai-json:\n{ai_stdout}"
    );

    // 4. Editing one submodule body reuses unchanged Cranelift functions and updates archive.
    fs::write(
        root.join("src/text.avo"),
        r#"pub fn measure(x: i64) -> i64 {
    return x + 42
}

pub fn extra_helper(x: i64) -> i64 {
    return x - 1
}
"#,
    )
    .unwrap();
    let third = cli()
        .args(["build", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    let stdout3 = String::from_utf8_lossy(&third.stdout);
    let stderr3 = String::from_utf8_lossy(&third.stderr);
    assert!(
        third.status.success(),
        "incremental library debug build failed:\nstdout:\n{stdout3}\nstderr:\n{stderr3}"
    );
    let (reused3, defined3) = parse_ratio(&stdout3, "cranelift-cache=");
    assert!(
        reused3 > 0 && reused3 < defined3,
        "expected partial cranelift-cache reuse, got {reused3}/{defined3}:\n{stdout3}"
    );
    assert_valid_archive(
        &expected_lib,
        &[
            mod_sym("mylib", "compute_all"),
            mod_sym("mylib.math", "add_scaled"),
            mod_sym("mylib.text", "extra_helper"),
        ],
    );

    // 5. Explicit `-o <PATH>` writes static archive to requested destination.
    let custom_out = root.join("dist").join(static_lib_filename("custom_mylib"));
    let custom = cli()
        .args(["build", "--manifest-path"])
        .arg(&manifest)
        .arg("-o")
        .arg(&custom_out)
        .output()
        .unwrap();
    assert!(
        custom.status.success(),
        "custom -o library build failed:\n{}",
        String::from_utf8_lossy(&custom.stderr)
    );
    assert_valid_archive(&custom_out, &[mod_sym("mylib", "compute_all")]);

    let _ = fs::remove_dir_all(root);
}

#[test]
fn single_library_package_release_build_uses_llvm_and_caches_objects() {
    let require_llvm = std::env::var("AVOCET_TEST_REQUIRE_LLVM").ok().as_deref() == Some("1");
    let has_llvm = avocet_codegen_mlir::find_llvm_o3_compiler().is_some();
    if require_llvm {
        assert!(
            has_llvm,
            "AVOCET_TEST_REQUIRE_LLVM=1 but no LLVM compiler was found"
        );
    }
    if !has_llvm {
        return;
    }

    let root = temp_dir("release-multi");
    create_multi_module_lib(&root);
    let manifest = root.join("Avocet.toml");
    let expected_lib = root
        .join("target/release")
        .join(static_lib_filename("mylib"));
    let ir_out = root.join("target/mylib.ll");

    // 1. Cold Release build with `--emit-llvm-ir`.
    let first = cli()
        .args(["build", "--release", "--verbose", "--manifest-path"])
        .arg(&manifest)
        .arg("--emit-llvm-ir")
        .arg(&ir_out)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&first.stdout);
    let stderr = String::from_utf8_lossy(&first.stderr);
    assert!(
        first.status.success(),
        "cold library release build failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("Built [release]"), "stdout:\n{stdout}");
    assert!(
        stdout.contains("LLVM -O3:"),
        "expected LLVM -O3 in release build:\n{stdout}"
    );
    let (llvm_fns, total_fns) = parse_ratio(&stdout, "llvm-fns=");
    assert!(
        llvm_fns > 0 && llvm_fns == total_fns,
        "expected pure numeric library functions lowered via LLVM, got {llvm_fns}/{total_fns}:\n{stdout}"
    );
    assert!(
        ir_out.is_file(),
        "expected --emit-llvm-ir output at {}",
        ir_out.display()
    );
    let ir_text = fs::read_to_string(&ir_out).unwrap();
    assert!(
        ir_text.contains(&mod_sym("mylib.math", "add_scaled")),
        "expected module symbol in emitted LLVM IR"
    );

    assert!(expected_lib.is_file(), "missing {}", expected_lib.display());
    assert_valid_archive(
        &expected_lib,
        &[
            mod_sym("mylib", "compute_all"),
            mod_sym("mylib.math", "add_scaled"),
            mod_sym("mylib.text", "measure"),
        ],
    );

    let llvm_cache = root.join("target/release/llvm-objects");
    let llvm_packs = fs::read_dir(&llvm_cache)
        .expect("llvm-objects dir should exist")
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "llvm-pack"))
        .count();
    assert_eq!(
        llvm_packs,
        3,
        "expected 3 llvm-pack files in {}",
        llvm_cache.display()
    );

    // 2. Release build without `--emit-llvm-ir` populates workspace cache, then next run hits it.
    let warm = cli()
        .args(["build", "--release", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    let warm_stdout = String::from_utf8_lossy(&warm.stdout);
    assert!(
        warm.status.success(),
        "warm release build failed:\n{warm_stdout}"
    );
    let (llvm_reused, llvm_total) = parse_ratio(&warm_stdout, "llvm-cache=");
    assert_eq!(
        llvm_reused, llvm_total,
        "expected full llvm-cache reuse after --emit-llvm-ir build:\n{warm_stdout}"
    );

    let cached = cli()
        .args(["build", "--release", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    let cached_stdout = String::from_utf8_lossy(&cached.stdout);
    assert!(
        cached.status.success(),
        "cached release build failed:\n{cached_stdout}"
    );
    assert!(
        cached_stdout.contains("Reused cached [release] build"),
        "expected workspace release cache hit:\n{cached_stdout}"
    );

    // 3. Editing one submodule reuses LLVM objects of the unchanged modules.
    fs::write(
        root.join("src/text.avo"),
        r#"pub fn measure(x: i64) -> i64 {
    return x + 99
}
"#,
    )
    .unwrap();
    let incremental = cli()
        .args(["build", "--release", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    let inc_stdout = String::from_utf8_lossy(&incremental.stdout);
    let inc_stderr = String::from_utf8_lossy(&incremental.stderr);
    assert!(
        incremental.status.success(),
        "incremental release build failed:\nstdout:\n{inc_stdout}\nstderr:\n{inc_stderr}"
    );
    let (inc_reused, inc_total) = parse_ratio(&inc_stdout, "llvm-cache=");
    assert!(
        inc_reused > 0 && inc_reused < inc_total,
        "expected partial llvm-cache reuse, got {inc_reused}/{inc_total}:\n{inc_stdout}"
    );

    let _ = fs::remove_dir_all(root);
}

#[test]
fn single_module_library_package_debug_and_release() {
    let root = temp_dir("single-mod");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Avocet.toml"),
        "[package]\nname = \"solo\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.avo"),
        "pub fn triple(x: i64) -> i64 {\n    return x * 3\n}\n",
    )
    .unwrap();
    let manifest = root.join("Avocet.toml");

    let dbg = cli()
        .args(["build", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(
        dbg.status.success(),
        "single-module library debug build failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&dbg.stdout),
        String::from_utf8_lossy(&dbg.stderr)
    );
    assert_valid_archive(
        &root.join("target/debug").join(static_lib_filename("solo")),
        &[mod_sym("solo", "triple")],
    );

    let require_llvm = std::env::var("AVOCET_TEST_REQUIRE_LLVM").ok().as_deref() == Some("1");
    let has_llvm = avocet_codegen_mlir::find_llvm_o3_compiler().is_some();
    if require_llvm {
        assert!(
            has_llvm,
            "AVOCET_TEST_REQUIRE_LLVM=1 but no LLVM compiler was found"
        );
    }
    if has_llvm {
        let rel = cli()
            .args(["build", "--release", "--manifest-path"])
            .arg(&manifest)
            .output()
            .unwrap();
        let rel_stdout = String::from_utf8_lossy(&rel.stdout);
        let rel_stderr = String::from_utf8_lossy(&rel.stderr);
        assert!(
            rel.status.success(),
            "single-module library release build failed:\nstdout:\n{rel_stdout}\nstderr:\n{rel_stderr}"
        );
        assert!(
            rel_stdout.contains("LLVM -O3:"),
            "single-module library release build should use LLVM -O3:\n{rel_stdout}"
        );
        assert!(
            rel_stdout.contains("llvm-cache="),
            "single-module library release build should populate llvm-objects cache:\n{rel_stdout}"
        );
        assert_valid_archive(
            &root
                .join("target/release")
                .join(static_lib_filename("solo")),
            &[mod_sym("solo", "triple")],
        );
    }

    let _ = fs::remove_dir_all(root);
}

#[test]
fn workspace_library_member_and_run_rejects_library_without_native_note() {
    let root = temp_dir("workspace-mixed");
    fs::create_dir_all(root.join("corelib/src")).unwrap();
    fs::create_dir_all(root.join("app/src")).unwrap();
    fs::write(
        root.join("Avocet.toml"),
        "[workspace]\nmembers = [\"corelib\", \"app\"]\n",
    )
    .unwrap();
    fs::write(
        root.join("corelib/Avocet.toml"),
        r#"[package]
name = "corelib"
version = "0.1.0"
entry = "src/lib.avo"
"#,
    )
    .unwrap();
    fs::write(
        root.join("corelib/src/lib.avo"),
        "pub fn answer() -> i64 {\n    return 42\n}\n",
    )
    .unwrap();
    fs::write(
        root.join("app/Avocet.toml"),
        r#"[package]
name = "app"
version = "0.1.0"

[dependencies]
corelib = { path = "../corelib" }
"#,
    )
    .unwrap();
    fs::write(
        root.join("app/src/main.avo"),
        "use corelib\n\nfn main() {\n    print(\"{corelib.answer()}\")\n}\n",
    )
    .unwrap();

    let ws_manifest = root.join("Avocet.toml");

    // 1. Default workspace build still selects sole executable member `app`.
    let app_build = cli()
        .args(["build", "--manifest-path"])
        .arg(&ws_manifest)
        .output()
        .unwrap();
    assert!(
        app_build.status.success(),
        "default workspace executable build failed:\n{}",
        String::from_utf8_lossy(&app_build.stderr)
    );
    let app_exe = root
        .join("target/debug")
        .join(format!("app{}", std::env::consts::EXE_SUFFIX));
    assert!(
        app_exe.is_file(),
        "expected executable {}",
        app_exe.display()
    );

    // 2. Selecting library member with `-p corelib` builds static library archive.
    let lib_build = cli()
        .args(["build", "-p", "corelib", "--manifest-path"])
        .arg(&ws_manifest)
        .output()
        .unwrap();
    assert!(
        lib_build.status.success(),
        "workspace library member build failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&lib_build.stdout),
        String::from_utf8_lossy(&lib_build.stderr)
    );
    let core_lib = root
        .join("target/debug")
        .join(static_lib_filename("corelib"));
    assert_valid_archive(&core_lib, &[mod_sym("corelib", "answer")]);

    // 3. `avocet run -p corelib` fails fast before codegen with exit 2.
    let run_lib = cli()
        .args(["run", "-p", "corelib", "--manifest-path"])
        .arg(&ws_manifest)
        .output()
        .unwrap();
    assert_eq!(run_lib.status.code(), Some(2));
    let run_stderr = String::from_utf8_lossy(&run_lib.stderr);
    assert!(
        run_stderr.contains("fn main()"),
        "expected missing fn main() error, got:\n{run_stderr}"
    );
    assert!(
        !run_stderr.contains("note: native libraries:"),
        "library run rejection must not print native libraries note:\n{run_stderr}"
    );

    // 4. Standalone library declaring a missing `[native]` lib still builds its static archive
    //    (archiving does not link native libs), and `avocet run` fails fast without native note.
    let native_lib_root = temp_dir("native-lib");
    fs::create_dir_all(native_lib_root.join("src")).unwrap();
    fs::write(
        native_lib_root.join("Avocet.toml"),
        r#"[package]
name = "guilib"
version = "0.1.0"
entry = "src/lib.avo"

[native]
libs = ["nonexistent_native_gui_lib"]
"#,
    )
    .unwrap();
    fs::write(
        native_lib_root.join("src/lib.avo"),
        "pub fn version() -> i64 {\n    return 1\n}\n",
    )
    .unwrap();
    let native_manifest = native_lib_root.join("Avocet.toml");

    let run_native_lib = cli()
        .args(["run", "--manifest-path"])
        .arg(&native_manifest)
        .output()
        .unwrap();
    assert_eq!(run_native_lib.status.code(), Some(2));
    let run_native_stderr = String::from_utf8_lossy(&run_native_lib.stderr);
    assert!(
        run_native_stderr.contains("fn main()"),
        "expected missing fn main() error:\n{run_native_stderr}"
    );
    assert!(
        !run_native_stderr.contains("note: native libraries:"),
        "must not print misleading native libraries note:\n{run_native_stderr}"
    );
    assert!(
        !native_lib_root
            .join("target/debug/cranelift-objects")
            .exists(),
        "avocet run on library package should fail fast before codegen"
    );

    let build_native_lib = cli()
        .args(["build", "--manifest-path"])
        .arg(&native_manifest)
        .output()
        .unwrap();
    assert!(
        build_native_lib.status.success(),
        "library build with [native] declaration should archive without linking native libs:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&build_native_lib.stdout),
        String::from_utf8_lossy(&build_native_lib.stderr)
    );
    assert_valid_archive(
        &native_lib_root
            .join("target/debug")
            .join(static_lib_filename("guilib")),
        &[mod_sym("guilib", "version")],
    );

    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(native_lib_root);
}
