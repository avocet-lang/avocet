//! Week 60 (`v0.1.0-beta.4`) Release 7 gate: release artifacts and the headline programs of the
//! release through the shipped `avocet` binary.
//!
//! The Release 7 gates in `docs/archive/legacy-milestones` are covered by the remediation suites, which the
//! release workflow runs next to this file:
//!
//! - check/test parity and the strict allocation audit over `tests/ui/pass`: `language_ui_fixtures_and_native_values_e2e`
//! - memory reclamation probes: `memory_heap_value_release_e2e` (peak memory and ASAN/LSAN/TSAN run in CI)
//! - MVS regression on JIT, Debug and `--release`: `language_mvs_value_semantics_e2e`
//! - structured concurrency: `async_task_scope_cancellation_e2e`
//! - LLVM Release path and fallback: `llvm_release_build_e2e`
//! - map and closure values with callbacks: `memory_ffi_and_closure_snapshots_e2e`
//!
//! This suite checks that the release artifacts agree with each other and that the recipes for
//! `task.scope`, maps and function values give the same output under the strict JIT, the Debug
//! executable and the `--release` executable.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives under <root>/crates/avocet-cli")
        .to_path_buf()
}

fn avocet() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
    command.current_dir(workspace_root());
    command
}

fn assert_success(out: &Output, what: &str) {
    assert!(
        out.status.success(),
        "{what} failed ({:?})\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn front_matter(text: &str) -> BTreeMap<String, String> {
    text.split("---")
        .nth(1)
        .expect("spec front matter")
        .lines()
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

#[test]
fn release7_artifacts_are_synced() {
    let root = workspace_root();
    let version = env!("CARGO_PKG_VERSION");
    let historical_tag = "v0.1.0-beta.4";

    let cli = avocet().arg("--version").output().unwrap();
    assert_success(&cli, "avocet --version");
    assert!(String::from_utf8_lossy(&cli.stdout).contains(version));

    let en = front_matter(&fs::read_to_string(root.join("docs/spec/avocet-spec.md")).unwrap());
    let ko = front_matter(&fs::read_to_string(root.join("docs/spec/avocet-spec.ko.md")).unwrap());
    assert_eq!(
        Some(en["spec_version"].as_str()),
        ko["spec_version"].strip_suffix("-ko"),
        "the Korean spec must track the English spec version"
    );
    assert_eq!(en["phase4a_release"], historical_tag);
    assert_eq!(ko["phase4a_release"], historical_tag);

    let report_rel =
        format!("docs/reports/release-validation/{historical_tag}-release-validation.md");
    let report = fs::read_to_string(root.join(&report_rel)).expect("Phase 4A report");
    assert!(report.contains(historical_tag));
    assert!(
        report.contains("**Language spec**: `v0.4.10`"),
        "{report_rel} must name the shipped language spec"
    );
    // The report keeps the name that this file had at that release.
    assert!(report.contains("beta4_release_qa_e2e"));

    for (doc, needle) in [
        ("README.md", report_rel.as_str()),
        ("tools/package-release.py", report_rel.as_str()),
        (".github/workflows/release.yml", report_rel.as_str()),
        (".github/workflows/release.yml", "release_recipes_e2e"),
        ("docs/guides/installation.md", version),
        ("CHANGELOG.md", "## [0.1.0-beta.4]"),
    ] {
        assert!(
            fs::read_to_string(root.join(doc)).unwrap().contains(needle),
            "{doc} must mention {needle}"
        );
    }
}

#[test]
fn release7_recipe_task_scope_matches_across_jit_debug_and_release() {
    assert_recipe_matches("task-scope", "42");
}

#[test]
fn release7_recipe_map_lookup_matches_across_jit_debug_and_release() {
    assert_recipe_matches("map-lookup", "9");
}

#[test]
fn release7_recipe_function_values_matches_across_jit_debug_and_release() {
    assert_recipe_matches("function-values", "42");
}

/// Checks one recipe under the strict JIT, `run`, and the Debug and `--release` executables.
fn assert_recipe_matches(name: &str, expected: &str) {
    let recipe = &format!("examples/recipes/{name}.avo");
    let dir = std::env::temp_dir().join(format!("avocet_beta4_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let binary = dir.join(format!("recipe{}", std::env::consts::EXE_SUFFIX));
    let tested = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .args(["test", recipe])
        .output()
        .unwrap();
    assert_success(&tested, &format!("avocet test {recipe}"));

    let run = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .args(["run", recipe])
        .output()
        .unwrap();
    assert_success(&run, &format!("avocet run {recipe}"));
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), expected);

    for profile in [&[][..], &["--release"][..]] {
        let built = avocet()
            .arg("build")
            .args(profile)
            .arg(recipe)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert_success(&built, &format!("avocet build {profile:?} {recipe}"));
        let native = Command::new(&binary).output().unwrap();
        assert_success(&native, recipe);
        assert_eq!(
            String::from_utf8_lossy(&native.stdout).trim(),
            expected,
            "{recipe} {profile:?}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
