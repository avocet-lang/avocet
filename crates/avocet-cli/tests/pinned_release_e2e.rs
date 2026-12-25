//! Values pinned with `ffi.pin` stay unchanged and alive until `release()` on every release
//! path, then release their children (RFC-0004 rule 2, hotfix 2026-12-25 pinned object release).
//!
//! `tests/llvm_values/pinned_release.avo` drops the last owner of a pinned record, enum,
//! optional, tuple and list, reassigns and changes pinned values, pins twice and releases a
//! pinned record as another record's child. ASAN and LSan check the same fixture in
//! `tools/verify-map-asan.py`; here the JIT, Debug and Release print the same values, the
//! strict allocation audit finds nothing left in its `test` blocks, and LLVM compiles it all.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EXPECTED: &str = "1 23 53 2 3\n2 42 21 3 27\n";

fn avocet() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
    command.env("AVOCET_STRICT_ALLOC_AUDIT", "1");
    command
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/llvm_values/pinned_release.avo")
}

fn text(output: &Output) -> String {
    format!(
        "{:?}\n{}{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn assert_prints(output: &Output, expected: &str) {
    assert!(output.status.success(), "{}", text(output));
    let stdout = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    assert_eq!(stdout, expected, "{}", text(output));
}

#[test]
fn pinned_values_survive_and_release_in_the_jit_tests() {
    let out = avocet().arg("test").arg(fixture()).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("3 passed; 0 failed"), "{}", text(&out));
}

#[test]
fn pinned_values_survive_and_release_in_every_native_mode() {
    let source = fixture();
    let dir = std::env::temp_dir().join(format!("avocet_pinned_release_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    assert_prints(
        &avocet().arg("run").arg(&source).output().unwrap(),
        EXPECTED,
    );
    for release in [false, true] {
        let exe = dir.join(format!("{release}{}", std::env::consts::EXE_SUFFIX));
        let mut build = avocet();
        build.arg("build");
        if release {
            build.args(["--release", "--verbose"]);
        }
        let out = build.arg("-o").arg(&exe).arg(&source).output().unwrap();
        assert!(out.status.success(), "{}", text(&out));
        if release {
            if text(&out).contains("LLVM -O3:") {
                assert!(!text(&out).contains("' (operation '"), "{}", text(&out));
            } else {
                assert!(
                    std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
                    "{}",
                    text(&out)
                );
            }
        }
        assert_prints(&Command::new(&exe).output().unwrap(), EXPECTED);
    }
    fs::remove_dir_all(&dir).unwrap();
}
