//! Week 90 (NAT-1..4): a package's `[native]` table carries its C library to every dependent
//! application, so `check`, `test`, `run` and `build` need no `-I` / `-l` / `-L` flags.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn text(out: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_week90_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn compiler() -> Option<&'static str> {
    let compiler = if cfg!(windows) { "gcc" } else { "cc" };
    let found = Command::new(compiler)
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    if !found {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_NATIVE").is_none(),
            "missing C compiler"
        );
        return None;
    }
    Some(compiler)
}

/// The library file name of `mathximpl` on this platform, and its directory in `sys`.
fn shared_library() -> (&'static str, &'static str) {
    if cfg!(windows) {
        ("bin", "mathximpl.dll")
    } else if cfg!(target_os = "macos") {
        ("lib", "libmathximpl.dylib")
    } else {
        ("lib", "libmathximpl.so")
    }
}

/// Builds `sys/`: header `mathx.h`, whose implied library `mathx` does not exist, and the
/// library `mathximpl` that its `[native] libs` name instead.
fn write_sys(root: &Path, compiler: &str, answer: i64) {
    let sys = root.join("sys");
    let header = "#include <stdint.h>\nint64_t mathx_add(int64_t a, int64_t b);\n";
    write(&sys.join("include/mathx.h"), header);
    let c_source = sys.join("csrc/mathx.c");
    write(
        &c_source,
        &format!(
            "{header}\n#ifdef _WIN32\n__declspec(dllexport)\n#endif\nint64_t mathx_add(int64_t a, int64_t b) {{ return a + b + {answer} - 42; }}\n"
        ),
    );
    let (dir, file) = shared_library();
    fs::create_dir_all(sys.join(dir)).unwrap();
    fs::create_dir_all(sys.join("lib")).unwrap();
    let mut cc = Command::new(compiler);
    if cfg!(windows) {
        cc.arg("-shared").arg(format!(
            "-Wl,--out-implib,{}",
            sys.join("lib/mathximpl.lib").display()
        ));
    } else if cfg!(target_os = "macos") {
        cc.arg("-fPIC")
            .arg("-dynamiclib")
            .arg("-Wl,-install_name,@rpath/libmathximpl.dylib");
    } else {
        cc.arg("-fPIC").arg("-shared");
    }
    let built = cc
        .arg(&c_source)
        .arg("-o")
        .arg(sys.join(dir).join(file))
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    write(
        &sys.join("Avocet.toml"),
        "[package]\nname = \"mathx-sys\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[native]\nlibs = [\"mathximpl\"]\ninclude-dirs = [\"include\"]\nlib-dirs = [\"lib\"]\n\n[native.windows]\nruntime-files = [\"bin/mathximpl.dll\"]\n\n[native.linux]\nruntime-files = [\"lib/libmathximpl.so\"]\n\n[native.macos]\nruntime-files = [\"lib/libmathximpl.dylib\"]\n",
    );
    write(
        &sys.join("src/lib.avo"),
        "use c \"mathx.h\" as m\n\npub fn add(a: i64, b: i64) -> i64 {\n    return ffi { m.mathx_add(a, b) }\n}\n",
    );
}

/// `wrap/` wraps `sys/`; `app/` depends only on `wrap/` and has no `[native]` table.
fn write_app(root: &Path, extra_dependency: &str) {
    write(
        &root.join("wrap/Avocet.toml"),
        "[package]\nname = \"mathx\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nmathx-sys = { path = \"../sys\" }\n",
    );
    write(
        &root.join("wrap/src/lib.avo"),
        "use mathx_sys\n\npub fn add3(a: i64, b: i64, c: i64) -> i64 {\n    return mathx_sys.add(mathx_sys.add(a, b), c)\n}\n",
    );
    write(
        &root.join("app/Avocet.toml"),
        &format!(
            "[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[dependencies]\nmathx = {{ path = \"../wrap\" }}\n{extra_dependency}"
        ),
    );
    write(
        &root.join("app/src/main.avo"),
        "use mathx\n\nfn main() {\n    println(mathx.add3(1, 2, 39))\n}\n\ntest \"native dependency\" {\n    assert mathx.add3(1, 2, 3) == 6\n}\n",
    );
}

fn run(args: &[&str], manifest: &Path) -> Output {
    avocet()
        .args(args)
        .arg("--manifest-path")
        .arg(manifest)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap()
}

