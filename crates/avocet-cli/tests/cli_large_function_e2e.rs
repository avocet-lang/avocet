//! `W7001`: every compiling command reports a very large function and still succeeds.

use std::fs;
use std::process::Command;

#[test]
fn a_very_large_function_warns_in_every_command() {
    let dir = std::env::temp_dir().join(format!("avocet_large_function_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let src = dir.join("large.avo");
    let body = "    t += 1\n".repeat(avocet_mir::LARGE_FUNCTION_INSTS);
    fs::write(
        &src,
        format!(
            "fn long(n: i64) -> i64 {{\n    let mut t = n\n{body}    return t\n}}\n\n\
             fn main() {{\n    println(\"{{long(1)}}\")\n}}\n"
        ),
    )
    .unwrap();
    let run = |args: &[&str]| -> (String, String) {
        let output = Command::new(env!("CARGO_BIN_EXE_avocet"))
            .args(args)
            .arg(&src)
            .output()
            .expect("run avocet");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{args:?}:\n{stdout}\n{stderr}");
        (stdout, stderr)
    };
    let warns = |text: &str| text.contains("W7001") && text.contains("'long' is very large");

    let (stdout, _) = run(&["check"]);
    assert!(warns(&stdout), "{stdout}");

    let (stdout, _) = run(&["check", "--error-format=ai-json"]);
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["status"], "ok");
    assert_eq!(report["diagnostics"][0]["code"], "W7001");
    assert_eq!(report["diagnostics"][0]["severity"], "warning");

    // The warning changes neither the program nor where its output goes.
    let (stdout, stderr) = run(&["run"]);
    assert_eq!(
        stdout.trim(),
        (avocet_mir::LARGE_FUNCTION_INSTS + 1).to_string()
    );
    assert!(warns(&stderr), "{stderr}");
    let _ = fs::remove_dir_all(&dir);
}
