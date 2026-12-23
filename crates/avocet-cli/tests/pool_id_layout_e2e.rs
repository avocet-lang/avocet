//! `Pool<T>` currently has one-word slots. Reject two-word IDs and niche optionals before
//! Cranelift reaches the runtime's i64 arena ABI, for check, JIT, Debug and Release commands.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn pools_of_two_word_ids_are_rejected_consistently() {
    let dir = std::env::temp_dir().join(format!("avocet_pool_id_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.avo");

    for (label, element) in [("id", "arena.Id<Node>"), ("optional_id", "arena.Id<Node>?")] {
        let contexts = [
            (
                "local",
                format!(
                    "pub fn main() {{\n    let pool: arena.Pool<{element}> = arena.Pool.new<{element}>()\n    println(pool.len)\n}}"
                ),
            ),
            (
                "parameter",
                format!(
                    "fn take(pool: arena.Pool<{element}>) {{ println(pool.len) }}\npub fn main() {{}}"
                ),
            ),
            (
                "return",
                format!(
                    "fn make() -> arena.Pool<{element}> {{ return arena.Pool.new<{element}>() }}\npub fn main() {{}}"
                ),
            ),
            (
                "field",
                format!(
                    "struct Holder {{ pool: arena.Pool<{element}> }}\npub fn main() {{\n    let pool: arena.Pool<{element}> = arena.Pool.new<{element}>()\n    let holder = Holder {{ pool: pool }}\n    println(holder.pool.len)\n}}"
                ),
            ),
        ];
        for (context, body) in contexts {
            let label = format!("{label}/{context}");
            fs::write(
                &source,
                format!("use std.arena\nstruct Node {{ v: i64 }}\n{body}\n"),
            )
            .unwrap();

            let mut reports = Vec::new();
            for (command, release) in [
                ("check", false),
                ("run", false),
                ("run", true),
                ("build", false),
                ("build", true),
            ] {
                let mut cmd = avocet();
                cmd.args([command, "--error-format", "ai-json"]);
                if release {
                    cmd.arg("--release");
                }
                let output = cmd.arg(&source).output().unwrap();
                assert_eq!(output.status.code(), Some(1), "{label}: {}", text(&output));
                let report: serde_json::Value = serde_json::from_slice(&output.stdout)
                    .unwrap_or_else(|e| panic!("{label}: {} ({e})", text(&output)));
                assert_eq!(
                    report["diagnostics"][0]["code"], "E4017",
                    "{label}: {report}"
                );
                reports.push(report);
            }
            assert!(
                reports.windows(2).all(|pair| pair[0] == pair[1]),
                "{label}: {reports:?}"
            );
        }
    }

    fs::remove_dir_all(Path::new(&dir)).unwrap();
}
