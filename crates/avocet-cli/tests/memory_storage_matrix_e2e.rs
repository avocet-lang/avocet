//! `0.1.6-w7`: the type × position verification matrix of RFC-0025.
//!
//! [`collections_map_matrix_e2e.rs`](collections_map_matrix_e2e.rs) covers the Map position. This file covers the
//! other nine positions (a local, a parameter, a return value, a record field, a tuple, an enum
//! payload, a list, a pool and a closure capture) for every representative type and its
//! optional and `Result`: 18 base types, 54 types, 486 cells.
//!
//! One program is generated per position. Each cell is a function named `llvm_<position>_<type>`
//! that stores two values of the type in the position, copies, replaces and reads them back,
//! and returns 1. The return position also crosses the backend boundary in both directions
//! (`clif_*` functions call `str.lines`, which keeps them in Cranelift). Every program runs:
//!
//! 1. in the JIT with `AVOCET_STRICT_ALLOC_AUDIT=1`,
//! 2. as a Debug executable,
//! 3. as an LLVM Release executable in which no `llvm_*` function falls back to Cranelift.
//!
//! All three must print the number of cells. No cell is rejected by `check` today; a cell that
//! is rejected must name its reason in [`REJECTED`].
//!
//! `AVOCET_STORAGE_MATRIX_OUT=<dir>` makes `storage_matrix_sources_are_written_on_request` write
//! the nine programs, which `tools/verify-map-asan.py` runs under ASAN and LSan.

use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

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

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "avocet_storage_matrix_{name}_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn exe(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// A representative type: two values and a check of a local `val` against each.
struct BaseType {
    id: &'static str,
    ty: &'static str,
    v1: &'static str,
    v2: &'static str,
    check1: &'static str,
    check2: &'static str,
}

const BASE_TYPES: &[BaseType] = &[
    BaseType {
        id: "i64",
        ty: "i64",
        v1: "101",
        v2: "202",
        check1: "val == 101",
        check2: "val == 202",
    },
    BaseType {
        id: "u8",
        ty: "u8",
        v1: "u8(200)",
        v2: "u8(255)",
        check1: "val == u8(200)",
        check2: "val == u8(255)",
    },
    BaseType {
        id: "i32",
        ty: "i32",
        v1: "i32(-17)",
        v2: "i32(409)",
        check1: "val == i32(-17)",
        check2: "val == i32(409)",
    },
    BaseType {
        id: "f32",
        ty: "f32",
        v1: "f32(1.5)",
        v2: "f32(-3.25)",
        check1: "val == f32(1.5)",
        check2: "val == f32(-3.25)",
    },
    BaseType {
        id: "f64",
        ty: "f64",
        v1: "2.5",
        v2: "-7.75",
        check1: "val == 2.5",
        check2: "val == -7.75",
    },
    BaseType {
        id: "bool",
        ty: "bool",
        v1: "false",
        v2: "true",
        check1: "not val",
        check2: "val",
    },
    BaseType {
        id: "unit",
        ty: "()",
        v1: "()",
        v2: "()",
        check1: "true",
        check2: "true",
    },
    BaseType {
        id: "str",
        ty: "str",
        v1: "\"alpha\" + \"!\"",
        v2: "\"beta\" + \"!\"",
        check1: "val == \"alpha!\"",
        check2: "val == \"beta!\"",
    },
    // `time.ms` has no LLVM lowering, so the durations come in as parameters.
    BaseType {
        id: "dur",
        ty: "time.Duration",
        v1: "d1",
        v2: "d2",
        check1: "val == d1",
        check2: "val == d2",
    },
    BaseType {
        id: "id",
        ty: "Id<Item>",
        v1: "id1",
        v2: "id2",
        check1: "val == id1",
        check2: "val == id2",
    },
    BaseType {
        id: "rec",
        ty: "Rec",
        v1: "Rec { x: 10, name: \"r1\" + \"!\" }",
        v2: "Rec { x: 20, name: \"r2\" + \"!\" }",
        check1: "val.x == 10 and val.name == \"r1!\"",
        check2: "val.x == 20 and val.name == \"r2!\"",
    },
    BaseType {
        id: "gen",
        ty: "Gen<str>",
        v1: "Gen { value: \"g1\" + \"!\" }",
        v2: "Gen { value: \"g2\" + \"!\" }",
        check1: "val.value == \"g1!\"",
        check2: "val.value == \"g2!\"",
    },
    BaseType {
        id: "tup",
        ty: "(i64, str)",
        v1: "(11, \"t1\" + \"!\")",
        v2: "(22, \"t2\" + \"!\")",
        check1: "val.0 == 11 and val.1 == \"t1!\"",
        check2: "val.0 == 22 and val.1 == \"t2!\"",
    },
    BaseType {
        id: "enum",
        ty: "Choice",
        v1: "Choice.Num(7)",
        v2: "Choice.Txt(\"hi\" + \"!\")",
        check1: "val == Choice.Num(7)",
        check2: "val == Choice.Txt(\"hi!\")",
    },
    BaseType {
        id: "list",
        ty: "[str]",
        v1: "[\"a\" + \"1\", \"b\"]",
        v2: "[\"c\" + \"2\"]",
        check1: "val.len() == 2 and val[0] == \"a1\"",
        check2: "val.len() == 1 and val[0] == \"c2\"",
    },
    BaseType {
        id: "map",
        ty: "{i64: str}",
        v1: "{10: \"m1\" + \"!\"}",
        v2: "{20: \"m2\" + \"!\", 30: \"m3\"}",
        check1: "val.len == 1 and val[10] == \"m1!\"",
        check2: "val.len == 2 and val[20] == \"m2!\"",
    },
    BaseType {
        id: "pool",
        ty: "Pool<str>",
        v1: "pool_of(1)",
        v2: "pool_of(2)",
        check1: "val.len() == 1",
        check2: "val.len() == 2",
    },
    BaseType {
        id: "fn",
        ty: "fn(i64) -> i64",
        v1: "add_one",
        v2: "add_ten",
        check1: "val(5) == 6",
        check2: "val(5) == 15",
    },
];

