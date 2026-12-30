//! RFC-0019 equality of every comparable scalar in every `Enum`, `T?`, `Result`, List and
//! Record form, on the Cranelift JIT, Cranelift Debug/AOT, the actual LLVM Release backend and
//! WASM, and the ownership contract of the generated equality functions (DESIGN-FE-003): the
//! native code of a comparison calls no allocation, reference counting or copy-on-write
//! function. `AVOCET_REQUIRE_WASMTIME` and `AVOCET_TEST_REQUIRE_LLVM` turn a missing tool into
//! a failure.

use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use object::{Object, ObjectSection, ObjectSymbol, RelocationTarget};

fn scratch(name: &str, forms: Forms) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "avocet_lang6_scalar_variant_{name}_{forms:?}_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn text(out: &Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn succeed(command: &mut Command) -> Output {
    let out = command.output().unwrap();
    assert!(out.status.success(), "{command:?}\n{}", text(&out));
    out
}

fn stdout(out: Output) -> String {
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

/// A payload type: two spellings of one value, a different value, and a NaN value if any.
struct Payload {
    ty: &'static str,
    value: &'static str,
    same: &'static str,
    other: Option<&'static str>,
    nan: Option<&'static str>,
}

const fn payload(
    ty: &'static str,
    value: &'static str,
    same: &'static str,
    other: &'static str,
) -> Payload {
    Payload {
        ty,
        value,
        same,
        other: Some(other),
        nan: None,
    }
}

const fn float(ty: &'static str, values: [&'static str; 4]) -> Payload {
    let [value, same, other, nan] = values;
    Payload {
        ty,
        value,
        same,
        other: Some(other),
        nan: Some(nan),
    }
}