#[test]
fn an_application_uses_a_wrapped_c_library_without_flags() {
    let Some(compiler) = compiler() else {
        return;
    };
    let root = scratch("app");
    write_sys(&root, compiler, 42);
    write_app(&root, "");
    let manifest = root.join("app/Avocet.toml");

    let check = run(&["check"], &manifest);
    assert!(check.status.success(), "{}", text(&check));
    let test = run(&["test"], &manifest);
    assert!(test.status.success(), "{}", text(&test));
    assert!(
        String::from_utf8_lossy(&test.stdout).contains("native dependency"),
        "{}",
        text(&test)
    );
    let ran = run(&["run"], &manifest);
    assert!(ran.status.success(), "{}", text(&ran));
    assert_eq!(String::from_utf8_lossy(&ran.stdout).trim(), "42");

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_application_uses_a_wrapped_c_library_without_flags_in_built_executables() {
    let Some(compiler) = compiler() else {
        return;
    };
    let root = scratch("app_build");
    write_sys(&root, compiler, 42);
    write_app(&root, "");
    let manifest = root.join("app/Avocet.toml");

    let (_, library) = shared_library();
    for (profile, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let mut args = vec!["build"];
        args.extend_from_slice(flags);
        let built = run(&args, &manifest);
        assert!(built.status.success(), "{profile}: {}", text(&built));
        let out_dir = root.join("app/target").join(profile);
        assert!(
            out_dir.join(library).is_file(),
            "{profile}: runtime file copied"
        );
        let exe = out_dir.join(format!("calc{}", std::env::consts::EXE_SUFFIX));
        // The executable finds the copied library next to itself, with no search path set.
        let started = Command::new(&exe).output().unwrap();
        assert!(started.status.success(), "{profile}: {started:?}");
        assert_eq!(String::from_utf8_lossy(&started.stdout).trim(), "42");
    }

    // `-l` repeating a manifest library builds once; an unknown one fails with a note naming
    // each library's package.
    let repeated = run(&["build", "-l", "mathximpl"], &manifest);
    assert!(repeated.status.success(), "{}", text(&repeated));
    let unknown = run(&["build", "-l", "nosuchlib_week90"], &manifest);
    assert!(!unknown.status.success(), "{}", text(&unknown));
    let stderr = String::from_utf8_lossy(&unknown.stderr);
    assert!(
        stderr.contains("mathximpl (mathx-sys)") && stderr.contains("nosuchlib_week90 (--link)"),
        "{}",
        text(&unknown)
    );
    fs::remove_dir_all(root).unwrap();
}

/// The build cache of a `[native]` workspace is rebuilt when a header or a library changes,
/// and `run` shares it with `build`.
#[test]
fn native_workspace_build_cache_tracks_headers_and_libraries() {
    let Some(compiler) = compiler() else {
        return;
    };
    let root = scratch("cache");
    write_sys(&root, compiler, 42);
    write_app(&root, "");
    let manifest = root.join("app/Avocet.toml");
    let exe = root
        .join("app/target/debug")
        .join(format!("calc{}", std::env::consts::EXE_SUFFIX));
    let build = |expected: &str| {
        let built = run(&["build"], &manifest);
        assert!(built.status.success(), "{}", text(&built));
        assert!(
            String::from_utf8_lossy(&built.stdout).contains(expected),
            "expected {expected}: {}",
            text(&built)
        );
    };
    let started =
        || String::from_utf8_lossy(&Command::new(&exe).output().unwrap().stdout).into_owned();

    build("Built [debug]");
    build("Reused cached [debug]");

    // A header the package's sources can include changes.
    let header = root.join("sys/include/mathx.h");
    let declarations = fs::read_to_string(&header).unwrap();
    write(
        &header,
        &format!("{declarations}int64_t mathx_unused(void);\n"),
    );
    build("Built [debug]");
    build("Reused cached [debug]");

    // The library is rebuilt (each call now adds 8): the build is redone and its new runtime
    // file copied.
    write_sys(&root, compiler, 50);
    build("Built [debug]");
    assert_eq!(started().trim(), "58");

    // `run` reuses the build, and a `run` build is reused by `build`.
    let ran = run(&["run", "--verbose"], &manifest);
    assert!(ran.status.success(), "{}", text(&ran));
    assert_eq!(String::from_utf8_lossy(&ran.stdout).trim(), "58");
    assert!(
        !String::from_utf8_lossy(&ran.stderr).contains("frontend"),
        "run compiled again: {}",
        text(&ran)
    );
    write_sys(&root, compiler, 42);
    let ran = run(&["run"], &manifest);
    assert!(ran.status.success(), "{}", text(&ran));
    assert_eq!(String::from_utf8_lossy(&ran.stdout).trim(), "42");
    build("Reused cached [debug]");
    assert_eq!(started().trim(), "42");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn conflicting_runtime_files_and_escaping_paths_are_errors() {
    let Some(compiler) = compiler() else {
        return;
    };
    let root = scratch("conflict");
    write_sys(&root, compiler, 42);
    // A second package ships a library of the same name with other contents.
    let other = root.join("other");
    write_sys(&other, compiler, 7);
    let other_manifest = other.join("sys/Avocet.toml");
    let renamed = fs::read_to_string(&other_manifest)
        .unwrap()
        .replace("mathx-sys", "other-sys");
    write(&other_manifest, &renamed);
    write_app(&root, "other-sys = { path = \"../other/sys\" }\n");
    let manifest = root.join("app/Avocet.toml");
    let check = run(&["check"], &manifest);
    assert_eq!(check.status.code(), Some(2), "{}", text(&check));
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert!(
        stderr.contains("mathx-sys") && stderr.contains("other-sys"),
        "{}",
        text(&check)
    );

    // A dependency may not reach outside its own directory.
    let escaping = fs::read_to_string(root.join("sys/Avocet.toml"))
        .unwrap()
        .replace(
            "include-dirs = [\"include\"]",
            "include-dirs = [\"../app\"]",
        );
    write(&root.join("sys/Avocet.toml"), &escaping);
    write_app(&root, "");
    let check = run(&["check"], &manifest);
    assert_eq!(check.status.code(), Some(2), "{}", text(&check));
    assert!(
        String::from_utf8_lossy(&check.stderr).contains("outside package 'mathx-sys'"),
        "{}",
        text(&check)
    );
    fs::remove_dir_all(root).unwrap();
}