/// One type of the matrix: a base type, its optional or its `Result`.
struct MatrixType {
    id: String,
    ty: String,
    v1: String,
    v2: String,
    check1: String,
    check2: String,
}

fn matrix_types() -> Vec<MatrixType> {
    let mut types = Vec::new();
    for base in BASE_TYPES {
        types.push(MatrixType {
            id: base.id.to_string(),
            ty: base.ty.to_string(),
            v1: base.v1.to_string(),
            v2: base.v2.to_string(),
            check1: base.check1.to_string(),
            check2: base.check2.to_string(),
        });
        let optional = if base.ty.starts_with("fn") {
            format!("({})?", base.ty)
        } else {
            format!("{}?", base.ty)
        };
        types.push(MatrixType {
            id: format!("opt_{}", base.id),
            ty: optional,
            v1: format!("Some({})", base.v1),
            v2: "none".to_string(),
            check1: format!(
                "match val {{ Some(val) => {}, none => false }}",
                base.check1
            ),
            check2: "match val { Some(_) => false, none => true }".to_string(),
        });
        types.push(MatrixType {
            id: format!("res_{}", base.id),
            ty: format!("Result<{}, str>", base.ty),
            v1: format!("Ok({})", base.v1),
            v2: "Err(\"e\" + \"!\")".to_string(),
            check1: format!(
                "match val {{ Ok(val) => {}, Err(_) => false }}",
                base.check1
            ),
            check2: "match val { Ok(_) => false, Err(e) => e == \"e!\" }".to_string(),
        });
    }
    types
}

const POSITIONS: &[&str] = &[
    "local", "param", "ret", "field", "tuple", "enum", "list", "pool", "closure",
];

/// Cells `check` rejects, as `(position, type id, reason)`. A rejected cell is not generated.
const REJECTED: &[(&str, &str, &str)] = &[];

const PRELUDE: &str = "use std.time

