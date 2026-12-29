//! Every command and target rejects a private type in a public signature with the same source
//! diagnostic, before code generation, and still accepts the corrected program.
use std::{fs, path::PathBuf, process::Command};

const PRIVATE: &str = "struct P { n: i64 }\npub fn get(p: P) -> i64 { return p.n }\npub fn main() { println(\"{get(P { n: 7 })}\") }\ntest \"get\" { assert get(P { n: 7 }) == 7 }\n";

fn avocet(args: &[&str], file: &PathBuf) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(args)
        .arg(file)
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr),
    )
}

fn case(name: &str, source: &str) -> (PathBuf, PathBuf) {
    let dir =
        std::env::temp_dir().join(format!("avocet_private_sig_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("api.avo");
    fs::write(&file, source).unwrap();
    (dir, file)
}

#[test]
fn every_command_and_target_reports_the_private_type() {
    let (dir, file) = case("bad", PRIVATE);
    let out = dir.join("out.bin");
    let out = out.to_str().unwrap();
    for args in [
        &["check"][..],
        &["check", "--target", "wasm32-wasip2"],
        &["build", "-o", out],
        &["build", "--release", "-o", out],
        &["build", "--target", "wasm32-wasip2", "-o", out],
        &["run"],
        &["run", "--release"],
        &["test"],
    ] {
        let (ok, text) = avocet(args, &file);
        assert!(!ok, "{args:?}: {text}");
        assert_eq!(text.matches("error[").count(), 1, "{args:?}: {text}");
        assert!(text.contains("error[E4028]"), "{args:?}: {text}");
        assert!(text.contains("api.avo:2:15"), "{args:?}: {text}");
        assert!(text.contains("pub struct P"), "{args:?}: {text}");
        assert!(!text.contains("WIT"), "{args:?}: {text}");
        assert!(!dir.join("out.bin").exists(), "{args:?}");
    }

    let (ok, text) = avocet(&["check", "--error-format", "ai-json"], &file);
    let report: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(!ok);
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{report}");
    assert_eq!(diagnostics[0]["code"], "E4028");
    assert_eq!(diagnostics[0]["spans"][0]["line"], 2);
    assert_eq!(diagnostics[0]["spans"][1]["line"], 1);
    assert_eq!(diagnostics[0]["patches"].as_array().unwrap().len(), 2);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_public_type_works_on_every_target() {
    let (dir, file) = case(
        "good",
        &PRIVATE.replacen("struct P { n", "pub struct P { pub n", 1),
    );
    for args in [&["run"][..], &["run", "--release"]] {
        let (ok, text) = avocet(args, &file);
        assert!(ok && text.trim() == "7", "{args:?}: {text}");
    }
    let exe = dir.join(format!("api{}", std::env::consts::EXE_SUFFIX));
    let (ok, text) = avocet(&["build", "-o", exe.to_str().unwrap()], &file);
    assert!(ok, "{text}");
    assert_eq!(
        Command::new(&exe).output().unwrap().stdout.trim_ascii(),
        b"7"
    );
    for args in [&["test"][..], &["check", "--target", "wasm32-wasip2"]] {
        let (ok, text) = avocet(args, &file);
        assert!(ok, "{args:?}: {text}");
    }
    fs::remove_dir_all(dir).unwrap();
}
