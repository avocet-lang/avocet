use std::{fs, path::Path, process::Command};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

#[test]
fn check_and_build_use_the_explicit_c_header_target() {
    let dir = std::env::temp_dir().join(format!("avocet_ffi_target_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let header = dir.join("platform.h");
    let source = dir.join("main.avo");
    fs::write(
        &header,
        "#ifdef _WIN32\nint32_t windows_only(void);\n#else\nint32_t linux_only(void);\n#endif\n",
    )
    .unwrap();
    fs::write(
        &source,
        "use c \"platform.h\" as platform\nfn main() { println(platform.windows_only()) }\n",
    )
    .unwrap();

    let windows = avocet()
        .args(["check", "--target", "x86_64-pc-windows-msvc"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        windows.status.success(),
        "{}",
        String::from_utf8_lossy(&windows.stderr)
    );
    let linux = avocet()
        .args(["check", "--target", "x86_64-unknown-linux-gnu"])
        .arg(&source)
        .output()
        .unwrap();
    assert!(!linux.status.success());
    let linux_report = format!(
        "{}{}",
        String::from_utf8_lossy(&linux.stdout),
        String::from_utf8_lossy(&linux.stderr)
    );
    assert!(linux_report.contains("windows_only"), "{linux_report}");

    // The imported declaration is intentionally not called here. This drives the full build
    // frontend with the target triple while avoiding a dependency on a native C library.
    fs::write(
        &source,
        "use c \"platform.h\" as platform\nfn main() { println(1) }\n",
    )
    .unwrap();
    let object = dir.join(if cfg!(windows) {
        "target.obj"
    } else {
        "target.o"
    });
    let build = avocet()
        .args([
            "build",
            "--target",
            "x86_64-unknown-linux-gnu",
            "--emit-obj",
            "-o",
        ])
        .arg(&object)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(Path::new(&object).is_file());

    fs::write(
        &header,
        "#if 1 / 0\nint32_t left(void);\n#else\nint32_t right(void);\n#endif\n",
    )
    .unwrap();
    let check = avocet().arg("check").arg(&source).output().unwrap();
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(!check.status.success());
    assert!(
        report.contains("E4002")
            && report.contains("platform.h")
            && report.contains("line 1")
            && report.contains("1 / 0"),
        "{report}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn check_projects_the_real_dlpack_header() {
    let dir = std::env::temp_dir().join(format!("avocet_ffi_dlpack_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let source_fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../avocet-ffi/tests/fixtures/dlpack.h");
    let header = dir.join("dlpack.h");
    fs::copy(source_fixture, &header).unwrap();
    let mut text = fs::read_to_string(&header).unwrap();
    text.push_str("\nint32_t avocet_dlpack_after(void);\n");
    fs::write(&header, text).unwrap();
    let source = dir.join("main.avo");
    fs::write(&source, "use c \"dlpack.h\" as dlpack\npub fn after() -> i32 { dlpack.avocet_dlpack_after() }\nfn main() {}\n").unwrap();
    let check = avocet().arg("check").arg(&source).output().unwrap();
    assert!(
        check.status.success(),
        "{}{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
    let _ = fs::remove_dir_all(dir);
}