struct Rec { x: i64, name: str }
struct Gen<T> { value: T }
enum Choice { Red, Num(i64), Txt(str) }
struct Item { value: i64 }
fn add_one(x: i64) -> i64 { return x + 1 }
fn add_ten(x: i64) -> i64 { return x + 10 }
fn pool_of(n: i64) -> Pool<str> {
    let mut p = Pool.new<str>()
    for i in 0..n {
        let _ = p.insert(\"p{i}\")
    }
    return p
}
";

const PARAMS: &str = "id1: Id<Item>, id2: Id<Item>, d1: time.Duration, d2: time.Duration";
const ARGS: &str = "id1, id2, d1, d2";

/// The declarations and functions of one cell. `llvm_<position>_<type>` returns 1.
fn render_cell(position: &str, t: &MatrixType) -> (String, String) {
    let p = format!("{position}_{}", t.id);
    let (id, ty, v1, v2, c1, c2) = (&t.id, &t.ty, &t.v1, &t.v2, &t.check1, &t.check2);
    let mut decls = String::new();
    let mut body = String::new();
    match position {
        "local" => {
            let _ = write!(
                body,
                "fn llvm_{p}({PARAMS}) -> i64 {{
    let mut val = {v1}
    assert {c1}
    let snap = val
    val = {v2}
    assert {c2}
    let val = snap
    assert {c1}
    return 1
}}
"
            );
        }
        "param" => {
            let _ = write!(
                body,
                "fn llvm_take_{p}(a: {ty}, b: {ty}, {PARAMS}) -> i64 {{
    let val = a
    assert {c1}
    let val = b
    assert {c2}
    return 1
}}
fn llvm_{p}({PARAMS}) -> i64 {{
    let a = {v1}
    let r = llvm_take_{p}(a, {v2}, {ARGS})
    let val = a
    assert {c1}
    return r
}}
"
            );
        }
        "ret" => {
            // The second value goes through an unannotated binding, which learns its type
            // from the `return` (`let out = none`).
            let (first, second, clif_second) = if ty == "()" {
                (
                    "return".to_string(),
                    "return".to_string(),
                    "return".to_string(),
                )
            } else {
                (
                    format!("return {v1}"),
                    format!("let out = {v2}\n    return out"),
                    format!("return {v2}"),
                )
            };
            let _ = write!(
                body,
                "fn llvm_make_{p}(first: bool, {PARAMS}) -> {ty} {{
    if first {{
        {first}
    }}
    {second}
}}
fn clif_make_{p}(first: bool, {PARAMS}) -> {ty} {{
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = \"{{_cid.index}}\"
    if first {{
        {first}
    }}
    {clif_second}
}}
fn clif_take_{p}(a: {ty}, b: {ty}, {PARAMS}) -> i64 {{
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = \"{{_cid.index}}\"
    let val = a
    assert {c1}
    let val = b
    assert {c2}
    return 1
}}
fn llvm_{p}({PARAMS}) -> i64 {{
    let val = llvm_make_{p}(true, {ARGS})
    assert {c1}
    let val = llvm_make_{p}(false, {ARGS})
    assert {c2}
    let val = clif_make_{p}(true, {ARGS})
    assert {c1}
    let val = clif_make_{p}(false, {ARGS})
    assert {c2}
    return clif_take_{p}(llvm_make_{p}(true, {ARGS}), llvm_make_{p}(false, {ARGS}), {ARGS})
}}
"
            );
        }
        "field" => {
            let _ = writeln!(decls, "struct F_{id} {{ tag: i64, val: {ty} }}");
            let _ = write!(
                body,
                "fn llvm_{p}({PARAMS}) -> i64 {{
    let mut r = F_{id} {{ tag: 1, val: {v1} }}
    let snap = r
    let val = r.val
    assert {c1}
    r.val = {v2}
    let val = r.val
    assert {c2}
    let val = snap.val
    assert {c1}
    return r.tag
}}
"
            );
        }
        "tuple" => {
            let _ = write!(
                body,
                "fn llvm_{p}({PARAMS}) -> i64 {{
    let t = ({v1}, 7, {v2})
    let snap = t
    let val = t.0
    assert {c1}
    let val = t.2
    assert {c2}
    let val = snap.0
    assert {c1}
    return t.1 - 6
}}
"
            );
        }
        "enum" => {
            let _ = writeln!(
                decls,
                "enum E_{id} {{ Nothing, One({ty}), Pair(i64, {ty}) }}"
            );
            let _ = write!(
                body,
                "fn llvm_{p}({PARAMS}) -> i64 {{
    let a = E_{id}.One({v1})
    let b = E_{id}.Pair(3, {v2})
    let snap = a
    let mut n = 0
    match a {{
        E_{id}.One(val) => {{
            assert {c1}
            n += 1
        }}
        _ => {{ assert false }}
    }}
    match b {{
        E_{id}.Pair(k, val) => {{
            assert {c2}
            n += k
        }}
        _ => {{ assert false }}
    }}
    match snap {{
        E_{id}.One(val) => {{ assert {c1} }}
        _ => {{ assert false }}
    }}
    return n - 3
}}
"
            );
        }
        "list" => {
            let _ = write!(
                body,
                "fn llvm_{p}({PARAMS}) -> i64 {{
    let mut l: [{ty}] = [{v1}]
    l.push({v2})
    let snap = l
    let val = l[0]
    assert {c1}
    let val = l[1]
    assert {c2}
    l[0] = {v2}
    let val = l[0]
    assert {c2}
    let val = snap[0]
    assert {c1}
    let mut n = 0
    for val in snap {{
        n += 1
    }}
    match l.pop() {{
        Some(val) => {{ assert {c2} }}
        none => {{ assert false }}
    }}
    return n - l.len()
}}
"
            );
        }
        "pool" => {
            let _ = write!(
                body,
                "fn llvm_{p}({PARAMS}) -> i64 {{
    let mut p: Pool<{ty}> = Pool.new()
    let a = p.insert({v1})
    let b = p.insert({v2})
    let snap = p
    match p.get(a) {{
        Some(val) => {{ assert {c1} }}
        none => {{ assert false }}
    }}
    let _ = p.set(a, {v2})
    match p.get(a) {{
        Some(val) => {{ assert {c2} }}
        none => {{ assert false }}
    }}
    match p.remove(b) {{
        Some(val) => {{ assert {c2} }}
        none => {{ assert false }}
    }}
    match snap.get(a) {{
        Some(val) => {{ assert {c1} }}
        none => {{ assert false }}
    }}
    return snap.len() - p.len()
}}
"
            );
        }
        "closure" => {
            let _ = write!(
                body,
                "fn llvm_capture_{p}(x: {ty}, {PARAMS}) -> fn(i64) -> i64 {{
    return |k: i64| {{
        let val = x
        if {c1} {{ k + 1 }} else {{ 0 }}
    }}
}}
fn llvm_{p}({PARAMS}) -> i64 {{
    let cap = {v2}
    let f = |k: i64| {{
        let val = cap
        if {c2} {{ k }} else {{ 100 }}
    }}
    let g = llvm_capture_{p}({v1}, {ARGS})
    return f(0) + g(0)
}}
"
            );
        }
        other => panic!("unknown position '{other}'"),
    }
    (decls, body)
}

