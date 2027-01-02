//! The persistent Cranelift function cache of Debug workspace builds (DESIGN-CG-007): what an
//! edit recompiles, that a cached build matches a clean one, and that a damaged, foreign or
//! unwritable pack only costs a recompile.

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
        "avocet-object-cache-{label}-{}-{nonce}-{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn workspace_cache_tracks_the_selected_runtime() {
    let workspace = Workspace::new("runtime-cache");
    let runtime = avocet_codegen_cranelift::host_runtime_info(false).unwrap();
    let runtime_dir = workspace.root.join("runtime");
    fs::create_dir_all(&runtime_dir).unwrap();
    let local = runtime_dir.join(runtime.path.file_name().unwrap());
    fs::copy(&runtime.path, &local).unwrap();
    let set_time = |seconds| {
        let file = fs::OpenOptions::new().write(true).open(&local).unwrap();
        file.set_times(
            fs::FileTimes::new().set_modified(UNIX_EPOCH + std::time::Duration::from_secs(seconds)),
        )
        .unwrap();
    };
    set_time(1_600_000_000);
    let build = || {
        let out = cli()
            .env("AVOCET_RT_DIR", &runtime_dir)
            .args(["build", "--verbose", "--manifest-path"])
            .arg(workspace.root.join("app/Avocet.toml"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (first, first_detail) = build();
    assert!(first.contains("Built [debug]"), "{first}");
    assert!(
        first_detail.contains(&local.to_string_lossy().to_string()),
        "{first_detail}"
    );
    let (cached, cached_detail) = build();
    assert!(cached.contains("Reused cached"), "{cached}");
    assert!(
        cached_detail.contains(&local.to_string_lossy().to_string()),
        "{cached_detail}"
    );
    set_time(1_700_000_000);
    let (rebuilt, _) = build();
    assert!(
        rebuilt.contains("Built [debug]"),
        "runtime change must invalidate the cache: {rebuilt}"
    );
}

/// `scale`, `twice`, `left` and `right` are the `api` module's functions; `left` and `right`
/// call `twice`, which the edits below hint `@inline`.
const API: &str = r#"@deprecated(since: "0.1.0")
pub fn scale(x: i64) -> i64 {
    return x * 3
}

fn twice(x: i64) -> i64 {
    return x + x
}

pub fn left(x: i64) -> i64 {
    return twice(x) + 1
}

pub fn right(x: i64) -> i64 {
    return twice(x) * 2
}
"#;
const API_FUNCTIONS: usize = 4;

struct Workspace {
    root: PathBuf,
}

/// One Debug build: the `cranelift-cache=reused/defined` counts, the warning codes and what the
/// program printed.
#[derive(Debug, PartialEq)]
struct Build {
    reused: usize,
    defined: usize,
    warnings: Vec<String>,
    output: String,
}

impl Workspace {
    fn new(label: &str) -> Self {
        let root = temp_dir(label);
        fs::create_dir_all(root.join("api/src")).unwrap();
        fs::create_dir_all(root.join("app/src")).unwrap();
        fs::write(
            root.join("api/Avocet.toml"),
            "[package]\nname = \"api\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(
            root.join("app/Avocet.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\napi = { path = \"../api\" }\n",
        )
        .unwrap();
        fs::write(
            root.join("app/src/main.avo"),
            "use api\n\nfn main() {\n    print(\"{api.scale(2)} {api.left(3)} {api.right(4)}\")\n}\n",
        )
        .unwrap();
        let workspace = Self { root };
        workspace.set_api(API);
        workspace
    }

    fn set_api(&self, source: &str) {
        fs::write(self.root.join("api/src/lib.avo"), source).unwrap();
    }

    fn edit_api(&self, from: &str, to: &str) {
        let source = fs::read_to_string(self.root.join("api/src/lib.avo")).unwrap();
        assert_eq!(source.matches(from).count(), 1, "{from:?} in\n{source}");
        self.set_api(&source.replacen(from, to, 1));
    }

    fn cache_dir(&self) -> PathBuf {
        self.root.join("app/target/debug/cranelift-objects")
    }

    fn api_pack(&self) -> PathBuf {
        self.cache_dir().join("api.host.clif-pack")
    }

    /// Builds `app`, always past the workspace build cache, so each build compiles every
    /// function and the function cache alone decides what is reused.
    fn build(&self, extra: &[&str]) -> (Build, String) {
        let output_path = extra
            .iter()
            .position(|arg| *arg == "-o")
            .map(|at| self.root.join(extra[at + 1]))
            .unwrap_or_else(|| {
                self.root.join(format!(
                    "app/target/debug/app{}",
                    std::env::consts::EXE_SUFFIX
                ))
            });
        let mut marker = output_path.as_os_str().to_os_string();
        marker.push(".avocet-cache");
        match fs::remove_file(PathBuf::from(marker)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("failed to remove build cache marker: {error}"),
        }
        let mut command = cli();
        command.args(["build", "--manifest-path"]);
        command.arg(self.root.join("app/Avocet.toml"));
        for arg in extra {
            if arg.ends_with(".o") {
                command.arg(self.root.join(arg));
            } else {
                command.arg(arg);
            }
        }
        let result = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&result.stdout).to_string();
        let context = format!("{stdout}\n{}", String::from_utf8_lossy(&result.stderr));
        assert!(result.status.success(), "{context}");
        // `warning[W4025]: ...`
        let mut warnings: Vec<String> = stdout
            .lines()
            .filter_map(|line| line.strip_prefix("warning["))
            .filter_map(|rest| rest.split_once(']').map(|(code, _)| code.to_string()))
            .collect();
        warnings.sort();
        let counts = context
            .split("cranelift-cache=")
            .nth(1)
            .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit() && c != '/').next())
            .unwrap_or_else(|| panic!("no cranelift-cache count: {context}"));
        let (reused, defined) = counts.split_once('/').unwrap();
        let program = if extra.contains(&"--emit-obj") {
            String::new()
        } else {
            let run = Command::new(&output_path).output().unwrap();
            format!(
                "{}{}",
                String::from_utf8_lossy(&run.stdout),
                String::from_utf8_lossy(&run.stderr)
            )
        };
        let build = Build {
            reused: reused.parse().unwrap(),
            defined: defined.parse().unwrap(),
            warnings,
            output: program,
        };
        (build, context)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).ok();
    }
}

