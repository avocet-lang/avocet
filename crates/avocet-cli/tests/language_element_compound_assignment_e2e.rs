#![cfg(feature = "mlir")]
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}
fn ok(output: &std::process::Output) {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
fn build(file: &Path, out: &Path, args: &[&str]) {
    let result = avocet()
        .arg("build")
        .args(args)
        .arg("-o")
        .arg(out)
        .arg(file)
        .output()
        .unwrap();
    ok(&result);
    if args.contains(&"--release") {
        let summary = String::from_utf8_lossy(&result.stdout);
        let count = summary
            .split("llvm-fns=")
            .nth(1)
            .and_then(|s| s.split([']', '\n']).next())
            .expect("LLVM summary");
        let (actual, total) = count.split_once('/').unwrap();
        assert_eq!(actual, total, "{summary}");
    }
}
/// Writes the program that every backend runs.
fn element_compound_program(name: &str) -> (PathBuf, PathBuf) {
    let mut source = String::new();
    for ty in ["i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64"] {
        source.push_str(&format!("struct R_{ty} {{ n: {ty} }}\nstruct Holder_{ty} {{ values: [{ty}] }}\nfn case_{ty}() {{\n"));
        source.push_str(&format!(
            r#"
    let mut xs = [{ty}(5), {ty}(21), {ty}(33)]
    let original = xs
    xs[0] += {ty}(3)
    xs[0] -= {ty}(2)
    xs[0] *= {ty}(2)
    xs[0] /= {ty}(2)
    xs[0] += {ty}(2)
    xs[0] %= {ty}(5)
    xs[0] &= {ty}(7)
    xs[0] |= {ty}(4)
    xs[0] ^= {ty}(1)
    xs[0] <<= 1
    xs[0] >>= 1
    assert xs[0] == {ty}(6) and xs[1] == {ty}(21) and xs[2] == {ty}(33)
    assert original[0] == {ty}(5) and original[1] == {ty}(21)
    let mut rs = [R_{ty} {{ n: {ty}(5) }}, R_{ty} {{ n: {ty}(21) }}]
    let prior = rs
    rs[0].n += {ty}(3)
    rs[0].n -= {ty}(2)
    rs[0].n *= {ty}(2)
    rs[0].n /= {ty}(2)
    rs[0].n += {ty}(2)
    rs[0].n %= {ty}(5)
    rs[0].n &= {ty}(7)
    rs[0].n |= {ty}(4)
    rs[0].n ^= {ty}(1)
    rs[0].n <<= 1
    rs[0].n >>= 1
    assert rs[0].n == {ty}(6) and rs[1].n == {ty}(21) and prior[0].n == {ty}(5)
    let mut tuple = ({ty}(5), 99)
    tuple.0 += {ty}(2)
    tuple.0 -= {ty}(2)
    tuple.0 *= {ty}(2)
    tuple.0 /= {ty}(2)
    tuple.0 %= {ty}(3)
    tuple.0 &= {ty}(7)
    tuple.0 |= {ty}(4)
    tuple.0 ^= {ty}(1)
    tuple.0 <<= 1
    tuple.0 >>= 1
    assert tuple.0 == {ty}(7) and tuple.1 == 99
    let mut holder = Holder_{ty} {{ values: [{ty}(5), {ty}(9)] }}
    holder.values[0] += {ty}(2)
    holder.values[0] %= {ty}(3)
    assert holder.values[0] == {ty}(1) and holder.values[1] == {ty}(9)
    let mut tuple_list = ([{ty}(5), {ty}(9)], 7)
    tuple_list.0[0] += {ty}(2)
    tuple_list.0[0] ^= {ty}(1)
    assert tuple_list.0[0] == {ty}(6) and tuple_list.0[1] == {ty}(9)
    let mut list_tuple = [({ty}(5), 7), ({ty}(9), 8)]
    list_tuple[0].0 %= {ty}(3)
    list_tuple[0].0 <<= 1
    assert list_tuple[0].0 == {ty}(4) and list_tuple[1].0 == {ty}(9)
    let mut nested = [[{ty}(5), {ty}(9)], [{ty}(17)]]
    nested[0][0] += {ty}(2)
    nested[0][0] -= {ty}(2)
    nested[0][0] *= {ty}(2)
    nested[0][0] /= {ty}(2)
    nested[0][0] %= {ty}(3)
    nested[0][0] &= {ty}(7)
    nested[0][0] |= {ty}(4)
    nested[0][0] ^= {ty}(4)
    nested[0][0] <<= 1
    nested[0][0] >>= 1
    assert nested[0][0] == {ty}(2) and nested[0][1] == {ty}(9) and nested[1][0] == {ty}(17)
}}
"#
        ));
    }
    source.push_str(
        r#"
struct Float32 { n: f32 }
struct Float64 { n: f64 }
fn counted_index(log: mut [i64]) -> i64 { log.push(1) return 0 }
fn extras() {
    let mut sample = [u8(1), u8(31)]
    sample[0] += u8(10)
    let mut sample_records = [R_i64 { n: 1 }, R_i64 { n: 31 }]
    sample_records[0].n += 10
    let mut sample_record = R_i64 { n: 5 }
    sample_record.n %= 3
    assert sample[0] == u8(11) and sample_records[0].n == 11 and sample_record.n == 2
    let mut log = [0]
    let mut xs = [i8(-100), i8(7)]
    xs[counted_index(log)] += i8(1)
    assert log.len == 2 and xs[0] == i8(-99) and xs[1] == i8(7)
    xs[0] >>= 1
    assert xs[0] == i8(-50)
    let mut signed_high = [i8(100), i8(19)]
    signed_high[0] <<= 1
    assert signed_high[0] == i8(-56) and signed_high[1] == i8(19)
    let mut signed_record = R_i8 { n: i8(100) }
    signed_record.n <<= 1
    assert signed_record.n == i8(-56)
    let mut high = [u8(255), u8(19)]
    high[0] <<= u64(1)
    assert high[0] == u8(254) and high[1] == u8(19)
    let original_record = R_i64 { n: 12 }
    let mut shared_records = [original_record, R_i64 { n: 20 }]
    shared_records[0].n += 1
    assert original_record.n == 12 and shared_records[0].n == 13
    let mut fs = [f32(1.5), f32(4.0)]
    fs[0] += f32(1.0)
    fs[0] -= f32(1.0)
    fs[0] *= f32(2.0)
    fs[0] /= f32(2.0)
    fs[0] += f32(1.0)
    assert fs[0] == f32(2.5) and fs[1] == f32(4.0)
    let mut fr = [Float32 { n: f32(1.5) }, Float32 { n: f32(4.0) }]
    fr[0].n += f32(1.0)
    fr[0].n -= f32(1.0)
    fr[0].n *= f32(2.0)
    fr[0].n /= f32(2.0)
    assert fr[0].n == f32(1.5) and fr[1].n == f32(4.0)
    let mut ft = (f32(1.5), 7)
    ft.0 += f32(1.0)
    ft.0 -= f32(1.0)
    ft.0 *= f32(2.0)
    ft.0 /= f32(2.0)
    assert ft.0 == f32(1.5) and ft.1 == 7
    let mut fnested = [[f32(1.5), f32(4.0)]]
    fnested[0][0] += f32(1.0)
    assert fnested[0][0] == f32(2.5) and fnested[0][1] == f32(4.0)
    let mut ds = [f64(1.5), f64(4.0)]
    ds[0] *= f64(2.0)
    assert ds[0] == f64(3.0) and ds[1] == f64(4.0)
    let mut dr = [Float64 { n: f64(1.5) }, Float64 { n: f64(4.0) }]
    dr[0].n += f64(1.0)
    dr[0].n -= f64(1.0)
    dr[0].n *= f64(2.0)
    dr[0].n /= f64(2.0)
    assert dr[0].n == f64(1.5) and dr[1].n == f64(4.0)
    let mut dt = (f64(1.5), 7)
    dt.0 += f64(1.0)
    dt.0 -= f64(1.0)
    dt.0 *= f64(2.0)
    dt.0 /= f64(2.0)
    assert dt.0 == f64(1.5) and dt.1 == 7
    let mut dnested = [[f64(1.5), f64(4.0)]]
    dnested[0][0] += f64(1.0)
    assert dnested[0][0] == f64(2.5) and dnested[0][1] == f64(4.0)
}
"#,
    );
    source.push_str("fn cases() {\nextras()\n");
    for ty in ["i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64"] {
        source.push_str(&format!("case_{ty}()\n"));
    }
    source.push_str("}\ntest \"cases\" { cases() }\npub fn main() { cases() println(\"ok\") }\n");
    let dir = std::env::temp_dir().join(format!(
        "avocet_element_compound_{name}_{}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("cases.avo");
    fs::write(&file, source).unwrap();
    (dir, file)
}

fn run_element_compound_executable(dir: &Path, file: &Path, args: &[&str]) {
    let exe = dir.join(format!("cases{}", std::env::consts::EXE_SUFFIX));
    build(file, &exe, args);
    let run = Command::new(exe).output().unwrap();
    ok(&run);
    assert_eq!(run.stdout, b"ok\n");
}

#[test]
fn element_compound_backends() {
    let (dir, file) = element_compound_program("native");
    ok(&avocet().arg("test").arg(&file).output().unwrap());
    run_element_compound_executable(&dir, &file, &[]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn element_compound_backends_in_llvm_release() {
    let (dir, file) = element_compound_program("release");
    run_element_compound_executable(&dir, &file, &["--release"]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn element_compound_backends_in_wasm() {
    let (dir, file) = element_compound_program("wasm");
    let wasm = dir.join("cases.wasm");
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
    ok(&run);
    assert_eq!(run.stdout, b"ok\nok\n");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn element_compound_traps_match() {
    let cases = r#"
pub fn overflow() { let mut xs = [u8(250), u8(77)] xs[0] += u8(10) }
pub fn underflow() { let mut xs = [i8(-120), i8(7)] xs[0] -= i8(10) }
pub fn field_overflow() { let mut xs = [R { n: u8(250) }, R { n: u8(7) }] xs[0].n += u8(10) }
pub fn nested_overflow() { let mut xs = [[u8(250), u8(7)], [u8(8)]] xs[0][0] += u8(10) }
struct R { n: u8 }
pub fn zero() { let mut xs = [i64(5), i64(7)] xs[0] %= i64(0) }
pub fn shift() { let mut xs = [u8(5), u8(7)] xs[0] <<= i64(8) }
fn index() -> i64 { return 2 }
pub fn bounds() { let mut xs = [i64(5), i64(7)] xs[index()] += i64(1) }
test "overflow" { overflow() }
test "underflow" { underflow() }
test "field_overflow" { field_overflow() }
test "nested_overflow" { nested_overflow() }
test "zero" { zero() }
test "shift" { shift() }
test "bounds" { bounds() }
"#;
    let names = [
        ("overflow", "E3021"),
        ("underflow", "E3021"),
        ("field_overflow", "E3021"),
        ("nested_overflow", "E3021"),
        ("zero", "E3020"),
        ("shift", "E3024"),
        ("bounds", "E3023"),
    ];
    let dir = std::env::temp_dir().join(format!("avocet_element_traps_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("traps.avo");
    let mut source = format!(
        "use std.env\n{cases}\npub fn main() {{ let args = env.args() let name = args[1]\n"
    );
    for (name, _) in names {
        source.push_str(&format!("if name == \"{name}\" {{ {name}() }}\n"));
    }
    source.push_str("}\n");
    fs::write(&file, source).unwrap();
    let jit = avocet()
        .args(["test", "--error-format=ai-json"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(!jit.status.success());
    let report: serde_json::Value = serde_json::from_slice(&jit.stdout).unwrap();
    let diagnostics = report["diagnostics"].as_array().unwrap();
    for (_, code) in names {
        assert!(diagnostics.iter().any(|d| d["code"] == code), "{report}");
    }
    for (profile, args) in [("debug", &[][..]), ("release", &["--release"][..])] {
        let exe = dir.join(format!("{profile}{}", std::env::consts::EXE_SUFFIX));
        build(&file, &exe, args);
        for (name, code) in names {
            let run = Command::new(&exe).arg(name).output().unwrap();
            assert!(!run.status.success());
            assert!(
                String::from_utf8_lossy(&run.stderr).contains(code),
                "{name}: {}",
                String::from_utf8_lossy(&run.stderr)
            );
        }
    }
    let wasm_file = dir.join("wasm.avo");
    fs::write(&wasm_file, format!("{cases}\npub fn main() {{}}\n")).unwrap();
    let wasm = dir.join("traps.wasm");
    build(&wasm_file, &wasm, &["--target=wasm32-wasip2"]);
    for (name, code) in names {
        let run = Command::new("wasmtime")
            .args(["run", "-C", "cache=n", "--invoke", name])
            .arg(&wasm)
            .output()
            .unwrap();
        assert!(!run.status.success());
        assert!(
            String::from_utf8_lossy(&run.stderr).contains(code),
            "{name}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