/// The program of one position and the number of cells it runs.
fn position_source(position: &str) -> (String, usize) {
    let types: Vec<MatrixType> = matrix_types()
        .into_iter()
        .filter(|t| {
            !REJECTED
                .iter()
                .any(|(pos, id, _)| *pos == position && *id == t.id)
        })
        .collect();
    let mut decls = String::new();
    let mut bodies = String::new();
    for t in &types {
        let (d, b) = render_cell(position, t);
        decls.push_str(&d);
        bodies.push_str(&b);
        bodies.push('\n');
    }
    let mut src = format!("{PRELUDE}{decls}\n{bodies}");
    let _ = writeln!(
        src,
        "fn run_matrix({PARAMS}) -> i64 {{\n    let mut total = 0"
    );
    for t in &types {
        let _ = writeln!(src, "    total += llvm_{position}_{}({ARGS})", t.id);
    }
    let cells = types.len();
    let _ = write!(
        src,
        "    return total
}}

fn entry() -> i64 {{
    let mut items = Pool.new<Item>()
    let id1 = items.insert(Item {{ value: 1 }})
    let id2 = items.insert(Item {{ value: 2 }})
    return run_matrix(id1, id2, time.ms(15), time.ms(45))
}}

test \"{position} matrix\" {{
    assert entry() == {cells}
}}

pub fn main() {{
    println(entry())
}}
"
    );
    (src, cells)
}

/// Runs the matrix of `position` with the JIT and as a Debug executable.
fn verify_position(position: &str) {
    let dir = scratch(position);
    let source = dir.join(format!("storage_matrix_{position}.avo"));
    let (code, cells) = position_source(position);
    fs::write(&source, &code).unwrap();
    let expected = format!("{cells}\n");

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{position} JIT:\n{}", text(&jit));

    let debug = exe(&dir, "debug");
    let build = avocet()
        .args(["build", "-o"])
        .arg(&debug)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{position} Debug build:\n{}",
        text(&build)
    );
    let run = Command::new(&debug).output().unwrap();
    assert!(
        run.status.success(),
        "{position} Debug run:\n{}",
        text(&run)
    );
    assert_eq!(stdout(&run), expected, "{position} Debug stdout");
    let _ = fs::remove_dir_all(&dir);
}