/// Every comparable scalar at its boundary values, and one payload of each heap shape.
const PAYLOADS: &[Payload] = &[
    payload("i8", "i8(-128)", "i8(-128)", "i8(127)"),
    payload("i16", "i16(-32768)", "i16(-32768)", "i16(32767)"),
    payload("i32", "i32(-1)", "i32(-1)", "i32(1)"),
    payload("i64", "-1", "-1", "4294967295"),
    payload("u8", "u8(255)", "u8(255)", "u8(0)"),
    payload("u16", "u16(65535)", "u16(65535)", "u16(255)"),
    payload("u32", "u32(4294967295)", "u32(4294967295)", "u32(0)"),
    payload("u64", "~u64(0)", "~u64(0)", "u64(0)"),
    payload("bool", "true", "true", "false"),
    payload("str", r#""A" + "B""#, r#""AB""#, r#""AC""#),
    payload(
        "time.Duration",
        "time.ms(1000)",
        "time.sec(1)",
        "time.sec(2)",
    ),
    payload("[i64]", "[1, 2]", "[1, 2]", "[1]"),
    payload(
        "(i32, str)",
        r#"(i32(1), "a")"#,
        r#"(i32(1), "a")"#,
        r#"(i32(1), "b")"#,
    ),
    float(
        "f32",
        ["f32(-0.0)", "f32(0.0)", "f32(1.5)", "f32(0.0 / 0.0)"],
    ),
    float("f64", ["-0.0", "0.0", "1.5", "0.0 / 0.0"]),
    float(
        "Flat",
        [
            "Flat { id: 1, w: -0.0 }",
            "Flat { id: 1, w: 0.0 }",
            "Flat { id: 2, w: 0.0 }",
            "Flat { id: 1, w: 0.0 / 0.0 }",
        ],
    ),
    Payload {
        ty: "()",
        value: "()",
        same: "()",
        other: None,
        nan: None,
    },
];

/// `(name, type, value, different values)`, where `T` is the payload type and `$` its value.
const FORMS: &[Form] = &[
    ("raw", "T", "$", &[]),
    ("optional", "T?", "Some($)", &["none"]),
    (
        "nested_optional",
        "(T?)?",
        "Some(Some($))",
        &["none", "Some(none)"],
    ),
    ("ok", "Result<T, str>", "Ok($)", &[r#"Err("z")"#]),
    ("err", "Result<str, T>", "Err($)", &[r#"Ok("z")"#]),
    (
        "ok_optional",
        "Result<T?, i32>",
        "Ok(Some($))",
        &["Ok(none)", "Err(i32(3))"],
    ),
    (
        "optional_result",
        "Result<T, i32>?",
        "Some(Ok($))",
        &["none", "Some(Err(i32(1)))"],
    ),
    (
        "tuple_variant",
        "Cell<T>",
        "Cell.One($)",
        &["Cell.Empty", "Cell.Alias($)", "Cell.Two($, i8(3))"],
    ),
    ("two_payloads", "Cell<T>", "Cell.Two($, i8(3))", &[]),
    (
        "struct_variant",
        "Cell<T>",
        "Cell.Named { tag: i8(1), value: $ }",
        &["Cell.One($)"],
    ),
    (
        "optional_enum",
        "Cell<T>?",
        "Some(Cell.One($))",
        &["none", "Some(Cell.Empty)"],
    ),
    (
        "enum_optional",
        "Cell<T?>",
        "Cell.One(Some($))",
        &["Cell.One(none)", "Cell.Empty"],
    ),
    ("list", "[T]", "[$]", &[]),
    ("optional_list", "[T?]", "[none, Some($)]", &[]),
    (
        "record",
        "Rec<T>",
        "Rec { before: i8(1), value: $, after: i8(-1) }",
        &[],
    ),
];

/// The forms that hold the payload in a Map, which `wasm32-wasip2` does not have.
const MAP_FORMS: &[Form] = &[
    (
        "map",
        "{i64: T}",
        "{7: $, -1: $}",
        &["{7: $}", "{7: $, 2: $}"],
    ),
    (
        "string_map",
        "{str: T}",
        r#"{"": $, "k" + "": $}"#,
        &[r#"{"k": $}"#, r#"{"k": $, "l": $}"#],
    ),
    ("bool_map", "{bool: T}", "{true: $}", &["{false: $}"]),
    (
        "optional_map",
        "{i64: T?}",
        "{1: Some($), 2: none}",
        &["{1: Some($), 3: none}", "{1: none, 2: none}"],
    ),
    (
        "map_of_maps",
        "{str: {i64: T}}",
        r#"{"a": {1: $}}"#,
        &[r#"{"a": {2: $}}"#, r#"{"b": {1: $}}"#],
    ),
    ("map_list", "[{i64: T}]", "[{1: $}]", &["[{2: $}]"]),
    (
        "map_record",
        "Rec<{i64: T}>",
        "Rec { before: i8(1), value: {1: $}, after: i8(-1) }",
        &[],
    ),
];

type Form = (
    &'static str,
    &'static str,
    &'static str,
    &'static [&'static str],
);

/// The matrix program of `forms`, which prints `<case> <==> <!=>` per comparison, and its
/// expected output.
fn matrix(forms: &[Form]) -> (String, String) {
    let mut code = String::from(
        "use std.time\n\n\
         struct Flat { id: i64, w: f64 }\n\
         struct Rec<T> { before: i8, value: T, after: i8 }\n\
         enum Cell<T> {\n    Empty\n    One(T)\n    Two(T, i8)\n    Named { tag: i8, value: T }\n    Alias(T)\n}\n",
    );
    let mut calls = Vec::new();
    let mut expected = String::new();
    for (index, payload) in PAYLOADS.iter().enumerate() {
        for (form, ty, value, different) in forms {
            let name = format!("eq_{form}_{index}");
            let ty = ty.replace('T', payload.ty);
            let _ = writeln!(
                code,
                "fn {name}(n: i64, a: {ty}, b: {ty}) {{ println(\"{name} {{n}} {{a == b}} {{a != b}}\") }}"
            );
            let of = |payload: &str| value.replace('$', payload);
            let base = of(payload.value);
            let mut pairs = vec![(base.clone(), of(payload.same), true)];
            pairs.extend(payload.other.map(|other| (base.clone(), of(other), false)));
            pairs.extend(payload.nan.map(|nan| (of(nan), of(nan), false)));
            for other in *different {
                let other = other.replace('$', payload.value);
                pairs.push((other.clone(), base.clone(), false));
                pairs.push((base.clone(), other.clone(), false));
                pairs.push((other.clone(), other, true));
            }
            for (n, (left, right, equal)) in pairs.into_iter().enumerate() {
                calls.push(format!("    {name}({n}, {left}, {right})\n"));
                let _ = writeln!(expected, "{name} {n} {equal} {}", !equal);
            }
        }
    }
    let parts: Vec<_> = calls.chunks(40).map(<[String]>::concat).collect();
    for (index, part) in parts.iter().enumerate() {
        let _ = write!(code, "fn part{index}() {{\n{part}}}\n");
    }
    let all: String = (0..parts.len())
        .map(|index| format!("    part{index}()\n"))
        .collect();
    let _ = write!(
        code,
        "pub fn main() {{\n{all}}}\n\ntest \"matrix\" {{\n{all}}}\n"
    );
    (code, expected)
}

const PAYLOAD_READS: &str = "true\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\nfalse\n\
    false\n1 2 34 false\n5 5 6\ntrue\nfalse\ntrue\ntrue\n\
    7000000000\n8000000000\ntrue\nfalse\n\
    false true true\nfalse true\nfalse true\ntrue\n\
    true false false\ntrue false\ntrue false\ntrue\nfalse\nfalse\ntrue\n";

/// The forms of a matrix program. The halves keep the tests that link executables short.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Forms {
    All,
    FirstHalf,
    SecondHalf,
    Maps,
}

/// The programs, `(source path, expected output)`, written to `dir`: a matrix, and the program
/// that reads payloads unless the matrix holds Maps or the second half.
fn programs(dir: &Path, forms: Forms) -> Vec<(PathBuf, String)> {
    let source = dir.join("matrix.avo");
    let (first, second) = FORMS.split_at(FORMS.len() / 2);
    let (code, expected) = matrix(match forms {
        Forms::All => FORMS,
        Forms::FirstHalf => first,
        Forms::SecondHalf => second,
        Forms::Maps => MAP_FORMS,
    });
    assert!(expected.lines().count() > 500, "the matrix is complete");
    fs::write(&source, code).unwrap();
    let mut programs = vec![(source, expected)];
    if matches!(forms, Forms::All | Forms::FirstHalf) {
        let reads = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/llvm_values/value_eq_payload_reads.avo");
        programs.push((reads, PAYLOAD_READS.to_string()));
    }
    programs
}

/// Whether `symbol`, a function a comparison may call, keeps its operands as they are: another
/// comparison, a string comparison, a length read, a borrowed Map walk or lookup, or a trap.
fn borrows_only(symbol: &str) -> bool {
    symbol.contains("__eq$")
        || matches!(
            symbol,
            "avocet_str_eq"
                | "avocet_list_len"
                | "avocet_map_len"
                | "avocet_map_iter_begin_v1"
                | "avocet_map_iter_next_v1"
                | "avocet_map_iter_end_v1"
                | "avocet_map_lookup_borrowed_v1"
                | "avocet_aot_trap"
                | "avocet_aot_trap_at"
                | "avocet_aot_trap_in"
                | "avocet_trap_list_bounds"
        )
}

fn run_in_the_jit(forms: Forms) {
    let dir = scratch("jit", forms);
    for (source, expected) in programs(&dir, forms) {
        assert_eq!(stdout(succeed(avocet().arg("run").arg(&source))), expected);
    }
    fs::remove_dir_all(dir).unwrap();
}

fn pass_the_strict_allocation_audit(forms: Forms) {
    let dir = scratch("audit", forms);
    for (source, _) in programs(&dir, forms) {
        let audit = succeed(
            avocet()
                .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
                .arg("test")
                .arg(&source),
        );
        assert!(text(&audit).contains(" 0 failed"), "{}", text(&audit));
    }
    fs::remove_dir_all(dir).unwrap();
}

fn run_in_debug_executables(forms: Forms) {
    let dir = scratch("debug", forms);
    for (source, expected) in programs(&dir, forms) {
        let exe = dir.join(format!("debug{}", std::env::consts::EXE_SUFFIX));
        succeed(avocet().args(["build", "-o"]).arg(&exe).arg(&source));
        assert_eq!(stdout(succeed(&mut Command::new(&exe))), expected);
    }
    fs::remove_dir_all(dir).unwrap();
}

/// The Cranelift object of every generated equality function refers to no function that
/// allocates, counts references or copies.
fn only_borrow_in_cranelift(forms: Forms) {
    let dir = scratch("object", forms);
    let (source, _) = programs(&dir, forms).swap_remove(0);
    let path = source.with_extension("o");
    succeed(
        avocet()
            .args(["build", "--emit-obj", "-o"])
            .arg(&path)
            .arg(&source),
    );
    let bytes = fs::read(&path).unwrap();
    let object = object::File::parse(bytes.as_slice()).unwrap();
    let mut functions: Vec<_> = object
        .symbols()
        .filter(|symbol| symbol.is_definition())
        .filter_map(|symbol| {
            Some((
                symbol.section_index()?,
                symbol.address(),
                symbol.name().ok()?,
            ))
        })
        .collect();
    functions.sort_unstable_by_key(|(section, address, _)| (section.0, *address));
    let compared = functions
        .iter()
        .filter(|(_, _, name)| name.contains("__eq$"))
        .count();
    assert!(compared > 100, "{compared} equality functions");
    let mut called = BTreeSet::new();
    for section in object.sections() {
        for (offset, relocation) in section.relocations() {
            // The function that holds the relocation is the last one that starts before it.
            let address = section.address() + offset;
            let holder = functions
                .iter()
                .rfind(|(index, start, _)| *index == section.index() && *start <= address);
            if holder.is_none_or(|(_, _, name)| !name.contains("__eq$")) {
                continue;
            }
            let RelocationTarget::Symbol(target) = relocation.target() else {
                continue;
            };
            let mut target = object.symbol_by_index(target).unwrap();
            // Windows objects reach an imported function through a `.refptr.<name>` data stub.
            if let Some(import) = target.name().unwrap().strip_prefix(".refptr.") {
                target = object.symbol_by_name(import).unwrap();
            }
            if target.is_undefined() || target.kind() == object::SymbolKind::Text {
                // Mach-O prefixes every symbol with `_`.
                called.insert(target.name().unwrap().trim_start_matches('_').to_string());
            }
        }
    }
    assert!(
        called.contains(if forms == Forms::Maps {
            "avocet_map_lookup_borrowed_v1"
        } else {
            "avocet_str_eq"
        }),
        "{called:?}"
    );
    called.retain(|symbol| !borrows_only(symbol));
    assert!(called.is_empty(), "{called:?}");
    fs::remove_dir_all(dir).unwrap();
}

fn run_in_llvm_release(forms: Forms) {
    let dir = scratch("release", forms);
    for (source, expected) in programs(&dir, forms) {
        let exe = dir.join(format!("release{}", std::env::consts::EXE_SUFFIX));
        let ir_path = dir.join("release.ll");
        let build = succeed(
            avocet()
                .args(["build", "--release", "--verbose", "--emit-llvm-ir"])
                .arg(&ir_path)
                .arg("-o")
                .arg(&exe)
                .arg(&source),
        );
        assert_eq!(stdout(succeed(&mut Command::new(&exe))), expected);
        let log = text(&build);
        if !log.contains("LLVM -O3:") {
            assert!(
                std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
                "{log}"
            );
            continue;
        }
        // Only functions that build a `std.time` value stay on Cranelift.
        for function in ["__eq$", "eq_", "same_", "units"] {
            assert!(!log.contains(&format!("'{function}")), "{log}");
        }
        let ir = fs::read_to_string(&ir_path).unwrap().replace("\r\n", "\n");
        let mut compared = 0;
        for body in ir.split("\ndefine ").skip(1) {
            let body = body.split("\n}").next().unwrap();
            if !body
                .lines()
                .next()
                .unwrap()
                .contains("@avocet_native___eq$")
            {
                continue;
            }
            compared += 1;
            assert!(!body.contains("atomicrmw"), "{body}");
            for call in body.lines().skip(1).filter(|line| line.contains("call ")) {
                let callee = call.split('@').nth(1).unwrap_or(call);
                let callee = callee.split(['(', '"']).next().unwrap();
                assert!(
                    borrows_only(callee) || callee.starts_with("llvm."),
                    "{callee} in {body}"
                );
            }
        }
        assert!(compared > 5, "{compared} equality functions");
    }
    fs::remove_dir_all(dir).unwrap();
}

fn run_in_wasm(forms: Forms) {
    let wasmtime = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    assert!(
        wasmtime || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime CLI is required for the WASM structural equality gate"
    );
    let dir = scratch("wasm", forms);
    for (source, expected) in programs(&dir, forms) {
        let wasm = dir.join("program.wasm");
        succeed(
            avocet()
                .args(["build", "--target=wasm32-wasip2", "-o"])
                .arg(&wasm)
                .arg(&source),
        );
        if !wasmtime {
            continue;
        }
        let run = succeed(
            Command::new("wasmtime")
                .args([
                    "run",
                    "-C",
                    "cache=n",
                    "--invoke",
                    "wasi:cli/run.run@0.2.3()",
                ])
                .arg(dir.join("program.component.wasm")),
        );
        // The command's `run` export reports its result after the program's output.
        assert_eq!(stdout(run), format!("{expected}ok\n"));
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn scalars_and_variants_compare_by_value_in_wasm() {
    run_in_wasm(Forms::All);
}

#[test]
fn maps_compare_by_value_in_wasm() {
    run_in_wasm(Forms::Maps);
}

#[test]
fn scalars_and_variants_compare_by_value_in_the_jit() {
    run_in_the_jit(Forms::FirstHalf);
}

#[test]
fn scalars_and_variants_compare_by_value_in_the_jit_second_half() {
    run_in_the_jit(Forms::SecondHalf);
}

#[test]
fn maps_compare_by_value_in_the_jit() {
    run_in_the_jit(Forms::Maps);
}

#[test]
fn compared_scalars_and_variants_pass_the_strict_allocation_audit() {
    pass_the_strict_allocation_audit(Forms::All);
}

#[test]
fn compared_maps_pass_the_strict_allocation_audit() {
    pass_the_strict_allocation_audit(Forms::Maps);
}

#[test]
fn scalars_and_variants_compare_by_value_in_debug_executables() {
    run_in_debug_executables(Forms::FirstHalf);
}

#[test]
fn scalars_and_variants_compare_by_value_in_debug_executables_second_half() {
    run_in_debug_executables(Forms::SecondHalf);
}

#[test]
fn maps_compare_by_value_in_debug_executables() {
    run_in_debug_executables(Forms::Maps);
}

#[test]
fn cranelift_equality_functions_only_borrow() {
    only_borrow_in_cranelift(Forms::All);
}

#[test]
fn cranelift_map_equality_functions_only_borrow() {
    only_borrow_in_cranelift(Forms::Maps);
}

#[test]
fn scalars_and_variants_compare_by_value_in_llvm_release() {
    run_in_llvm_release(Forms::FirstHalf);
}

#[test]
fn scalars_and_variants_compare_by_value_in_llvm_release_second_half() {
    run_in_llvm_release(Forms::SecondHalf);
}

#[test]
fn maps_compare_by_value_in_llvm_release() {
    run_in_llvm_release(Forms::Maps);
}
