//! `T?` and `Result<T, E>` boxes are owned apart from their payload: a `Duration` payload needs
//! no reference count, but its box is released once in every native backend.

use std::{fs, path::PathBuf, process::Command};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("tests/ui/pass/optional_time_values.avo")
}

fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "avocet_optional_time_{name}_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

fn text(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
    .replace("\r\n", "\n")
}

#[test]
fn boxed_time_values_pass_the_strict_audit_and_match_in_every_backend() {
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(fixture())
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    assert!(text(&jit).contains("6 passed; 0 failed"), "{}", text(&jit));

    let dir = scratch("backends");
    for (profile, flags) in [
        ("debug", &["--verbose"][..]),
        ("release", &["--release", "--verbose"][..]),
    ] {
        let exe = dir.join(format!("{profile}{}", std::env::consts::EXE_SUFFIX));
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&exe)
            .arg(fixture())
            .output()
            .unwrap();
        assert!(build.status.success(), "{profile}: {}", text(&build));
        let run = Command::new(&exe).output().unwrap();
        assert!(run.status.success(), "{profile}: {}", text(&run));
        assert_eq!(text(&run), "749\n", "{profile}");
        if profile == "release" {
            let summary = text(&build);
            let llvm_used = summary.contains("LLVM -O3:");
            assert!(
                llvm_used || std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
                "{summary}"
            );
            // `replace` stores both optionals into record fields; only functions that call a
            // `std.time` constructor or method stay on Cranelift.
            for function in ["replace", "echo_timeout"] {
                assert!(
                    !llvm_used || !summary.contains(&format!("'{function}' (")),
                    "{function} left LLVM: {summary}"
                );
            }
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

/// The box a comparison allocates and the one a field assignment displaces are separate owners.
#[test]
fn comparison_temporaries_are_dropped_in_mir() {
    let dump = avocet()
        .args(["check", "--dump-mir"])
        .arg(fixture())
        .output()
        .unwrap();
    assert!(dump.status.success(), "{}", text(&dump));
    let dump = text(&dump);
    let body = dump
        .split("fn test \"comparison temporaries are released\"")
        .nth(1)
        .and_then(|body| body.split("\n}\n").next())
        .unwrap();
    // `Duration?` compares through its generated equality function (DESIGN-FE-003), which
    // borrows both operands; the temporary is released after the call.
    let compared = body.find("_t4 = __eq$opt_std_time_Duration$").expect(body);
    assert!(
        body[compared..]
            .lines()
            .next()
            .unwrap()
            .ends_with("(limit, _t3)"),
        "{body}"
    );
    let dropped = body.find("drop(_t3)").expect(body);
    assert!(compared < dropped, "{body}");
    assert_eq!(body.matches("drop(_t3)").count(), 1, "{body}");
    assert_eq!(body.matches("drop(limit)").count(), 1, "{body}");
}

/// `Duration?` and enum optionals are boxed variants in the shared Map value plan, so a Map
/// stores, copies and releases them (0.1.5-w2, P3).
#[test]
fn maps_of_optional_durations_and_enums_run() {
    let dir = scratch("maps");
    for (name, ty, value) in [
        ("duration", "time.Duration?", "Some(time.ms(1))"),
        ("enum", "Msg?", "Some(Msg.Quit)"),
    ] {
        let source = dir.join(format!("{name}.avo"));
        fs::write(
            &source,
            format!(
                "use std.time\nenum Msg {{ Quit, Set(i64) }}\nfn size() -> i64 {{\n    let m: {{str: {ty}}} = {{\"a\": {value}}}\n    let snapshot = m\n    return m.len + snapshot.len\n}}\npub fn main() {{ println(\"{{size()}} {{time.ms(1)}}\") }}\n"
            ),
        )
        .unwrap();
        let run = avocet()
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .arg("run")
            .arg(&source)
            .output()
            .unwrap();
        assert!(run.status.success(), "{name}: {}", text(&run));
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"),
            "2 1ms\n",
            "{name}: {}",
            text(&run)
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
