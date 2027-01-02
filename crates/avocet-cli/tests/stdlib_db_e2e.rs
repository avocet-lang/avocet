use std::path::Path;
use std::process::{Command, Output};

mod support;

const RECIPE: &str = "examples/recipes/14-register-user.avo";

fn avocet() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
    command.current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    command.env("AVOCET_STRICT_ALLOC_AUDIT", "1");
    command
}

fn output_text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn test_program(path: &str) {
    let output = avocet().args(["test", path]).output().unwrap();
    let text = output_text(&output);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("1 passed; 0 failed"), "{text}");
}

#[test]
fn sqlite_register_user_in_jit_and_native_builds() {
    test_program(RECIPE);
    for release in [None, Some("--release")] {
        let output = avocet()
            .arg("run")
            .args(release)
            .arg(RECIPE)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", output_text(&output));
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "registered user 1"
        );
    }
}

#[test]
fn postgres_register_user_when_configured() {
    if std::env::var_os("AVOCET_TEST_POSTGRES_URL").is_none() {
        support::missing_dependency("AVOCET_TEST_POSTGRES_URL is unset");
        return;
    }
    test_program("tests/db/postgres.avo");
}

#[test]
fn wasip2_reports_database_access_as_unavailable() {
    let build = |path: &Path| {
        let output = avocet()
            .args(["build", "--target", "wasm32-wasip2"])
            .arg(path)
            .output()
            .unwrap();
        let text = output_text(&output);
        assert!(!output.status.success(), "{text}");
        text
    };
    // A public signature is checked first: the component interface cannot carry a pool.
    let text = build(Path::new(RECIPE));
    assert!(
        text.contains("error[E4017]")
            && text.contains("WIT export 'register_user' uses type 'std.db.Pool'")
            && text.contains("14-register-user.avo:3:14"),
        "{text}"
    );

    // Without that export, the database calls in the bodies are reported.
    let recipe = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(RECIPE);
    let source = std::fs::read_to_string(recipe).unwrap();
    let private = source.replacen("pub async fn register_user", "async fn register_user", 1);
    assert_ne!(private, source);
    let path = std::env::temp_dir().join(format!("avocet_std_db_wasm_{}.avo", std::process::id()));
    std::fs::write(&path, private).unwrap();
    let text = build(&path);
    std::fs::remove_file(path).unwrap();
    assert!(
        text.contains("'std.db.acquire', 'std.db.begin', 'std.db.release', 'std.db.insert', 'std.db.commit' (in 'register_user') are not available on wasm32-wasip2 yet")
            && text.contains(".avo:3:10"),
        "{text}"
    );
}
