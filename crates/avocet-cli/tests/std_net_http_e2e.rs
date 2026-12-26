use std::process::{Command, Output};
use std::{fs, path::Path};

const IMAGE: &str = "examples/recipes/16-image-roundtrip.avo";
const DASHBOARD: &str = "examples/recipes/13-fetch-dashboard.avo";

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

fn test_program(path: &str, count: usize) {
    let output = avocet().args(["test", path]).output().unwrap();
    let text = output_text(&output);
    assert!(output.status.success(), "{path}: {text}");
    assert!(
        text.contains(&format!("{count} passed; 0 failed")),
        "{text}"
    );
}

#[test]
fn tcp_http2_and_cancellation_release_native_allocations() {
    test_program("tests/net/plain.avo", 7);
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn tls_verifies_peer_identity_and_https_negotiates_http2() {
    test_program("tests/net/tls.avo", 2);
}

#[test]
fn dashboard_fetches_two_http11_endpoints_in_parallel() {
    test_program(DASHBOARD, 1);
    for profile in [None, Some("--release")] {
        let output = avocet()
            .arg("run")
            .args(profile)
            .arg(DASHBOARD)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", output_text(&output));
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "/profile /alerts"
        );
    }
}

#[test]
fn wasip2_reports_networking_as_unavailable() {
    let binary =
        std::env::temp_dir().join(format!("avocet_week75_wasm_{}.avo", std::process::id()));
    fs::write(
        &binary,
        r#"pub async fn main() {
    let _ = await std.http.request_bytes("GET", "http://localhost/", [], [])
}
"#,
    )
    .unwrap();
    for (program, operation) in [
        (Path::new(DASHBOARD), "std.http.accept"),
        (binary.as_path(), "std.http.request_bytes"),
    ] {
        let output = avocet()
            .args(["build", "--target", "wasm32-wasip2"])
            .arg(program)
            .output()
            .unwrap();
        let text = output_text(&output);
        assert!(!output.status.success(), "{text}");
        assert!(text.contains(operation), "{text}");
        assert!(text.contains("not available on wasm32-wasip2"), "{text}");
    }
    fs::remove_file(binary).unwrap();
}

#[test]
fn image_bytes_round_trip_over_http11_and_http2() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let input = root.join("assets/avocet.png");
    let original = fs::read(&input).unwrap();
    let work = std::env::temp_dir().join(format!("avocet_week75_image_{}", std::process::id()));
    fs::create_dir(&work).unwrap();
    let destination = work.join("received.png");
    // Use forward slashes in Avocet string literals on every host.
    let path = |path: &Path| format!("{:?}", path.to_string_lossy().replace('\\', "/"));
    let runner = work.join("image-jit.avo");
    let mut source = fs::read_to_string(root.join(IMAGE)).unwrap();
    source.push_str(&format!(
        "\ntest \"image round trip in JIT\" {{\n    assert await roundtrip({}, {}, false) == Ok(())\n}}\n",
        path(&input),
        path(&destination),
    ));
    fs::write(&runner, source).unwrap();
    test_program(runner.to_str().unwrap(), 3);
    assert_eq!(fs::read(&destination).unwrap(), original);

    for (release, h2) in [(false, false), (false, true), (true, false), (true, true)] {
        fs::remove_file(&destination).unwrap();
        let mut run = avocet();
        run.arg("run");
        if release {
            run.arg("--release");
        }
        run.args([IMAGE, "--"]).arg(&input).arg(&destination);
        if h2 {
            run.arg("h2");
        }
        let output = run.output().unwrap();
        assert!(output.status.success(), "{}", output_text(&output));
        assert_eq!(fs::read(&destination).unwrap(), original);
    }

    let empty = work.join("empty.bin");
    fs::write(&empty, []).unwrap();
    let portable = work.join("portable-jit.avo");
    let mut source = fs::read_to_string(root.join("tests/wasm/week75-binary.avo")).unwrap();
    source.push_str(&format!(
        "\ntest \"portable URL and MIME rules and empty file I/O\" {{\n    assert verify_url_mime()\n    assert copy_bytes({}, {})\n    assert not copy_bytes({}, {})\n}}\n",
        path(&empty),
        path(&destination),
        path(&work.join("missing.bin")),
        path(&destination),
    ));
    fs::write(&portable, source).unwrap();
    test_program(portable.to_str().unwrap(), 1);
    assert!(fs::read(&destination).unwrap().is_empty());

    let oversized = work.join("oversized.png");
    fs::File::create(&oversized)
        .unwrap()
        .set_len(8 * 1024 * 1024 + 1)
        .unwrap();
    let output = avocet()
        .args(["run", IMAGE, "--"])
        .arg(&oversized)
        .arg(&destination)
        .output()
        .unwrap();
    assert!(!output.status.success(), "{}", output_text(&output));
    assert!(
        output_text(&output).contains("exceeds 8388608 bytes"),
        "{}",
        output_text(&output)
    );
    fs::remove_dir_all(work).unwrap();
}
