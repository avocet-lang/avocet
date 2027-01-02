//! Week 94 (LLVM-1, LLVM-2, LLVM-3): Release builds compile the functions of every module of a
//! workspace with LLVM, and records, enums and lists of one-word values.
//!
//! - Each module of a workspace gets its own LLVM object; the functions LLVM compiles call
//!   functions and methods of other modules through the module ABI, and all objects link into
//!   one executable with the Cranelift objects.
//! - Enum constructors, copy-on-write of a shared record, stack records, field writes, `[str]`
//!   and record lists, and a binding a second `match` shadows compile to LLVM: the
//!   `tests/llvm_values/records_enums.avo` fixture builds with no function left to Cranelift and
//!   prints what the Debug build prints.
//! - A module's records may hold records of modules it does not import
//!   (`tests/workspaces/llvm_transitive_records`).

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn text(out: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_week94_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn exe(dir: &Path, name: &str) -> PathBuf {
    dir.join(if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    })
}

fn build_with_env(
    args: &[&std::ffi::OsStr],
    release: bool,
    cranelift_fns: Option<&str>,
    dest: &Path,
) -> Output {
    let mut cmd = avocet();
    cmd.arg("build");
    if release {
        cmd.arg("--release");
    }
    if let Some(fns) = cranelift_fns {
        cmd.env("AVOCET_TEST_CRANELIFT_FNS", fns);
    }
    let out = cmd.arg("-o").arg(dest).args(args).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    out
}

/// Builds `args` in Debug, or in Release with `--release`, and returns the build output.
fn build(args: &[&std::ffi::OsStr], release: bool, dest: &Path) -> Output {
    build_with_env(args, release, None, dest)
}

/// Whether the Release build used LLVM; without an LLVM compiler it must not be required.
fn used_llvm(out: &Output) -> bool {
    if stdout(out).contains("LLVM -O3:") {
        return true;
    }
    assert!(
        std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
        "{}",
        text(out)
    );
    false
}

fn run(path: &Path) -> Output {
    let out = Command::new(path).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    out
}

/// `(k, n)` of the `llvm-fns=k/n` build summary.
fn llvm_fns(out: &Output) -> (usize, usize) {
    let summary = stdout(out);
    let counts = summary
        .split("llvm-fns=")
        .nth(1)
        .and_then(|rest| rest.split([']', '\n']).next())
        .unwrap_or_else(|| panic!("{}", text(out)));
    let (k, n) = counts.split_once('/').unwrap();
    (k.parse().unwrap(), n.parse().unwrap())
}

#[test]
fn workspace_release_compiles_every_module_with_llvm_and_matches_debug() {
    let dir = scratch("workspace");
    let manifest = repo().join("tests/workspaces/remediation_r2_modules/Avocet.toml");
    let args = ["--manifest-path".as_ref(), manifest.as_os_str()];
    let debug_exe = exe(&dir, "ws_debug");
    build(&args, false, &debug_exe);
    let expected = stdout(&run(&debug_exe));
    assert_eq!(expected, "15890000\n");

    let release_exe = exe(&dir, "ws_release");
    let ir = dir.join("ws.ll");
    let mut release_args = args.to_vec();
    release_args.extend(["--emit-llvm-ir".as_ref(), ir.as_os_str()]);
    let out = build(&release_args, true, &release_exe);
    if used_llvm(&out) {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("leaves"), "{}", text(&out));
        assert_eq!(llvm_fns(&out), (8, 8), "{}", text(&out));
        // Each module's LLVM IR, with the module ABI symbols it exports and imports.
        let ir = fs::read_to_string(&ir).unwrap();
        assert!(ir.contains("; ---- module geo ----"), "{ir}");
        assert!(ir.contains("; ---- module app ----"), "{ir}");
        assert!(ir.contains("avocet_mod_67656f_fn_label"), "{ir}");
        assert_eq!(stdout(&run(&release_exe)), expected);
    }
    let _ = fs::remove_dir_all(&dir);
}