#[test]
fn numeric_trap_positions_follow_line_edits_without_recompiling() {
    let ws = Workspace::new("numeric-location");
    ws.set_api("pub fn shift(n: i64) -> u8 {\n    return u8(1) << n\n}\n");
    fs::write(
        ws.root.join("app/src/main.avo"),
        "use api\nfn main() { println(api.shift(9)) }\n",
    )
    .unwrap();
    let (first, context) = ws.build(&[]);
    assert!(
        first.output.contains("E3024 invalid_shift_count at 2:18"),
        "{context}\n{}",
        first.output
    );
    ws.set_api("\npub fn shift(n: i64) -> u8 {\n    return u8(1) << n\n}\n");
    let (second, context) = ws.build(&[]);
    assert_eq!(second.reused, second.defined, "{context}");
    assert!(
        second.output.contains("E3024 invalid_shift_count at 3:18"),
        "{context}\n{}",
        second.output
    );
}

fn assert_edit_steps(label: &str, steps: &[(&str, &str, usize, &str, &str)]) {
    let ws = Workspace::new(label);
    let (clean, context) = ws.build(&[]);
    let all = clean.defined;
    assert!(all > API_FUNCTIONS, "{context}");
    assert_eq!(clean.reused, 0, "{context}");
    assert_eq!(clean.output, "6 7 16", "{context}");
    assert_eq!(clean.warnings, ["W4025"], "{context}");

    for (from, to, recompiled, output, warning) in steps {
        if !from.is_empty() {
            ws.edit_api(from, to);
        }
        let (build, context) = ws.build(&[]);
        let expected = Build {
            reused: all - recompiled,
            defined: all,
            warnings: vec![warning.to_string()],
            output: output.to_string(),
        };
        assert_eq!(build, expected, "after {from:?} -> {to:?}\n{context}");
    }
}