/// Runs the matrix of `position` as a Release executable whose cells LLVM compiled.
fn verify_position_in_release(position: &str) {
    let dir = scratch(&format!("{position}_release"));
    let source = dir.join(format!("storage_matrix_{position}.avo"));
    let (code, cells) = position_source(position);
    fs::write(&source, &code).unwrap();
    let expected = format!("{cells}\n");

    let release = exe(&dir, "release");
    let mut build_cmd = avocet();
    build_cmd.args(["build", "--release", "--verbose"]);
    if position == "ret" {
        build_cmd.arg("--allow-cranelift-fallback");
        build_cmd.env("AVOCET_TEST_CRANELIFT_FNS", "clif_*");
    }
    let build = build_cmd
        .arg("-o")
        .arg(&release)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{position} Release build:\n{}",
        text(&build)
    );
    let run = Command::new(&release).output().unwrap();
    assert!(
        run.status.success(),
        "{position} Release run:\n{}",
        text(&run)
    );
    assert_eq!(stdout(&run), expected, "{position} Release stdout");
    if stdout(&build).contains("LLVM -O3:") {
        let report = String::from_utf8_lossy(&build.stderr);
        assert!(
            !report.contains("'llvm_"),
            "{position}: a generated LLVM cell fell back to Cranelift:\n{}",
            text(&build)
        );
    } else {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
            "LLVM compiler required by AVOCET_TEST_REQUIRE_LLVM=1:\n{}",
            text(&build)
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn local_cells_match_across_jit_debug_and_llvm_release() {
    verify_position("local");
}

#[test]
fn local_cells_match_across_jit_debug_and_llvm_release_as_a_release_executable() {
    verify_position_in_release("local");
}

#[test]
fn parameter_cells_match_across_jit_debug_and_llvm_release() {
    verify_position("param");
}

#[test]
fn parameter_cells_match_across_jit_debug_and_llvm_release_as_a_release_executable() {
    verify_position_in_release("param");
}

#[test]
fn return_cells_match_across_backends_and_backend_boundaries() {
    verify_position("ret");
}

#[test]
fn return_cells_match_across_backends_and_backend_boundaries_as_a_release_executable() {
    verify_position_in_release("ret");
}

#[test]
fn record_field_cells_match_across_jit_debug_and_llvm_release() {
    verify_position("field");
}

#[test]
fn record_field_cells_match_across_jit_debug_and_llvm_release_as_a_release_executable() {
    verify_position_in_release("field");
}

#[test]
fn tuple_cells_match_across_jit_debug_and_llvm_release() {
    verify_position("tuple");
}

#[test]
fn tuple_cells_match_across_jit_debug_and_llvm_release_as_a_release_executable() {
    verify_position_in_release("tuple");
}

#[test]
fn enum_payload_cells_match_across_jit_debug_and_llvm_release() {
    verify_position("enum");
}

#[test]
fn enum_payload_cells_match_across_jit_debug_and_llvm_release_as_a_release_executable() {
    verify_position_in_release("enum");
}

#[test]
fn list_cells_match_across_jit_debug_and_llvm_release() {
    verify_position("list");
}

#[test]
fn list_cells_match_across_jit_debug_and_llvm_release_as_a_release_executable() {
    verify_position_in_release("list");
}

#[test]
fn pool_cells_match_across_jit_debug_and_llvm_release() {
    verify_position("pool");
}

#[test]
fn pool_cells_match_across_jit_debug_and_llvm_release_as_a_release_executable() {
    verify_position_in_release("pool");
}

#[test]
fn closure_capture_cells_match_across_jit_debug_and_llvm_release() {
    verify_position("closure");
}

#[test]
fn closure_capture_cells_match_across_jit_debug_and_llvm_release_as_a_release_executable() {
    verify_position_in_release("closure");
}

#[test]
fn matrix_accounts_for_every_type_and_position() {
    let types = matrix_types();
    assert_eq!(BASE_TYPES.len(), 18);
    assert_eq!(types.len(), 54);
    let mut ids: Vec<&str> = types.iter().map(|t| t.id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), types.len(), "type ids must be unique");
    let generated: usize = POSITIONS.iter().map(|p| position_source(p).1).sum();
    assert_eq!(generated + REJECTED.len(), types.len() * POSITIONS.len());
    assert_eq!(generated, 486);
    for (position, id, reason) in REJECTED {
        assert!(
            POSITIONS.contains(position),
            "unknown position '{position}'"
        );
        assert!(ids.contains(id), "unknown type '{id}'");
        assert!(!reason.is_empty(), "{position}/{id} needs a reason");
    }
}