/// `app` imports `cell` but not `style`, whose record `cell.Cell` holds: each module sees every
/// other module's records, as Cranelift's workspace build does, so `app.Session` lays out and
/// every function compiles with LLVM.
#[test]
fn records_of_modules_a_module_does_not_import_compile_with_llvm() {
    let dir = scratch("transitive");
    let manifest = repo().join("tests/workspaces/llvm_transitive_records/Avocet.toml");
    let args = ["--manifest-path".as_ref(), manifest.as_os_str()];
    let debug_exe = exe(&dir, "tr_debug");
    build(&args, false, &debug_exe);
    let expected = stdout(&run(&debug_exe));
    assert_eq!(expected, "3\ndemo** 2 3 c0 demo\ndemo 0 3 c0 demo\n");

    let release_exe = exe(&dir, "tr_release");
    let out = build(&args, true, &release_exe);
    if used_llvm(&out) {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("leaves"), "{}", text(&out));
        assert_eq!(llvm_fns(&out), (6, 6), "{}", text(&out));
        assert_eq!(stdout(&run(&release_exe)), expected);
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn maps_cross_cranelift_and_llvm_workspace_module_boundaries_both_ways() {
    let dir = scratch("map_mixed");
    let manifest = repo().join("tests/workspaces/map_mixed/Avocet.toml");
    let args = ["--manifest-path".as_ref(), manifest.as_os_str()];
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .args(args)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));

    let debug_exe = exe(&dir, "map_debug");
    build(&args, false, &debug_exe);
    let expected = stdout(&run(&debug_exe));
    assert_eq!(expected, "42\n");

    let release_exe = exe(&dir, "map_release");
    let mut release_args = args.to_vec();
    release_args.push("--allow-cranelift-fallback".as_ref());
    let out = build_with_env(
        &release_args,
        true,
        Some("producer.make,producer.read"),
        &release_exe,
    );
    if used_llvm(&out) {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("producer.make") && stderr.contains("producer.read"),
            "{}",
            text(&out)
        );
        assert_eq!(llvm_fns(&out), (11, 13), "{}", text(&out));
        assert!(stdout(&out).contains("llvm-modules=2/3"), "{}", text(&out));
        assert_eq!(stdout(&run(&release_exe)), expected);
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn narrow_maps_cross_mixed_workspace_modules() {
    let dir = scratch("map_narrow_mixed");
    let manifest = repo().join("tests/workspaces/map_narrow_mixed/Avocet.toml");
    let args = ["--manifest-path".as_ref(), manifest.as_os_str()];
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .args(args)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));
    let debug_exe = exe(&dir, "narrow_debug");
    build(&args, false, &debug_exe);
    let expected = "true\ntrue\ntrue\ntrue\n";
    assert_eq!(stdout(&run(&debug_exe)), expected);
    let release_exe = exe(&dir, "narrow_release");
    let mut release_args = args.to_vec();
    release_args.push("--allow-cranelift-fallback".as_ref());
    release_args.push("--verbose".as_ref());
    let clif = "producer.make_bool,producer.check_bool,producer.make_float,producer.check_float";
    let out = build_with_env(&release_args, true, Some(clif), &release_exe);
    if used_llvm(&out) {
        let stderr = String::from_utf8_lossy(&out.stderr);
        for name in [
            "producer.make_bool",
            "producer.check_bool",
            "producer.make_float",
            "producer.check_float",
        ] {
            assert!(stderr.contains(name), "{}", text(&out));
        }
        assert_eq!(llvm_fns(&out), (5, 9), "{}", text(&out));
        assert!(stdout(&out).contains("llvm-modules=2/3"), "{}", text(&out));
        assert_eq!(stdout(&run(&release_exe)), expected);
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn old_map_layout_workspace_caches_are_rebuilt() {
    use avocet_codegen_cranelift::object_cache::{read_pack, write_pack};

    let dir = scratch("old_map_layout_cache");
    let fixture = repo().join("tests/workspaces/map_narrow_mixed");
    let ws = dir.join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::copy(fixture.join("Avocet.toml"), ws.join("Avocet.toml")).unwrap();
    for package in ["producer", "consumer", "app"] {
        fs::create_dir_all(ws.join(package).join("src")).unwrap();
        fs::copy(
            fixture.join(package).join("Avocet.toml"),
            ws.join(package).join("Avocet.toml"),
        )
        .unwrap();
        let source = if package == "app" {
            "main.avo"
        } else {
            "lib.avo"
        };
        fs::copy(
            fixture.join(package).join("src").join(source),
            ws.join(package).join("src").join(source),
        )
        .unwrap();
    }
    let manifest = ws.join("Avocet.toml");
    let args = [
        "--manifest-path".as_ref(),
        manifest.as_os_str(),
        "--allow-cranelift-fallback".as_ref(),
    ];
    let clif = "producer.make_bool,producer.check_bool,producer.make_float,producer.check_float";
    let first = build_with_env(&args, true, Some(clif), &exe(&dir, "first"));
    if !used_llvm(&first) {
        let _ = fs::remove_dir_all(dir);
        return;
    }
    // ADR-0026: a cached build written with `--allow-cranelift-fallback` must never satisfy a
    // subsequent strict `--release` build without the flag.
    let strict = avocet()
        .env("AVOCET_TEST_CRANELIFT_FNS", clif)
        .args(["build", "--release", "-o"])
        .arg(exe(&dir, "first"))
        .arg("--manifest-path")
        .arg(&manifest)
        .output()
        .unwrap();
    assert_eq!(strict.status.code(), Some(2), "{}", text(&strict));
    assert!(
        String::from_utf8_lossy(&strict.stderr).contains("--allow-cranelift-fallback"),
        "{}",
        text(&strict)
    );
    for (folder, current, old) in [
        (
            "cranelift-objects",
            "avocet-cranelift-functions-closure-env-v8",
            "avocet-cranelift-functions-pool-descriptor-v6",
        ),
        (
            "llvm-objects",
            "avocet-llvm-object-v8-closure-env",
            "avocet-llvm-object-v7-pool-descriptor",
        ),
    ] {
        let cache_dir = ws.join("target/release").join(folder);
        let mut rewritten = 0;
        for entry in fs::read_dir(cache_dir).unwrap() {
            let path = entry.unwrap().path();
            let bytes = fs::read(&path).unwrap();
            let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
            let identity = std::str::from_utf8(&bytes[16..16 + len]).unwrap();
            assert!(identity.starts_with(current), "{identity}");
            let entries = read_pack(&path, identity);
            let old_identity = identity.replacen(current, old, 1);
            assert!(write_pack(
                &path,
                &old_identity,
                entries
                    .iter()
                    .map(|(key, value)| (key.as_slice(), value.as_slice()))
            ));
            rewritten += 1;
        }
        assert!(rewritten > 0, "{folder}");
    }
    let output = exe(&dir, "second");
    let second = build(&args, true, &output);
    assert_eq!(llvm_cache(&second).0, 0, "{}", text(&second));
    assert!(
        stdout(&second).contains("cranelift-cache=0/"),
        "{}",
        text(&second)
    );
    assert_eq!(stdout(&run(&output)), "true\ntrue\ntrue\ntrue\n");
    let _ = fs::remove_dir_all(dir);
}

/// `(k, m)` of the `llvm-cache=k/m` build summary: LLVM objects reused from the cache.
fn llvm_cache(out: &Output) -> (usize, usize) {
    let summary = stdout(out);
    let counts = summary
        .split("llvm-cache=")
        .nth(1)
        .and_then(|rest| rest.split([',', '\n']).next())
        .unwrap_or_else(|| panic!("{}", text(out)));
    let (k, m) = counts.split_once('/').unwrap();
    (k.parse().unwrap(), m.parse().unwrap())
}

/// A workspace Release build keeps each module's LLVM object in `target/release/llvm-objects`
/// and reuses the objects of modules whose LLVM IR did not change.
#[test]
fn workspace_release_reuses_llvm_objects_of_unchanged_modules() {
    let dir = scratch("llvm_cache");
    let fixture = repo().join("tests/workspaces/llvm_transitive_records");
    let ws = dir.join("ws");
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::copy(fixture.join("Avocet.toml"), ws.join("Avocet.toml")).unwrap();
    for entry in fs::read_dir(fixture.join("src")).unwrap() {
        let path = entry.unwrap().path();
        fs::copy(&path, ws.join("src").join(path.file_name().unwrap())).unwrap();
    }
    let manifest = ws.join("Avocet.toml");
    let args = ["--manifest-path".as_ref(), manifest.as_os_str()];

    let first = build(&args, true, &exe(&dir, "first"));
    if !used_llvm(&first) {
        let _ = fs::remove_dir_all(&dir);
        return;
    }
    let (reused, modules) = llvm_cache(&first);
    assert_eq!(reused, 0, "{}", text(&first));
    assert!(ws.join("target/release/llvm-objects").is_dir());

    // Another output misses the build cache, but every LLVM object is reused.
    let second_exe = exe(&dir, "second");
    let second = build(&args, true, &second_exe);
    assert_eq!(llvm_cache(&second), (modules, modules), "{}", text(&second));
    assert_eq!(
        stdout(&run(&second_exe)),
        "3\ndemo** 2 3 c0 demo\ndemo 0 3 c0 demo\n"
    );

    // Only the changed module is compiled again, and the program has the change.
    let main = ws.join("src/main.avo");
    let source = fs::read_to_string(&main).unwrap().replace(
        "println(app.width(session))",
        "println(app.width(session) + 1)",
    );
    fs::write(&main, source).unwrap();
    let third_exe = exe(&dir, "third");
    let third = build(&args, true, &third_exe);
    assert_eq!(
        llvm_cache(&third),
        (modules - 1, modules),
        "{}",
        text(&third)
    );
    assert!(stdout(&run(&third_exe)).starts_with("4\n"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn record_and_enum_fixture_compiles_every_function_with_llvm_and_matches_debug() {
    let dir = scratch("records");
    let source = repo().join("tests/llvm_values/records_enums.avo");
    let args = [source.as_os_str()];
    let expected = "area 64\ntags 1 11 t\nabcdef:3:cde\npairs 506390\nshadowed 3410\n";
    let debug_exe = exe(&dir, "re_debug");
    build(&args, false, &debug_exe);
    assert_eq!(stdout(&run(&debug_exe)), expected);

    let release_exe = exe(&dir, "re_release");
    let out = build(&args, true, &release_exe);
    if used_llvm(&out) {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("leaves"), "{}", text(&out));
        assert_eq!(llvm_fns(&out), (7, 7), "{}", text(&out));
        assert_eq!(stdout(&run(&release_exe)), expected);
    }
    let _ = fs::remove_dir_all(&dir);
}