#[test]
fn unchanged_and_status_only_edits_reuse_all_cached_functions() {
    assert_edit_steps(
        "edits-status",
        &[
            // Nothing changed.
            ("", "", 0, "6 7 16", "W4025"),
            // Only the API status: new diagnostics, the same code.
            (
                "@deprecated(since: \"0.1.0\")",
                "@experimental",
                0,
                "6 7 16",
                "W4026",
            ),
        ],
    );
}

#[test]
fn body_edit_recompiles_only_the_changed_function() {
    assert_edit_steps(
        "edits-body",
        &[
            // One body, with one more trap site: other functions keep their code.
            ("return x * 3", "return x * 3 + 2", 1, "8 7 16", "W4025"),
        ],
    );
}

#[test]
fn inline_hint_and_inlined_body_edits_recompile_only_affected_functions() {
    assert_edit_steps(
        "edits-inline",
        &[
            // `@inline`: the callers inline `twice`; `twice` itself is unchanged.
            ("fn twice", "@inline\nfn twice", 2, "6 7 16", "W4025"),
            // The inlined body: `twice` and both callers that inline it.
            ("return x + x", "return x * 2", 3, "6 7 16", "W4025"),
        ],
    );
}

#[test]
fn comment_line_shift_without_position_constants_reuses_all_functions() {
    assert_edit_steps(
        "edits-line-shift",
        &[
            // A line shift: these functions hold no source position (an overflow report has none).
            (
                "@deprecated(since: \"0.1.0\")",
                "// moved\n\n@deprecated(since: \"0.1.0\")",
                0,
                "6 7 16",
                "W4025",
            ),
        ],
    );
}

#[test]
fn a_dependency_signature_change_recompiles_its_callers_in_other_modules() {
    let ws = Workspace::new("signature");
    let (clean, context) = ws.build(&[]);
    let all = clean.defined;
    // `app` is not edited, but its `main` now prints the `f64` that `scale` returns.
    ws.edit_api("pub fn scale(x: i64) -> i64", "pub fn scale(x: i64) -> f64");
    ws.edit_api("return x * 3", "return 6.5");
    let (build, context2) = ws.build(&[]);
    assert_eq!(build.output, "6.5 7 16", "{context2}");
    assert_eq!(
        (build.reused, build.defined),
        (all - 2, all),
        "{context}\n{context2}"
    );
}

#[test]
fn a_cached_build_matches_a_clean_build() {
    let ws = Workspace::new("equivalence");
    ws.build(&[]);
    ws.edit_api("@deprecated(since: \"0.1.0\")", "@experimental");
    ws.edit_api("fn twice", "@inline\nfn twice");
    let (cached, context) = ws.build(&[]);
    // The object names its output file, so both objects go to the same path.
    let (cached_obj, _) = ws.build(&["--emit-obj", "-o", "app.o"]);
    assert_eq!(cached_obj.reused, cached_obj.defined, "{context}");
    let cached_bytes = fs::read(ws.root.join("app.o")).unwrap();

    fs::remove_dir_all(ws.cache_dir()).unwrap();
    let (clean, context) = ws.build(&[]);
    assert_eq!(clean.reused, 0, "{context}");
    assert_eq!(
        (&clean.output, &clean.warnings),
        (&cached.output, &cached.warnings),
        "{context}"
    );
    fs::remove_dir_all(ws.cache_dir()).unwrap();
    let (clean_obj, _) = ws.build(&["--emit-obj", "-o", "app.o"]);
    assert_eq!(clean_obj.reused, 0);
    assert!(
        fs::read(ws.root.join("app.o")).unwrap() == cached_bytes,
        "a cached object differs from a clean one"
    );
}

