#![cfg(feature = "mlir")]

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn assert_ok(output: &std::process::Output) {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn normal_program() -> String {
    let mut code = String::new();
    let types = [
        "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64",
    ];
    for ty in types {
        code.push_str(&format!("struct R_{ty} {{ n: {ty}, p: ({ty}, i64) }}\n"));
        code.push_str(&format!(
            r#"
fn case_{ty}() {{
    let mut local = {ty}(1)
    local += {ty}(1)
    assert local == {ty}(2)
    let mut tuple = ({ty}(1), 0)
    tuple.0 += {ty}(1)
    assert tuple.0 == {ty}(2)
    let mut rec = R_{ty} {{ n: {ty}(1), p: ({ty}(1), 0) }}
    rec.n += {ty}(1)
    rec.p.0 += {ty}(1)
    assert rec.n == {ty}(2)
    assert rec.p.0 == {ty}(2)
    let mut nested = (({ty}(1), 0), 0)
    (nested.0).0 += {ty}(1)
    assert (nested.0).0 == {ty}(2)
    let mut tuple_rec = (R_{ty} {{ n: {ty}(1), p: ({ty}(1), 0) }}, 0)
    tuple_rec.0.n += {ty}(1)
    assert tuple_rec.0.n == {ty}(2)
    let mut list = [({ty}(1), 0)]
    list[0].0 += {ty}(1)
    assert list[0].0 == {ty}(2)
"#
        ));
        if let Some(big) = match ty {
            "f32" => Some("3.0e38"),
            "f64" => Some("1.0e308"),
            _ => None,
        } {
            code.push_str(&format!(
                r#"
    let big = {ty}({big})
    let mut a = big
    let mut b = (big, 0)
    let mut c = R_{ty} {{ n: big, p: (big, 0) }}
    let mut d = ((big, 0), 0)
    let mut e = (R_{ty} {{ n: big, p: (big, 0) }}, 0)
    let mut f = [(big, 0)]
    a += big
    b.0 += big
    c.n += big
    c.p.0 += big
    (d.0).0 += big
    e.0.n += big
    f[0].0 += big
    assert a > big and a == a + a
    assert b.0 > big and b.0 == b.0 + b.0
    assert c.n > big and c.n == c.n + c.n
    assert c.p.0 > big and c.p.0 == c.p.0 + c.p.0
    assert (d.0).0 > big and (d.0).0 == (d.0).0 + (d.0).0
    assert e.0.n > big and e.0.n == e.0.n + e.0.n
    assert f[0].0 > big and f[0].0 == f[0].0 + f[0].0
"#
            ));
        }
        code.push_str("}\n");
    }
    code.push_str("fn all_cases() {\n");
    for ty in types {
        code.push_str(&format!("    case_{ty}()\n"));
    }
    code.push_str("}\ntest \"numeric matrix\" { all_cases() }\npub fn main() {\n    all_cases()\n    println(\"ok\")\n}\n");
    code
}

fn build(source: &Path, out: &Path, flags: &[&str]) {
    let output = avocet()
        .arg("build")
        .args(flags)
        .arg("-o")
        .arg(out)
        .arg(source)
        .output()
        .unwrap();
    assert_ok(&output);
    if flags.contains(&"--release") {
        let summary = String::from_utf8_lossy(&output.stdout);
        let counts = summary
            .split("llvm-fns=")
            .nth(1)
            .and_then(|s| s.split([']', '\n']).next())
            .expect("LLVM summary");
        let (actual, total) = counts.split_once('/').unwrap();
        assert_eq!(actual, total, "{summary}");
    }
}

#[test]
fn all_numeric_targets_and_projection_shapes_match() {
    let program = normal_program();
    let source = avocet_diag::SourceFile::new("typed_numeric_matrix.avo", &program);
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let mir = avocet_mir::lower_and_check(&source, &hir.program);
    assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
    assert!(mir.program.dump_cfg().contains("numeric_convert<u8>"));

    let dir = std::env::temp_dir().join(format!("avocet_typed_numeric_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("matrix.avo");
    fs::write(&file, program).unwrap();
    let jit = avocet().arg("test").arg(&file).output().unwrap();
    assert_ok(&jit);
    for (name, flags) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        build(&file, &exe, flags);
        let run = Command::new(exe).output().unwrap();
        assert_ok(&run);
        assert_eq!(run.stdout, b"ok\n");
    }
    let wasm = dir.join("matrix.wasm");
    build(&file, &wasm, &["--target=wasm32-wasip2"]);
    let run = Command::new("wasmtime")
        .args([
            "run",
            "-C",
            "cache=n",
            "--invoke",
            "wasi:cli/run.run@0.2.3()",
        ])
        .arg(wasm.with_extension("component.wasm"))
        .output()
        .unwrap();
    assert_ok(&run);
    assert_eq!(run.stdout, b"ok\nok\n");
    fs::remove_dir_all(dir).unwrap();
}

fn overflow_program() -> (String, Vec<String>) {
    let mut program = String::new();
    let mut names = Vec::new();
    for (ty, max) in [
        ("i8", "127"),
        ("i16", "32767"),
        ("i32", "2147483647"),
        ("i64", "9223372036854775807"),
        ("u8", "255"),
        ("u16", "65535"),
        ("u32", "4294967295"),
        ("u64", "18446744073709551615"),
    ] {
        program.push_str(&format!("struct O_{ty} {{ n: {ty}, p: ({ty}, i64) }}\nfn max_{ty}() -> {ty} {{ return {max} }}\n"));
        for (shape, init, place) in [
            ("local", format!("let mut v = max_{ty}()"), "v"),
            ("tuple", format!("let mut v = (max_{ty}(), 0)"), "v.0"),
            (
                "record",
                format!("let mut v = O_{ty} {{ n: max_{ty}(), p: ({ty}(1), 0) }}"),
                "v.n",
            ),
            (
                "record_tuple",
                format!("let mut v = O_{ty} {{ n: {ty}(1), p: (max_{ty}(), 0) }}"),
                "v.p.0",
            ),
            (
                "nested_tuple",
                format!("let mut v = ((max_{ty}(), 0), 0)"),
                "(v.0).0",
            ),
            (
                "tuple_record",
                format!("let mut v = (O_{ty} {{ n: max_{ty}(), p: ({ty}(1), 0) }}, 0)"),
                "v.0.n",
            ),
            (
                "list_tuple",
                format!("let mut v = [(max_{ty}(), 0)]"),
                "v[0].0",
            ),
        ] {
            let name = format!("overflow_{ty}_{shape}");
            program.push_str(&format!("pub fn {name}() {{\n    {init}\n    {place} += {ty}(1)\n}}\ntest \"{name}\" {{ {name}() }}\n"));
            names.push(name);
        }
    }
    (program, names)
}

/// The overflow cases with a `main` that runs the one its argument names.
fn native_overflow_program() -> (String, Vec<String>) {
    let (cases, names) = overflow_program();
    let mut native = format!(
        "use std.env\n{cases}\npub fn main() {{\n    let args = env.args()\n    let name = args[1]\n"
    );
    for name in &names {
        native.push_str(&format!("    if name == \"{name}\" {{ {name}() }}\n"));
    }
    native.push_str("}\n");
    (native, names)
}

fn overflow_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_overflow_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn integer_overflows_keep_diagnostics_for_every_projection() {
    let (native, names) = native_overflow_program();
    let src = avocet_diag::SourceFile::new("overflow_matrix.avo", &native);
    let parsed = avocet_parser::parse(&src);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&src, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let mir = avocet_mir::lower_and_check(&src, &hir.program);
    assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
    assert!(mir.program.dump_cfg().contains("numeric_convert<u8>"));

    let dir = overflow_dir("jit");
    let file = dir.join("overflow.avo");
    fs::write(&file, &native).unwrap();
    let jit = avocet()
        .args(["test", "--error-format=ai-json"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(!jit.status.success());
    let report: serde_json::Value = serde_json::from_slice(&jit.stdout).unwrap();
    let diagnostics = report["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), names.len(), "{report}");
    for diagnostic in diagnostics {
        assert_eq!(diagnostic["code"], "E3021", "{diagnostic}");
        let span = &diagnostic["spans"][0];
        let snippet = span["snippet"].as_str().unwrap();
        let line = span["line"].as_u64().unwrap() as usize;
        assert!(snippet.contains("+="), "{diagnostic}");
        let ty = snippet
            .split("+=")
            .nth(1)
            .unwrap()
            .trim()
            .split('(')
            .next()
            .unwrap();
        assert!(
            diagnostic["message"]
                .as_str()
                .unwrap()
                .contains(&format!("'{ty}'")),
            "{diagnostic}"
        );
        assert_eq!(native.lines().nth(line - 1).unwrap().trim(), snippet);
        assert_eq!(span["col_start"], 5, "{diagnostic}");
        assert_eq!(span["col_end"], 5 + snippet.len(), "{diagnostic}");
    }
    fs::remove_dir_all(dir).unwrap();
}

fn assert_executable_overflows(profile: &str, flags: &[&str]) {
    let (native, names) = native_overflow_program();
    let dir = overflow_dir(profile);
    let file = dir.join("overflow.avo");
    fs::write(&file, &native).unwrap();
    let exe = dir.join(format!("{profile}{}", std::env::consts::EXE_SUFFIX));
    build(&file, &exe, flags);
    for name in &names {
        let run = Command::new(&exe).arg(name).output().unwrap();
        assert_eq!(
            run.status.code(),
            Some(101),
            "{name}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert!(
            String::from_utf8_lossy(&run.stderr).contains("E3021"),
            "{name}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn integer_overflows_keep_diagnostics_for_every_projection_in_debug() {
    assert_executable_overflows("debug", &[]);
}

#[test]
fn integer_overflows_keep_diagnostics_for_every_projection_in_llvm_release() {
    assert_executable_overflows("release", &["--release"]);
}

#[test]
fn integer_overflows_keep_diagnostics_for_every_projection_in_wasm() {
    let (cases, names) = overflow_program();
    let dir = overflow_dir("wasm");
    let wasm_source = dir.join("overflow_wasm.avo");
    fs::write(&wasm_source, format!("{cases}\npub fn main() {{}}\n")).unwrap();
    let wasm = dir.join("overflow.wasm");
    build(&wasm_source, &wasm, &["--target=wasm32-wasip2"]);
    for name in &names {
        let run = Command::new("wasmtime")
            .args(["run", "-C", "cache=n", "--invoke", name])
            .arg(&wasm)
            .output()
            .unwrap();
        assert!(!run.status.success(), "{name}");
        assert!(
            String::from_utf8_lossy(&run.stderr).contains("E3021"),
            "{name}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
