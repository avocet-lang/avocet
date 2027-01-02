use std::fs;
use std::process::Command;

#[test]
fn build_and_check_report_the_same_lowering_errors() {
    let root = std::env::temp_dir().join(format!("avocet_wasm_diagnostics_{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let recipe = include_str!("../../../examples/recipes/14-register-user.avo").replacen(
        "pub async fn register_user",
        "async fn register_user",
        1,
    );
    let cases = [
        ("acquire", recipe.as_str(), None, "main.avo", 1),
        (
            "cross_module",
            "use lib\npub fn main() { println(lib.bad(1)) }\n",
            Some(
                "pub fn bad(n: i64) -> i64 {\n let args = std.env.args()\n return n + args.len\n}\n",
            ),
            "lib.avo",
            1,
        ),
        (
            "multiple",
            "fn first(n: i64) -> i64 { let xs = std.env.args()\n return n + xs.len }\nfn second(n: i64) -> i64 { let xs = std.env.args()\n return n + xs.len }\npub fn main() { println(first(1) + second(2)) }\n",
            None,
            "main.avo",
            2,
        ),
        (
            "db",
            "fn private() { let db = std.db.sqlite(\":memory:\", 1) }\npub fn main() { private() }\n",
            None,
            "main.avo",
            1,
        ),
        (
            "verify",
            "fn read() -> i64 { let args = std.env.args()\n return args.len }\npub fn main() { println(read()) }\n",
            None,
            "main.avo",
            1,
        ),
        (
            "async",
            "async fn private() { await task.sleep_ms(1) }\nasync fn main() { await private() }\n",
            None,
            "main.avo",
            1,
        ),
    ];
    for (name, source, lib, expected_file, count) in cases {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("main.avo");
        fs::write(&path, source).unwrap();
        if let Some(lib) = lib {
            fs::write(dir.join("lib.avo"), lib).unwrap();
        }
        for format in ["human", "ai-json"] {
            let run = |command| {
                Command::new(env!("CARGO_BIN_EXE_avocet"))
                    .args([
                        command,
                        "--target",
                        "wasm32-wasip2",
                        "--error-format",
                        format,
                    ])
                    .arg(&path)
                    .output()
                    .unwrap()
            };
            let check = run("check");
            let build = run("build");
            assert_eq!(
                check.status.code(),
                Some(1),
                "{}",
                String::from_utf8_lossy(&check.stderr)
            );
            assert_eq!(
                build.status.code(),
                check.status.code(),
                "{}",
                String::from_utf8_lossy(&build.stderr)
            );
            assert_eq!(build.stdout, check.stdout, "{name} {format}");
            assert_eq!(build.stderr, check.stderr, "{name} {format}");
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&check.stdout),
                String::from_utf8_lossy(&check.stderr)
            );
            assert!(text.contains(expected_file), "{name}: {text}");
            assert!(text.matches("E4017").count() >= count, "{name}: {text}");
            if format == "human" {
                match name {
                    "cross_module" => assert!(
                        text.contains("lib.avo:1:8") && text.contains("std.env.args"),
                        "{text}"
                    ),
                    "multiple" => {
                        assert_eq!(text.matches("error[E4017]").count(), 2, "{text}");
                        assert!(text.contains("'std.env.args' (in 'first')"), "{text}");
                        assert!(text.contains("'std.env.args' (in 'second')"), "{text}");
                        assert!(text.contains("main.avo:1:4"), "{text}");
                        assert!(text.contains("main.avo:3:4"), "{text}");
                    }
                    "verify" => assert!(
                        text.contains("main.avo:1:4") && text.contains("std.env.args"),
                        "{text}"
                    ),
                    "db" => assert!(text.contains("main.avo:1:4"), "{text}"),
                    "acquire" => assert!(text.contains("main.avo:3:10"), "{text}"),
                    "async" => assert!(text.contains("main.avo:1:10"), "{text}"),
                    _ => unreachable!(),
                }
            }
            if format == "ai-json" {
                let _: serde_json::Value =
                    serde_json::from_slice(&check.stdout).expect("valid AI-JSON");
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn output_errors_keep_their_non_diagnostic_status_and_format() {
    let root =
        std::env::temp_dir().join(format!("avocet_wasm_output_error_{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let path = root.join("main.avo");
    fs::write(&path, "pub fn main() {}\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args([
            "build",
            "--target",
            "wasm32-wasip2",
            "--error-format",
            "ai-json",
            "-o",
        ])
        .arg(&root)
        .arg(path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("error: failed to write WASM binary"));
    assert!(output.stdout.is_empty());
    fs::remove_dir_all(root).unwrap();
}