fn assert_damaged_pack_recompiles_module(label: &str, corrupt: impl FnOnce(&[u8]) -> Vec<u8>) {
    let ws = Workspace::new(&format!("damage-{label}"));
    let (clean, context) = ws.build(&[]);
    let all = clean.defined;
    let pack = ws.api_pack();
    let intact = fs::read(&pack).unwrap_or_else(|e| panic!("{e}: {context}"));

    fs::write(&pack, corrupt(&intact)).unwrap();
    let (build, context) = ws.build(&[]);
    assert_eq!(build.output, "6 7 16", "{label}\n{context}");
    assert_eq!(
        (build.reused, build.defined),
        (all - API_FUNCTIONS, all),
        "{label}\n{context}"
    );
    // The build wrote the pack again.
    let (again, context) = ws.build(&[]);
    assert_eq!(
        (again.reused, again.output.as_str()),
        (all, "6 7 16"),
        "{label}\n{context}"
    );
}

#[test]
fn a_flipped_byte_pack_only_costs_a_recompile() {
    assert_damaged_pack_recompiles_module("flipped", |intact| {
        let mut flipped = intact.to_vec();
        let middle = flipped.len() / 2;
        flipped[middle] ^= 0x40;
        flipped
    });
}

#[test]
fn a_truncated_pack_only_costs_a_recompile() {
    assert_damaged_pack_recompiles_module("truncated", |intact| {
        intact[..intact.len() - 7].to_vec()
    });
}

#[test]
fn a_foreign_format_pack_only_costs_a_recompile() {
    assert_damaged_pack_recompiles_module("foreign", |intact| {
        let mut foreign = b"AVOCETPK".to_vec();
        foreign.extend_from_slice(&u32::MAX.to_le_bytes());
        foreign.extend_from_slice(&intact[12..]);
        foreign
    });
}

#[test]
fn an_empty_pack_only_costs_a_recompile() {
    assert_damaged_pack_recompiles_module("empty", |_| Vec::new());
}

#[test]
fn an_unwritable_pack_only_costs_a_recompile() {
    let ws = Workspace::new("damage-unwritable");
    let (clean, _) = ws.build(&[]);
    let all = clean.defined;
    let pack = ws.api_pack();

    // A pack that cannot be read or replaced: the build compiles and succeeds every time.
    fs::remove_file(&pack).unwrap();
    fs::create_dir_all(pack.join("blocker")).unwrap();
    for _ in 0..2 {
        let (build, context) = ws.build(&[]);
        assert_eq!(build.output, "6 7 16", "{context}");
        assert_eq!(
            (build.reused, build.defined),
            (all - API_FUNCTIONS, all),
            "{context}"
        );
    }
}

/// A list-index check passes its source position to the runtime as a constant: moving it
/// recompiles that function, so the report names the new line; nothing else is recompiled.
#[test]
fn a_line_shift_recompiles_only_the_functions_that_report_a_position() {
    let ws = Workspace::new("positions");
    ws.set_api(
        "pub fn plain(x: i64) -> i64 {\n    return x + 1\n}\n\npub fn pick(xs: [i64], i: i64) -> i64 {\n    return xs[i]\n}\n",
    );
    fs::write(
        ws.root.join("app/src/main.avo"),
        "use api\n\nfn main() {\n    print(\"{api.plain(1)} {api.pick([1, 2, 3], 1)}\")\n    print(\"{api.pick([1, 2, 3], 5)}\")\n}\n",
    )
    .unwrap();
    let (clean, context) = ws.build(&[]);
    let all = clean.defined;
    assert!(
        clean.output.contains("at 6:14"),
        "{context}\n{}",
        clean.output
    );

    ws.edit_api("pub fn plain", "// moved\npub fn plain");
    let (moved, context) = ws.build(&[]);
    assert_eq!((moved.reused, moved.defined), (all - 1, all), "{context}");
    assert!(
        moved.output.contains("at 7:14"),
        "{context}\n{}",
        moved.output
    );
    fs::remove_dir_all(ws.cache_dir()).unwrap();
    let (fresh, context) = ws.build(&[]);
    assert_eq!(fresh.output, moved.output, "{context}");
}