#[test]
fn storage_matrix_sources_are_written_on_request() {
    let Some(out) = std::env::var_os("AVOCET_STORAGE_MATRIX_OUT") else {
        return;
    };
    let out = PathBuf::from(out);
    fs::create_dir_all(&out).unwrap();
    for position in POSITIONS {
        let (code, cells) = position_source(position);
        fs::write(out.join(format!("storage_matrix_{position}.avo")), code).unwrap();
        fs::write(
            out.join(format!("storage_matrix_{position}.expected")),
            format!("{cells}\n"),
        )
        .unwrap();
    }
}

/// Runs `tests/llvm_values/<name>.avo` in the JIT under the strict allocation audit, as a Debug
/// executable and as an LLVM Release executable in which no function falls back, and checks
/// the printed lines.
fn run_everywhere(name: &str, expected: &str) {
    let dir = scratch(name);
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/llvm_values")
        .join(format!("{name}.avo"));
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&path)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{name} JIT:\n{}", text(&jit));
    for (mode, flags) in [
        ("debug", &[][..]),
        ("release", &["--release", "--verbose"][..]),
    ] {
        let program = exe(&dir, mode);
        let build = avocet()
            .arg("build")
            .args(flags)
            .arg("-o")
            .arg(&program)
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{name} {mode} build:\n{}",
            text(&build)
        );
        if mode == "release" && stdout(&build).contains("LLVM -O3:") {
            assert!(
                !String::from_utf8_lossy(&build.stderr).contains("falling back")
                    && !String::from_utf8_lossy(&build.stderr).contains("(operation"),
                "{name}: a function fell back to Cranelift:\n{}",
                text(&build)
            );
        }
        let run = Command::new(&program).output().unwrap();
        assert!(run.status.success(), "{name} {mode} run:\n{}", text(&run));
        assert_eq!(stdout(&run), expected, "{name} {mode} stdout");
    }
    let _ = fs::remove_dir_all(&dir);
}

fn run_in_wasm(name: &str, expected: &str) {
    let dir = scratch(&format!("{name}_wasm"));
    let wasm = dir.join("case.wasm");
    let build = avocet()
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&wasm)
        .arg(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/llvm_values")
                .join(format!("{name}.avo")),
        )
        .output()
        .unwrap();
    assert!(build.status.success(), "wasm build:\n{}", text(&build));
    let available = Command::new("wasmtime")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    assert!(
        available || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Wasmtime required"
    );
    if available {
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
        assert!(run.status.success(), "wasm run:\n{}", text(&run));
        // The `wasi:cli/run` export reports `ok` after `main`.
        assert_eq!(stdout(&run), format!("{expected}ok\n"), "wasm stdout");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// Found by the matrix: an unannotated binding (`let out = none`) learned its type only from
/// an assignment, so returning it as `Id<T>?` crashed Cranelift, a tuple read it as present and
/// `Result<Id<T>, str>` failed the allocation audit.
#[test]
fn open_bindings_take_the_type_of_their_use_in_every_backend() {
    run_everywhere("open_bindings", "7\n");
}

/// Found by the matrix: LLVM Release read and wrote `[()]` elements as 8-byte words in a list
/// laid out with stride 1, and could not push to `[bool]`.
#[test]
fn zero_sized_and_bool_list_elements_match_across_backends() {
    run_everywhere("zero_sized_lists", "407\n152\n");
}

/// LLVM Release handed a function with a stack-promoted `[()]` literal to Cranelift because it
/// expected word elements. WASM stored each element as a word, past the end of the list.
#[test]
fn zero_sized_list_literals_match_across_backends() {
    let expected = "true\nfalse\ntrue\ntrue\n6\n1243\ntrue\n198\n640000\n";
    run_everywhere("zero_sized_list_literals", expected);
    run_in_wasm("zero_sized_list_literals", expected);
}

/// Record and tuple fields of type `()` occupy no bytes. LLVM Release stored them as words,
/// which overwrote the next field or wrote past the record (found by ASAN in 0.1.6-w7).
#[test]
fn zero_sized_record_and_tuple_fields_match_across_backends() {
    let expected = "10\n403\n9\n55\n1148\n";
    run_everywhere("zero_sized_fields", expected);
    // WASM shares the field lowering and stored the field too, printing a garbage `b`.
    run_in_wasm("zero_sized_fields", expected);
}