/// Moving a `std` body call down by blank lines must reuse every cached Cranelift function
/// (including `std.par` and `main`) while regenerating the entry object's read-only call-site
/// table so the trap prints the updated line number (RFC-0026 #448).
#[test]
fn std_call_site_line_shift_reuses_object_cache_and_updates_line_number() {
    let ws = Workspace::new("std-call-site-positions");
    fs::write(
        ws.root.join("app/src/main.avo"),
        "use std.par\n\npub fn main() {\n    let _ = par.dot_f64([1.0], [2.0, 3.0])\n}\n",
    )
    .unwrap();

    let (clean, context) = ws.build(&[]);
    let all = clean.defined;
    assert!(all > 0, "{context}");
    assert!(
        clean.output.contains("E3012")
            && clean.output.contains("main.avo:4:13")
            && clean.output.contains("stdlib/std/par.avo:49:5"),
        "{context}\n{}",
        clean.output
    );

    // Insert two blank lines before the `par.dot_f64` call.
    fs::write(
        ws.root.join("app/src/main.avo"),
        "use std.par\n\npub fn main() {\n\n\n    let _ = par.dot_f64([1.0], [2.0, 3.0])\n}\n",
    )
    .unwrap();

    let (moved, context) = ws.build(&[]);
    assert_eq!(
        (moved.reused, moved.defined),
        (all, all),
        "blank-line shift before std call must reuse every cached function:\n{context}"
    );
    assert!(
        moved.output.contains("E3012")
            && moved.output.contains("main.avo:6:13")
            && moved.output.contains("stdlib/std/par.avo:49:5"),
        "rebuilt binary must report the updated line number 6:\n{context}\n{}",
        moved.output
    );

    fs::remove_dir_all(ws.cache_dir()).unwrap();
    let (fresh, context) = ws.build(&[]);
    assert_eq!(fresh.output, moved.output, "{context}");
}

/// Moving a `std` body call down by blank lines in `--release` mode reuses LLVM objects while
/// updating the entry object's call-site table so the trap prints the new line number (#449).
#[test]
fn llvm_release_cache_reuses_object_and_updates_std_call_site_line_number() {
    let ws = Workspace::new("llvm-std-call-site-positions");
    let manifest = ws.root.join("app/Avocet.toml");
    let bin = ws.root.join(if cfg!(windows) { "rel.exe" } else { "rel" });
    fs::write(
        ws.root.join("app/src/main.avo"),
        "use std.par\n\npub fn main() {\n    let _ = par.dot_f64([1.0], [2.0, 3.0])\n}\n",
    )
    .unwrap();

    let build_and_run = || {
        let out = cli()
            .args(["build", "--release", "--manifest-path"])
            .arg(&manifest)
            .args(["-o"])
            .arg(&bin)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        if text.contains("LLVM compiler unavailable")
            && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
        {
            return None;
        }
        assert!(out.status.success(), "release build failed:\n{text}");
        let run = Command::new(&bin).output().unwrap();
        let run_text = format!(
            "{}{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        assert!(!run.status.success(), "expected trap:\n{run_text}");
        Some((text, run_text))
    };

    let Some((_, first_run)) = build_and_run() else {
        return;
    };
    assert!(
        first_run.contains("E3012")
            && first_run.contains("main.avo:4:13")
            && first_run.contains("stdlib/std/par.avo:49:5"),
        "{first_run}"
    );

    fs::write(
        ws.root.join("app/src/main.avo"),
        "use std.par\n\npub fn main() {\n\n\n    let _ = par.dot_f64([1.0], [2.0, 3.0])\n}\n",
    )
    .unwrap();

    let (second_build, second_run) = build_and_run().unwrap();
    assert!(
        second_build.contains("llvm-cache="),
        "expected LLVM cache telemetry:\n{second_build}"
    );
    assert!(
        second_run.contains("E3012")
            && second_run.contains("main.avo:6:13")
            && second_run.contains("stdlib/std/par.avo:49:5"),
        "rebuilt Release binary must report line 6:\n{second_build}\n{second_run}"
    );
}
