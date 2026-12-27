//! `0.1.5-w6` (S5-1): Automated representative type × operation Map verification matrix and
//! mixed-backend execution tests.
//!
//! Every representative type `T1`..`T22` (plus `T23` Indirect tracked as runtime-only) is
//! generated from a single table-driven operation template covering `O1`..`O9` across six
//! execution modes:
//!   1. JIT with `AVOCET_STRICT_ALLOC_AUDIT=1`
//!   2. Debug AOT
//!   3. Actual LLVM Release (`llvm-fns` selection + `@avocet_map_*_v1` IR verification)
//!   4. Cranelift -> LLVM bidirectional boundary
//!   5. LLVM -> Cranelift bidirectional boundary
//!   6. `wasm32-wasip2` under Wasmtime
//!
//! Additional tests cover:
//! - `O2` missing-key traps across representative storage categories
//! - `i64`, `bool`, and `str` keys (including equal-content distinct heap string keys)
//! - 3-package mixed Cranelift/LLVM workspace passing composite, optional, nested, and `Id<T>` Maps
//! - `check`/`run`/`build` diagnostic parity for approved unsupported types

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
    let dir = std::env::temp_dir().join(format!("avocet_map_matrix_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn exe(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

fn used_llvm(out: &Output) -> bool {
    if stdout(out).contains("LLVM -O3:") {
        return true;
    }
    assert!(
        std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
        "LLVM compiler required by AVOCET_TEST_REQUIRE_LLVM=1:\n{}",
        text(out)
    );
    false
}

fn count(out: &Output, key: &str) -> (usize, usize) {
    let summary = stdout(out);
    let counts = summary
        .split(&format!("{key}="))
        .nth(1)
        .and_then(|rest| rest.split([',', '\n']).next())
        .unwrap_or_else(|| panic!("{}", text(out)));
    let (k, n) = counts.split_once('/').unwrap();
    (k.parse().unwrap(), n.parse().unwrap())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MatrixOutcome {
    Pass,
    RuntimeOnly(&'static str),
}

#[derive(Clone, Copy)]
struct TypeSpec {
    id: &'static str,
    batch: u8,
    avo_ty: &'static str,
    /// Optional extra parameters threaded from caller (`pool`, `id1`/`id2`, or `d1`/`d2`).
    extra_params: &'static str,
    /// Arguments passed at call sites matching `extra_params`.
    extra_args: &'static str,
    v1: &'static str,
    v2: &'static str,
    /// Whether `V` itself is an `Optional` so `O3`/`O6` also verify stored `none` vs missing key.
    has_stored_none: bool,
    /// Boolean expression checking a local named `val` equals `v1`.
    check_v1: &'static str,
    /// Boolean expression checking a local named `val` equals `v2`.
    check_v2: &'static str,
    /// Whether `val` uses `match opt { Some(v) => ..., none => ... }` instead of `opt == Some(...)`
    /// (needed for `unit` and `fn` values that do not support `==`).
    match_optional: bool,
    outcome: MatrixOutcome,
}

const MATRIX_SPEC: &[TypeSpec] = &[
    // Batch 1: ZST, narrow scalars, 1-word scalars, named std trivial, and managed strings.
    TypeSpec {
        id: "t01_i64",
        batch: 1,
        avo_ty: "i64",
        extra_params: "",
        extra_args: "",
        v1: "101",
        v2: "202",
        has_stored_none: false,
        check_v1: "val == 101",
        check_v2: "val == 202",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t02_bool",
        batch: 1,
        avo_ty: "bool",
        extra_params: "",
        extra_args: "",
        v1: "false",
        v2: "true",
        has_stored_none: false,
        check_v1: "not val",
        check_v2: "val",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t03_f32",
        batch: 1,
        avo_ty: "f32",
        extra_params: "",
        extra_args: "",
        v1: "f32(1.5)",
        v2: "f32(-3.25)",
        has_stored_none: false,
        check_v1: "val == f32(1.5)",
        check_v2: "val == f32(-3.25)",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t04a_i32",
        batch: 1,
        avo_ty: "i32",
        extra_params: "",
        extra_args: "",
        v1: "i32(-17)",
        v2: "i32(409)",
        has_stored_none: false,
        check_v1: "val == i32(-17)",
        check_v2: "val == i32(409)",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t04b_u8",
        batch: 1,
        avo_ty: "u8",
        extra_params: "",
        extra_args: "",
        v1: "u8(200)",
        v2: "u8(255)",
        has_stored_none: false,
        check_v1: "val == u8(200)",
        check_v2: "val == u8(255)",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t05_f64",
        batch: 1,
        avo_ty: "f64",
        extra_params: "",
        extra_args: "",
        v1: "2.5",
        v2: "-7.75",
        has_stored_none: false,
        check_v1: "val == 2.5",
        check_v2: "val == -7.75",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t06_unit",
        batch: 1,
        avo_ty: "()",
        extra_params: "",
        extra_args: "",
        v1: "()",
        v2: "()",
        has_stored_none: false,
        check_v1: "true",
        check_v2: "true",
        match_optional: true,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t07_str",
        batch: 1,
        avo_ty: "str",
        extra_params: "",
        extra_args: "",
        v1: "\"alpha\" + \"!\"",
        v2: "\"beta\" + \"!\"",
        has_stored_none: false,
        check_v1: "val == \"alpha!\"",
        check_v2: "val == \"beta!\"",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t21_duration",
        batch: 1,
        avo_ty: "time.Duration",
        extra_params: ", d1: time.Duration, d2: time.Duration",
        extra_args: ", d1, d2",
        v1: "d1",
        v2: "d2",
        has_stored_none: false,
        check_v1: "val == d1",
        check_v2: "val == d2",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    // Batch 2: Product, Variant, Optional, Nested Optional, Recursive, and Generic records.
    TypeSpec {
        id: "t08_rec",
        batch: 2,
        avo_ty: "Rec",
        extra_params: "",
        extra_args: "",
        v1: "Rec { x: 10, name: \"r1\" + \"!\" }",
        v2: "Rec { x: 20, name: \"r2\" + \"!\" }",
        has_stored_none: false,
        check_v1: "val.x == 10 and val.name == \"r1!\"",
        check_v2: "val.x == 20 and val.name == \"r2!\"",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t09_tuple",
        batch: 2,
        avo_ty: "(i64, str)",
        extra_params: "",
        extra_args: "",
        v1: "(11, \"t1\" + \"!\")",
        v2: "(22, \"t2\" + \"!\")",
        has_stored_none: false,
        check_v1: "val.0 == 11 and val.1 == \"t1!\"",
        check_v2: "val.0 == 22 and val.1 == \"t2!\"",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t10_enum",
        batch: 2,
        avo_ty: "Choice",
        extra_params: "",
        extra_args: "",
        v1: "Choice.Num(7)",
        v2: "Choice.Txt(\"hi\" + \"!\")",
        has_stored_none: false,
        check_v1: "val == Choice.Num(7)",
        check_v2: "val == Choice.Txt(\"hi!\")",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t11_result",
        batch: 2,
        avo_ty: "Result<i64, str>",
        extra_params: "",
        extra_args: "",
        v1: "Ok(55)",
        v2: "Err(\"bad\" + \"!\")",
        has_stored_none: false,
        check_v1: "val == Ok(55)",
        check_v2: "val == Err(\"bad!\")",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t12a_opt_str",
        batch: 2,
        avo_ty: "str?",
        extra_params: "",
        extra_args: "",
        v1: "Some(\"os1\" + \"!\")",
        v2: "Some(\"os2\" + \"!\")",
        has_stored_none: true,
        check_v1: "val == Some(\"os1!\")",
        check_v2: "val == Some(\"os2!\")",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t12b_opt_i64",
        batch: 2,
        avo_ty: "i64?",
        extra_params: "",
        extra_args: "",
        v1: "Some(31)",
        v2: "Some(62)",
        has_stored_none: true,
        check_v1: "val == Some(31)",
        check_v2: "val == Some(62)",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t13_nested_opt_i64",
        batch: 2,
        avo_ty: "(i64?)?",
        extra_params: "",
        extra_args: "",
        v1: "Some(Some(88))",
        v2: "Some(none)",
        has_stored_none: true,
        check_v1: "val == Some(Some(88))",
        check_v2: "val == Some(none)",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t19_recursive",
        batch: 2,
        avo_ty: "Chain",
        extra_params: "",
        extra_args: "",
        v1: "Chain { v: 1, next: Some(Chain { v: 2, next: none }) }",
        v2: "Chain { v: 9, next: none }",
        has_stored_none: false,
        check_v1: "val.v == 1",
        check_v2: "val.v == 9",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t20a_gen_i64",
        batch: 2,
        avo_ty: "Gen<i64>",
        extra_params: "",
        extra_args: "",
        v1: "Gen { value: 44 }",
        v2: "Gen { value: 99 }",
        has_stored_none: false,
        check_v1: "val.value == 44",
        check_v2: "val.value == 99",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t20b_gen_str",
        batch: 2,
        avo_ty: "Gen<str>",
        extra_params: "",
        extra_args: "",
        v1: "Gen { value: \"g1\" + \"!\" }",
        v2: "Gen { value: \"g2\" + \"!\" }",
        has_stored_none: false,
        check_v1: "val.value == \"g1!\"",
        check_v2: "val.value == \"g2!\"",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    // Batch 3: Containers, Function values, Multi-word Ids, and Nested Lists.
    TypeSpec {
        id: "t14a_list_str",
        batch: 3,
        avo_ty: "[str]",
        extra_params: "",
        extra_args: "",
        v1: "[\"a\" + \"1\", \"b\"]",
        v2: "[\"c\" + \"2\"]",
        has_stored_none: false,
        check_v1: "val.len == 2 and val[0] == \"a1\"",
        check_v2: "val.len == 1 and val[0] == \"c2\"",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t14b_list_rec",
        batch: 3,
        avo_ty: "[Rec]",
        extra_params: "",
        extra_args: "",
        v1: "[Rec { x: 3, name: \"lr1\" + \"!\" }]",
        v2: "[Rec { x: 4, name: \"lr2\" + \"!\" }, Rec { x: 5, name: \"lr3\" }]",
        has_stored_none: false,
        check_v1: "val.len == 1 and val[0].x == 3",
        check_v2: "val.len == 2 and val[1].x == 5",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t15_nested_map",
        batch: 3,
        avo_ty: "{i64: str}",
        extra_params: "",
        extra_args: "",
        v1: "{10: \"m1\" + \"!\"}",
        v2: "{20: \"m2\" + \"!\", 30: \"m3\"}",
        has_stored_none: false,
        check_v1: "val.len == 1 and val[10] == \"m1!\"",
        check_v2: "val.len == 2 and val[20] == \"m2!\"",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t16_fn",
        batch: 3,
        avo_ty: "fn(i64) -> i64",
        extra_params: "",
        extra_args: "",
        v1: "add_one",
        v2: "add_ten",
        has_stored_none: false,
        check_v1: "val(5) == 6",
        check_v2: "val(5) == 15",
        match_optional: true,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t17_id",
        batch: 3,
        avo_ty: "Id<Item>",
        extra_params: ", id1: Id<Item>, id2: Id<Item>",
        extra_args: ", id1, id2",
        v1: "id1",
        v2: "id2",
        has_stored_none: false,
        check_v1: "val == id1",
        check_v2: "val == id2",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t18_opt_id",
        batch: 3,
        avo_ty: "Id<Item>?",
        extra_params: ", id1: Id<Item>, id2: Id<Item>",
        extra_args: ", id1, id2",
        v1: "Some(id1)",
        v2: "Some(id2)",
        has_stored_none: true,
        check_v1: "val == Some(id1)",
        check_v2: "val == Some(id2)",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    TypeSpec {
        id: "t22_nested_str_list",
        batch: 3,
        avo_ty: "[[str]]",
        extra_params: "",
        extra_args: "",
        v1: "[[\"x\" + \"1\"], [\"y\"]]",
        v2: "[[\"z\" + \"2\"]]",
        has_stored_none: false,
        check_v1: "val.len == 2 and val[0][0] == \"x1\"",
        check_v2: "val.len == 1 and val[0][0] == \"z2\"",
        match_optional: false,
        outcome: MatrixOutcome::Pass,
    },
    // T23 has no direct Avocet source type; verified in `avocet-rt` unit & proptest suites.
    TypeSpec {
        id: "t23_indirect_32b_align16",
        batch: 0,
        avo_ty: "<indirect 32B/align 16>",
        extra_params: "",
        extra_args: "",
        v1: "",
        v2: "",
        has_stored_none: false,
        check_v1: "",
        check_v2: "",
        match_optional: false,
        outcome: MatrixOutcome::RuntimeOnly(
            "verified in runtime/avocet-rt/src/values.rs and tests/rt_map_storage_tests.rs",
        ),
    },
];

fn assert_opt_some(expr: &str, check: &str, _match_optional: bool) -> String {
    format!(
        "    match {expr} {{\n        Some(val) => {{ assert {check} }}\n        none => {{ assert false }}\n    }}\n"
    )
}

fn assert_opt_none(expr: &str) -> String {
    format!(
        "    match {expr} {{\n        none => {{}}\n        Some(_) => {{ assert false }}\n    }}\n"
    )
}

fn assert_opt_stored_none(expr: &str) -> String {
    format!(
        "    match {expr} {{\n        Some(inner) => match inner {{\n            none => {{}}\n            Some(_) => {{ assert false }}\n        }}\n        none => {{ assert false }}\n    }}\n"
    )
}

/// Generates `O1`..`O9` + Cranelift->LLVM + LLVM->Cranelift functions for one `TypeSpec` from a
/// single shared template.
fn render_type_functions(spec: &TypeSpec) -> String {
    let id = spec.id;
    let ty = spec.avo_ty;
    let extra_params = spec.extra_params;
    let extra_args = spec.extra_args;
    let extra_params_leading = extra_params.trim_start_matches(", ");
    let extra_args_leading = extra_args.trim_start_matches(", ");
    let v1 = spec.v1;
    let v2 = spec.v2;
    let mut out = String::new();

    // O8 helper: early return cleans up local Map; non-early path returns an owned value
    // that outlives the local Map.
    if ty == "()" {
        let _ = writeln!(
            out,
            "fn llvm_early_return_{id}(take_early: bool{extra_params}) {{\n\
             \x20   let mut local: {{i64: {ty}}} = {{1: {v1}}}\n\
             \x20   local[2] = {v2}\n\
             \x20   if take_early {{\n\
             \x20       let _ = local[1]\n\
             \x20       return\n\
             \x20   }}\n\
             \x20   let _ = local[2]\n\
             }}\n"
        );
    } else {
        let _ = writeln!(
            out,
            "fn llvm_early_return_{id}(take_early: bool{extra_params}) -> {ty} {{\n\
             \x20   let mut local: {{i64: {ty}}} = {{1: {v1}}}\n\
             \x20   local[2] = {v2}\n\
             \x20   if take_early {{\n\
             \x20       return local[1]\n\
             \x20   }}\n\
             \x20   let out = local[2]\n\
             \x20   return out\n\
             }}\n"
        );
    }

    // Core LLVM operation suite: O1..O9 (O2 missing-key trap is verified separately).
    let _ = writeln!(out, "fn llvm_ops_{id}({extra_params_leading}) -> i64 {{");
    // O1: Create, insert, len
    let _ = writeln!(out, "    let mut m: {{i64: {ty}}} = {{1: {v1}}}");
    let _ = writeln!(out, "    m[2] = {v2}");
    if spec.has_stored_none {
        let _ = writeln!(out, "    m[3] = none");
        let _ = writeln!(out, "    assert m.len == 3");
    } else {
        let _ = writeln!(out, "    assert m.len == 2");
    }
    // O2 (hit): index lookup
    let _ = writeln!(out, "    let val = m[1]");
    let _ = writeln!(out, "    assert {}", spec.check_v1);
    let _ = writeln!(out, "    let val = m[2]");
    let _ = writeln!(out, "    assert {}", spec.check_v2);
    // O3: get hit, miss, stored none
    out.push_str(&assert_opt_some(
        "m.get(1)",
        spec.check_v1,
        spec.match_optional,
    ));
    out.push_str(&assert_opt_none("m.get(999)"));
    if spec.has_stored_none {
        out.push_str(&assert_opt_stored_none("m.get(3)"));
    }
    // O4: contains hit & miss
    let _ = writeln!(out, "    assert m.contains(1)");
    let _ = writeln!(out, "    assert not m.contains(999)");
    // O5: duplicate-key replacement & index assignment
    let _ = writeln!(out, "    m[1] = {v2}");
    let _ = writeln!(out, "    let val = m[1]");
    let _ = writeln!(out, "    assert {}", spec.check_v2);
    let _ = writeln!(out, "    m[1] = {v1}");
    let _ = writeln!(
        out,
        "    assert m.len == {}",
        if spec.has_stored_none { 3 } else { 2 }
    );
    // O6: remove miss, hit, stored none
    out.push_str(&assert_opt_none("m.remove(999)"));
    out.push_str(&assert_opt_some(
        "m.remove(2)",
        spec.check_v2,
        spec.match_optional,
    ));
    let _ = writeln!(out, "    assert not m.contains(2)");
    if spec.has_stored_none {
        out.push_str(&assert_opt_stored_none("m.remove(3)"));
        let _ = writeln!(out, "    assert not m.contains(3)");
    }
    // O7: snapshot & COW alias preservation
    let _ = writeln!(out, "    let snap = m");
    let _ = writeln!(out, "    m[1] = {v2}");
    let _ = writeln!(out, "    m[50] = {v2}");
    let _ = writeln!(out, "    let val = snap[1]");
    let _ = writeln!(out, "    assert {}", spec.check_v1);
    let _ = writeln!(out, "    assert not snap.contains(50)");
    let _ = writeln!(out, "    let val = m[1]");
    let _ = writeln!(out, "    assert {}", spec.check_v2);
    let _ = writeln!(out, "    assert m.contains(50)");
    // O8: returned values outlive local Map + early return cleanup
    if ty == "()" {
        let _ = writeln!(out, "    llvm_early_return_{id}(true{extra_args})");
        let _ = writeln!(out, "    llvm_early_return_{id}(false{extra_args})");
    } else {
        let _ = writeln!(
            out,
            "    let val = llvm_early_return_{id}(true{extra_args})"
        );
        let _ = writeln!(out, "    assert {}", spec.check_v1);
        let _ = writeln!(
            out,
            "    let val = llvm_early_return_{id}(false{extra_args})"
        );
        let _ = writeln!(out, "    assert {}", spec.check_v2);
    }
    // O9: HashMap growth & slot rehashing (>= 64 entries)
    let _ = writeln!(out, "    let mut big: {{i64: {ty}}} = {{:}}");
    let _ = writeln!(out, "    let mut i = 0");
    let _ = writeln!(out, "    while i < 72 {{");
    let _ = writeln!(out, "        if i % 2 == 0 {{");
    let _ = writeln!(out, "            big[i] = {v1}");
    let _ = writeln!(out, "        }} else {{");
    let _ = writeln!(out, "            big[i] = {v2}");
    let _ = writeln!(out, "        }}");
    let _ = writeln!(out, "        i += 1");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "    assert big.len == 72");
    let _ = writeln!(out, "    let val = big[0]");
    let _ = writeln!(out, "    assert {}", spec.check_v1);
    let _ = writeln!(out, "    let val = big[71]");
    let _ = writeln!(out, "    assert {}", spec.check_v2);
    let _ = writeln!(out, "    let mut r = 0");
    let _ = writeln!(out, "    while r < 10 {{");
    let _ = writeln!(out, "        let _ = big.remove(r)");
    let _ = writeln!(out, "        r += 1");
    let _ = writeln!(out, "    }}");
    let _ = writeln!(out, "    assert big.len == 62");
    let _ = writeln!(out, "    return big.len");
    let _ = writeln!(out, "}}\n");

    // Mode 4 (Cranelift -> LLVM) & Mode 5 (LLVM -> Cranelift):
    for (maker_prefix, consumer_prefix, maker_clif, consumer_clif) in [
        ("clif_make", "llvm_consume", true, false),
        ("llvm_make", "clif_consume", false, true),
    ] {
        let _ = writeln!(
            out,
            "fn {maker_prefix}_{id}({extra_params_leading}) -> {{i64: {ty}}} {{"
        );
        if maker_clif {
            let _ = writeln!(out, "    let mut _cp = std.arena.Pool.new<i64>()");
            let _ = writeln!(out, "    let _cid = _cp.insert(0)");
            let _ = writeln!(out, "    let _ = \"{{_cid.index}}\"");
        }
        let _ = writeln!(out, "    let mut m: {{i64: {ty}}} = {{1: {v1}, 2: {v2}}}");
        if spec.has_stored_none {
            let _ = writeln!(out, "    m[3] = none");
        }
        let _ = writeln!(out, "    return m");
        let _ = writeln!(out, "}}\n");

        let _ = writeln!(
            out,
            "fn {consumer_prefix}_{id}(m_in: {{i64: {ty}}}{extra_params}) -> i64 {{"
        );
        if consumer_clif {
            let _ = writeln!(out, "    let mut _cp = std.arena.Pool.new<i64>()");
            let _ = writeln!(out, "    let _cid = _cp.insert(0)");
            let _ = writeln!(out, "    let _ = \"{{_cid.index}}\"");
        }
        let _ = writeln!(out, "    let mut m = m_in");
        let _ = writeln!(out, "    let snap = m");
        let _ = writeln!(out, "    assert m.contains(1)");
        let _ = writeln!(out, "    let val = m[1]");
        let _ = writeln!(out, "    assert {}", spec.check_v1);
        out.push_str(&assert_opt_some(
            "m.get(2)",
            spec.check_v2,
            spec.match_optional,
        ));
        if spec.has_stored_none {
            out.push_str(&assert_opt_stored_none("m.get(3)"));
        }
        // COW mutation + removal across backend boundary
        let _ = writeln!(out, "    m[1] = {v2}");
        let _ = writeln!(out, "    m[4] = {v2}");
        out.push_str(&assert_opt_some(
            "m.remove(2)",
            spec.check_v2,
            spec.match_optional,
        ));
        let _ = writeln!(out, "    let val = snap[1]");
        let _ = writeln!(out, "    assert {}", spec.check_v1);
        let _ = writeln!(out, "    let val = snap[2]");
        let _ = writeln!(out, "    assert {}", spec.check_v2);
        let _ = writeln!(out, "    assert not snap.contains(4)");
        let _ = writeln!(out, "    return m.len + snap.len");
        let _ = writeln!(out, "}}\n");
    }

    let _ = extra_args_leading;
    out
}

fn generate_batch_source(batch: u8) -> (String, Vec<String>, i64) {
    let specs: Vec<&TypeSpec> = MATRIX_SPEC
        .iter()
        .filter(|s| s.batch == batch && s.outcome == MatrixOutcome::Pass)
        .collect();
    assert!(!specs.is_empty());

    let mut src = String::new();
    if batch == 1 {
        src.push_str("use std.time\n\n");
    }
    if batch == 2 || batch == 3 {
        src.push_str("struct Rec { x: i64, name: str }\n");
    }
    if batch == 2 {
        src.push_str(
            "enum Choice { Red, Num(i64), Txt(str) }\n\
             struct Chain { v: i64, next: Chain? }\n\
             struct Gen<T> { value: T }\n\n",
        );
    }
    if batch == 3 {
        src.push_str(
            "struct Item { value: i64 }\n\
             fn add_one(x: i64) -> i64 { return x + 1 }\n\
             fn add_ten(x: i64) -> i64 { return x + 10 }\n\n",
        );
    }

    let mut expected_llvm_fns = Vec::new();
    for spec in &specs {
        src.push_str(&render_type_functions(spec));
        expected_llvm_fns.push(format!("llvm_early_return_{}", spec.id));
        expected_llvm_fns.push(format!("llvm_ops_{}", spec.id));
        expected_llvm_fns.push(format!("llvm_make_{}", spec.id));
        expected_llvm_fns.push(format!("llvm_consume_{}", spec.id));
    }

    // Runner function
    let mut expected_total: i64 = 0;
    let runner_sig = match batch {
        1 => "fn run_batch(d1: time.Duration, d2: time.Duration) -> i64 {",
        3 => "fn run_batch(id1: Id<Item>, id2: Id<Item>) -> i64 {",
        _ => "fn run_batch() -> i64 {",
    };
    let _ = writeln!(src, "{runner_sig}");
    let _ = writeln!(src, "    let mut total = 0");
    for spec in &specs {
        let id = spec.id;
        let args_lead = spec.extra_args.trim_start_matches(", ");
        let args_trail = spec.extra_args;
        let _ = writeln!(src, "    total += llvm_ops_{id}({args_lead})");
        let _ = writeln!(
            src,
            "    total += llvm_consume_{id}(clif_make_{id}({args_lead}){args_trail})"
        );
        let _ = writeln!(
            src,
            "    total += clif_consume_{id}(llvm_make_{id}({args_lead}){args_trail})"
        );
        // llvm_ops returns 62; each consume returns m.len + snap.len (2+2=4, or 3+3=6 if stored none).
        let consume_sum = if spec.has_stored_none { 6 } else { 4 };
        expected_total += 62 + consume_sum * 2;
    }
    let _ = writeln!(src, "    return total");
    let _ = writeln!(src, "}}\n");
    expected_llvm_fns.push("run_batch".to_string());

    let main_body = match batch {
        1 => "    let d1 = time.ms(15)\n    let d2 = time.ms(45)\n    return run_batch(d1, d2)\n",
        3 => {
            "    let mut pool = Pool.new<Item>()\n    let id1 = pool.insert(Item { value: 11 })\n    let id2 = pool.insert(Item { value: 22 })\n    return run_batch(id1, id2)\n"
        }
        _ => "    return run_batch()\n",
    };
    let _ = writeln!(
        src,
        "fn entry_score() -> i64 {{\n{main_body}}}\n\n\
         test \"matrix batch {batch}\" {{\n    assert entry_score() == {expected_total}\n}}\n\n\
         fn main() {{\n    println(entry_score())\n}}\n"
    );

    (src, expected_llvm_fns, expected_total)
}

/// Modes 1 and 2: the JIT under the strict allocation audit, and Debug.
fn verify_batch(batch: u8) {
    let dir = scratch(&format!("batch_{batch}"));
    let source = dir.join(format!("matrix_batch_{batch}.avo"));
    let (code, _, expected_total) = generate_batch_source(batch);
    fs::write(&source, &code).unwrap();

    // 1. Mode 1: JIT with strict allocation audit
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "batch {batch} JIT:\n{}", text(&jit));

    // 2. Mode 2: Debug AOT
    let debug_exe = exe(&dir, "debug");
    let dbg_build = avocet()
        .arg("build")
        .arg("-o")
        .arg(&debug_exe)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        dbg_build.status.success(),
        "batch {batch} Debug build:\n{}",
        text(&dbg_build)
    );
    let dbg_run = Command::new(&debug_exe).output().unwrap();
    assert!(
        dbg_run.status.success(),
        "batch {batch} Debug run:\n{}",
        text(&dbg_run)
    );
    let expected_stdout = format!("{expected_total}\n");
    assert_eq!(
        stdout(&dbg_run),
        expected_stdout,
        "batch {batch} Debug stdout"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// Modes 3 to 5: LLVM Release, whose functions exchange maps with Cranelift in both directions.
fn verify_batch_in_release(batch: u8) {
    let dir = scratch(&format!("batch_{batch}_release"));
    let source = dir.join(format!("matrix_batch_{batch}.avo"));
    let (code, expected_llvm_fns, expected_total) = generate_batch_source(batch);
    fs::write(&source, &code).unwrap();
    let expected_stdout = format!("{expected_total}\n");

    // 3, 4, 5. Actual LLVM Release + Cranelift->LLVM + LLVM->Cranelift + IR check
    let release_exe = exe(&dir, "release");
    let ir_path = dir.join(format!("matrix_batch_{batch}.ll"));
    let rel_build = avocet()
        .env("AVOCET_TEST_CRANELIFT_FNS", "clif_*")
        .args([
            "build",
            "--release",
            "--allow-cranelift-fallback",
            "--verbose",
            "--emit-llvm-ir",
        ])
        .arg(&ir_path)
        .arg("-o")
        .arg(&release_exe)
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        rel_build.status.success(),
        "batch {batch} Release build:\n{}",
        text(&rel_build)
    );
    let rel_run = Command::new(&release_exe).output().unwrap();
    assert!(
        rel_run.status.success(),
        "batch {batch} Release run:\n{}",
        text(&rel_run)
    );
    assert_eq!(
        stdout(&rel_run),
        expected_stdout,
        "batch {batch} Release stdout"
    );

    if used_llvm(&rel_build) {
        let stderr = String::from_utf8_lossy(&rel_build.stderr);
        // No generated `llvm_*` function or `run_batch` may fall back to Cranelift!
        for func in &expected_llvm_fns {
            assert!(
                !stderr.contains(&format!("'{func}' (")),
                "batch {batch}: '{func}' fell back to Cranelift!\n{}",
                text(&rel_build)
            );
        }
        let (llvm_selected, total_fns) = count(&rel_build, "llvm-fns");
        assert!(
            llvm_selected >= expected_llvm_fns.len(),
            "batch {batch}: expected at least {} LLVM fns, got {llvm_selected}/{total_fns}\n{}",
            expected_llvm_fns.len(),
            text(&rel_build)
        );
        let ir = fs::read_to_string(&ir_path).unwrap();
        for required in [
            "@avocet_map_new_v1(",
            "@avocet_map_insert_owned_v1(",
            "@avocet_map_get_owned_v1(",
            "@avocet_map_remove_owned_v1(",
            "@avocet_map_contains_v1(",
            "@avocet_map_cow_owned_v1(",
            "@avocet_map_drop_v1(",
        ] {
            assert!(
                ir.contains(required),
                "batch {batch}: missing {required} in IR"
            );
        }
        for forbidden in [
            "@avocet_cow_map(",
            "@avocet_map_new(",
            "@avocet_map_insert(",
            "@avocet_map_get(",
            "@avocet_map_copy(",
            "@avocet_map_drop(",
            "@avocet_value_descriptor_v1_for_",
        ] {
            assert!(
                !ir.contains(forbidden),
                "batch {batch}: unexpected legacy {forbidden} in IR"
            );
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

/// The matrix for `wasm32-wasip2`: the same results, and nothing stays allocated.
fn verify_batch_in_wasm(batch: u8) {
    let dir = scratch(&format!("wasm_batch_{batch}"));
    let source = dir.join("matrix.avo");
    let wasm = dir.join("matrix.wasm");
    let (code, _, expected) = generate_batch_source(batch);
    fs::write(&source, &code).unwrap();
    let build = avocet()
        .env("AVOCET_WASM_HEAP_STATS", "1")
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&wasm)
        .arg(&source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", text(&build));
    let run = match Command::new("wasmtime")
        .args(["run", "-C", "cache=n"])
        .arg(&wasm)
        .output()
    {
        Ok(run) => run,
        Err(error) => {
            assert!(
                std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
                "Wasmtime CLI is required: {error}"
            );
            return;
        }
    };
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(stdout(&run), format!("{expected}\n"));
    let report = String::from_utf8_lossy(&run.stderr);
    assert_eq!(report.lines().nth(3), Some("0"), "live bytes: {report}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn matrix_passes_on_wasm32_wasip2() {
    for batch in 1..=3 {
        verify_batch_in_wasm(batch);
    }
}

#[test]
fn matrix_batch1_scalars_narrow_zst_str_and_duration_pass_all_five_modes() {
    verify_batch(1);
}

#[test]
fn matrix_batch1_scalars_narrow_zst_str_and_duration_pass_all_five_modes_in_llvm_release() {
    verify_batch_in_release(1);
}

#[test]
fn matrix_batch2_products_variants_optionals_recursive_and_generics_pass_all_five_modes() {
    verify_batch(2);
}

#[test]
fn matrix_batch2_products_variants_optionals_recursive_and_generics_pass_all_five_modes_in_llvm_release()
 {
    verify_batch_in_release(2);
}

#[test]
fn matrix_batch3_containers_callables_and_two_word_ids_pass_all_five_modes() {
    verify_batch(3);
}

#[test]
fn matrix_batch3_containers_callables_and_two_word_ids_pass_all_five_modes_in_llvm_release() {
    verify_batch_in_release(3);
}

#[test]
fn matrix_catalog_accounts_for_all_23_representative_types_without_silent_skips() {
    assert_eq!(MATRIX_SPEC.len(), 27);
    let pass_count = MATRIX_SPEC
        .iter()
        .filter(|s| s.outcome == MatrixOutcome::Pass)
        .count();
    let runtime_only: Vec<_> = MATRIX_SPEC
        .iter()
        .filter(|s| matches!(s.outcome, MatrixOutcome::RuntimeOnly(_)))
        .collect();
    assert_eq!(pass_count, 26);
    assert_eq!(runtime_only.len(), 1);
    assert_eq!(runtime_only[0].id, "t23_indirect_32b_align16");
}

fn missing_key_trap_in_jit(name: &str, header: &str, body: &str) {
    let dir = scratch(&format!("o2_trap_jit_{name}"));
    let single = dir.join(format!("trap_{name}.avo"));
    fs::write(&single, format!("{header}fn main() {{\n    {body}\n}}\n")).unwrap();
    let jit = avocet().arg("run").arg(&single).output().unwrap();
    assert!(
        !jit.status.success(),
        "missing key trap ({name}) should fail in JIT:\n{}",
        text(&jit)
    );
    let _ = fs::remove_dir_all(&dir);
}

fn missing_key_trap_in_executables(name: &str, header: &str, body: &str) {
    let dir = scratch(&format!("o2_trap_aot_{name}"));
    let single = dir.join(format!("aot_trap_{name}.avo"));
    fs::write(&single, format!("{header}fn main() {{\n    {body}\n}}\n")).unwrap();
    let dbg_exe = exe(&dir, &format!("dbg_{name}"));
    let dbg_build = avocet()
        .arg("build")
        .arg("-o")
        .arg(&dbg_exe)
        .arg(&single)
        .output()
        .unwrap();
    assert!(dbg_build.status.success(), "{}", text(&dbg_build));
    let dbg_run = Command::new(&dbg_exe).output().unwrap();
    assert!(
        !dbg_run.status.success(),
        "missing key trap ({name}) should trap in Debug:\n{}",
        text(&dbg_run)
    );

    let rel_exe = exe(&dir, &format!("rel_{name}"));
    let rel_build = avocet()
        .args(["build", "--release", "--verbose", "-o"])
        .arg(&rel_exe)
        .arg(&single)
        .output()
        .unwrap();
    assert!(rel_build.status.success(), "{}", text(&rel_build));
    if used_llvm(&rel_build) {
        assert_eq!(
            count(&rel_build, "llvm-fns"),
            (1, 1),
            "{}",
            text(&rel_build)
        );
    }
    let rel_run = Command::new(&rel_exe).output().unwrap();
    assert!(
        !rel_run.status.success(),
        "missing key trap ({name}) should trap in LLVM Release:\n{}",
        text(&rel_run)
    );
    let _ = fs::remove_dir_all(&dir);
}

/// `O2` missing-key traps: every category in the JIT, and one per storage class (`i64`, `()`,
/// `Rec`, `Id<Item>?`) in Debug and LLVM Release.
macro_rules! missing_key_trap_tests {
    ($($name:ident: $header:literal, $body:literal, [$($check:ident)*];)*) => {
        mod o2_missing_map_key_traps {$(
            mod $name {$(
                #[test]
                fn $check() {
                    super::super::$check(stringify!($name), $header, $body);
                }
            )*}
        )*}
    };
}

missing_key_trap_tests! {
    i64: "",
        "let m: {i64: i64} = {1: 10}\nlet _ = m[99]",
        [missing_key_trap_in_jit missing_key_trap_in_executables];
    bool: "",
        "let m: {i64: bool} = {1: true}\nlet _ = m[99]",
        [missing_key_trap_in_jit];
    f32: "",
        "let m: {i64: f32} = {1: f32(1.5)}\nlet _ = m[99]",
        [missing_key_trap_in_jit];
    unit: "",
        "let m: {i64: ()} = {1: ()}\nlet _ = m[99]",
        [missing_key_trap_in_jit missing_key_trap_in_executables];
    str: "",
        "let m: {i64: str} = {1: \"a\"}\nlet _ = m[99]",
        [missing_key_trap_in_jit];
    rec: "struct Rec { x: i64, name: str }\n",
        "let m: {i64: Rec} = {1: Rec { x: 1, name: \"a\" }}\nlet _ = m[99]",
        [missing_key_trap_in_jit missing_key_trap_in_executables];
    id: "struct Item { v: i64 }\n",
        "let mut pool = Pool.new<Item>()\nlet id = pool.insert(Item { v: 1 })\nlet m: {i64: Id<Item>} = {1: id}\nlet _ = m[99]",
        [missing_key_trap_in_jit];
    opt_id: "struct Item { v: i64 }\n",
        "let mut pool = Pool.new<Item>()\nlet id = pool.insert(Item { v: 1 })\nlet m: {i64: Id<Item>?} = {1: Some(id)}\nlet _ = m[99]",
        [missing_key_trap_in_jit missing_key_trap_in_executables];
}

#[test]
fn key_kinds_matrix_covers_i64_bool_and_distinct_heap_str_keys() {
    let dir = scratch("key_kinds");
    let source = dir.join("key_kinds.avo");
    fs::write(
        &source,
        r#"fn llvm_i64_keys() -> i64 {
    let mut m1: {i64: i64} = {1: 10, 2: 20}
    let mut m2: {i64: str} = {1: "a" + "!", 2: "b" + "!"}
    let s1 = m1
    let s2 = m2
    m1[1] = 11
    m2[1] = "aa" + "!"
    assert m1.contains(1) and not m1.contains(9)
    assert m1.get(2) == Some(20) and m1.get(9) == none
    assert m1.remove(2) == Some(20) and s1[1] == 10 and s1[2] == 20
    assert m2.contains(2) and m2.get(1) == Some("aa!")
    assert m2.remove(2) == Some("b!") and s2[1] == "a!" and s2[2] == "b!"
    return m1.len + s1.len + m2.len + s2.len
}

fn llvm_bool_keys() -> i64 {
    let mut m1: {bool: i64} = {false: 100, true: 200}
    let mut m2: {bool: str} = {false: "no" + "!", true: "yes" + "!"}
    let s1 = m1
    let s2 = m2
    m1[false] = 101
    m2[true] = "yep" + "!"
    assert m1.contains(false) and m1.contains(true)
    assert m1.get(false) == Some(101) and m1.remove(true) == Some(200)
    assert not m1.contains(true) and m1.get(true) == none and s1[false] == 100 and s1[true] == 200
    assert m2.get(true) == Some("yep!") and m2.remove(false) == Some("no!")
    assert not m2.contains(false) and s2[false] == "no!" and s2[true] == "yes!"
    return m1.len + s1.len + m2.len + s2.len
}

fn llvm_str_keys() -> i64 {
    // Distinct heap string allocations with identical contents must compare equal as keys.
    let k_insert = "key_" + "alpha"
    let k_lookup = "key_al" + "pha"
    let k_replace = "k" + "ey_alpha"
    let k_remove = "key_alp" + "ha"
    let k_miss = "key_" + "missing"

    let mut m1: {str: i64} = {:}
    m1[k_insert] = 10
    m1["other" + "!"] = 20
    let s1 = m1
    assert m1.contains(k_lookup)
    assert not m1.contains(k_miss)
    assert m1[k_lookup] == 10
    assert m1.get(k_lookup) == Some(10)
    assert m1.get(k_miss) == none
    m1[k_replace] = 77
    assert m1.len == 2
    assert m1[k_lookup] == 77
    assert s1[k_lookup] == 10
    assert m1.remove(k_remove) == Some(77)
    assert not m1.contains(k_lookup)
    assert m1.remove(k_lookup) == none

    let mut m2: {str: str} = {:}
    m2["h" + "ello"] = "world" + "!"
    let s2 = m2
    assert m2.contains("hel" + "lo")
    assert m2.get("he" + "llo") == Some("world!")
    m2["hell" + "o"] = "updated" + "!"
    assert m2["he" + "llo"] == "updated!"
    assert s2["hel" + "lo"] == "world!"
    assert m2.remove("h" + "ello") == Some("updated!")
    assert m2.len == 0 and s2.len == 1
    return m1.len + s1.len + m2.len + s2.len
}

fn clif_make_str_map() -> {str: str} {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let mut m: {str: str} = {:}
    m["cross_" + "key"] = "from_clif" + "!"
    return m
}

fn llvm_consume_str_map(m_in: {str: str}) -> i64 {
    let mut m = m_in
    let snap = m
    assert m.contains("cross_k" + "ey")
    assert m.get("cross" + "_key") == Some("from_clif!")
    m["cros" + "s_key"] = "from_llvm" + "!"
    assert snap["cross_" + "key"] == "from_clif!"
    assert m.remove("cr" + "oss_key") == Some("from_llvm!")
    return m.len + snap.len
}

fn llvm_make_bool_map() -> {bool: str} {
    return {false: "f" + "!", true: "t" + "!"}
}

fn clif_consume_bool_map(m_in: {bool: str}) -> i64 {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let mut m = m_in
    let snap = m
    assert m.get(false) == Some("f!")
    m[false] = "changed" + "!"
    assert snap[false] == "f!"
    assert m.remove(true) == Some("t!")
    return m.len + snap.len
}

fn run_keys() -> i64 {
    return llvm_i64_keys()
        + llvm_bool_keys()
        + llvm_str_keys()
        + llvm_consume_str_map(clif_make_str_map())
        + clif_consume_bool_map(llvm_make_bool_map())
}

test "key kinds matrix" {
    assert run_keys() == 20
}

fn main() {
    println(run_keys())
}
"#,
    )
    .unwrap();

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&source)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));

    let dbg_exe = exe(&dir, "dbg");
    let dbg_b = avocet()
        .arg("build")
        .arg("-o")
        .arg(&dbg_exe)
        .arg(&source)
        .output()
        .unwrap();
    assert!(dbg_b.status.success(), "{}", text(&dbg_b));
    assert_eq!(stdout(&Command::new(&dbg_exe).output().unwrap()), "20\n");

    let rel_exe = exe(&dir, "rel");
    let rel_b = avocet()
        .env("AVOCET_TEST_CRANELIFT_FNS", "clif_*")
        .args([
            "build",
            "--release",
            "--allow-cranelift-fallback",
            "--verbose",
            "-o",
        ])
        .arg(&rel_exe)
        .arg(&source)
        .output()
        .unwrap();
    assert!(rel_b.status.success(), "{}", text(&rel_b));
    if used_llvm(&rel_b) {
        let stderr = String::from_utf8_lossy(&rel_b.stderr);
        for f in [
            "llvm_i64_keys",
            "llvm_bool_keys",
            "llvm_str_keys",
            "llvm_consume_str_map",
            "llvm_make_bool_map",
            "run_keys",
            "main",
        ] {
            assert!(!stderr.contains(&format!("'{f}' (")), "{}", text(&rel_b));
        }
    }
    assert_eq!(stdout(&Command::new(&rel_exe).output().unwrap()), "20\n");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mixed_workspace_package_boundaries_cover_composite_optional_and_id_maps() {
    let dir = scratch("mixed_ws_matrix");
    let ws = dir.join("ws");
    fs::create_dir_all(ws.join("types/src")).unwrap();
    fs::create_dir_all(ws.join("clif_pkg/src")).unwrap();
    fs::create_dir_all(ws.join("llvm_pkg/src")).unwrap();
    fs::create_dir_all(ws.join("app/src")).unwrap();

    fs::write(
        ws.join("Avocet.toml"),
        "[workspace]\nmembers = [\"types\", \"clif_pkg\", \"llvm_pkg\", \"app\"]\n",
    )
    .unwrap();
    fs::write(
        ws.join("types/Avocet.toml"),
        "[package]\nname = \"types\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        ws.join("types/src/lib.avo"),
        "pub struct Rec {\n    pub x: i64\n    pub label: str\n}\n\npub struct Item {\n    pub value: i64\n}\n\npub enum Choice {\n    Empty\n    Num(i64)\n    Txt(str)\n}\n",
    )
    .unwrap();

    fs::write(
        ws.join("clif_pkg/Avocet.toml"),
        "[package]\nname = \"clif_pkg\"\nversion = \"0.1.0\"\n\n[dependencies]\ntypes = { path = \"../types\" }\n",
    )
    .unwrap();
    fs::write(
        ws.join("clif_pkg/src/lib.avo"),
        r#"use types

pub fn make_u8() -> {i64: u8} {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    return {1: u8(200), 2: u8(255)}
}

pub fn mutate_rec(m_in: {str: types.Rec}) -> i64 {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let mut m = m_in
    let snap = m
    assert m["a"].x == 10
    m["a"] = types.Rec { x: 99, label: "clif" + "!" }
    assert snap["a"].x == 10
    match m.remove("b") {
        Some(r) => { assert r.x == 20 }
        none => { assert false }
    }
    return m["a"].x + snap["b"].x
}

pub fn make_opt_id(id: Id<types.Item>) -> {i64: Id<types.Item>?} {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    return {1: Some(id), 2: none}
}

pub fn read_nested_opt(m_in: {i64: (i64?)?}) -> i64 {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    let mut m = m_in
    let snap = m
    assert m.get(1) == Some(Some(Some(7)))
    assert m.get(2) == Some(Some(none))
    assert m.get(3) == Some(none)
    assert m.get(4) == none
    m[1] = none
    assert snap[1] == Some(Some(7))
    return m.len + snap.len
}

pub fn make_result_map() -> {i64: Result<i64, str>} {
    let mut _cp = std.arena.Pool.new<i64>()
    let _cid = _cp.insert(0)
    let _ = "{_cid.index}"
    return {1: Ok(5), 2: Err("e" + "!")}
}
"#,
    )
    .unwrap();

    fs::write(
        ws.join("llvm_pkg/Avocet.toml"),
        "[package]\nname = \"llvm_pkg\"\nversion = \"0.1.0\"\n\n[dependencies]\ntypes = { path = \"../types\" }\n",
    )
    .unwrap();
    fs::write(
        ws.join("llvm_pkg/src/lib.avo"),
        r#"use types

pub fn consume_u8(m_in: {i64: u8}) -> i64 {
    let mut m = m_in
    let snap = m
    assert m[1] == u8(200)
    assert m.get(2) == Some(u8(255))
    m[1] = u8(12)
    assert snap[1] == u8(200)
    assert m.remove(2) == Some(u8(255))
    return i64(m[1]) + i64(snap[2])
}

pub fn make_rec() -> {str: types.Rec} {
    return {
        "a": types.Rec { x: 10, label: "llvm_a" + "!" },
        "b": types.Rec { x: 20, label: "llvm_b" + "!" },
    }
}

pub fn consume_opt_id(pool: Pool<types.Item>, m_in: {i64: Id<types.Item>?}, id: Id<types.Item>) -> i64 {
    let mut m = m_in
    let snap = m
    assert m.get(1) == Some(Some(id))
    assert m.get(2) == Some(none)
    assert m.get(9) == none
    assert m.remove(2) == Some(none)
    m[1] = none
    assert snap.get(1) == Some(Some(id))
    let item = pool.get(id) ?? types.Item { value: -1 }
    return item.value + m.len + snap.len
}

pub fn make_nested_opt() -> {i64: (i64?)?} {
    return {1: Some(Some(7)), 2: Some(none), 3: none}
}

pub fn consume_result_map(m_in: {i64: Result<i64, str>}) -> i64 {
    let mut m = m_in
    let snap = m
    assert m.get(1) == Some(Ok(5))
    assert m.get(2) == Some(Err("e!"))
    m[2] = Ok(8)
    assert snap[2] == Err("e!")
    assert m.remove(1) == Some(Ok(5))
    return m.len + snap.len
}
"#,
    )
    .unwrap();

    fs::write(
        ws.join("app/Avocet.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\ntypes = { path = \"../types\" }\nclif_pkg = { path = \"../clif_pkg\" }\nllvm_pkg = { path = \"../llvm_pkg\" }\n",
    )
    .unwrap();
    fs::write(
        ws.join("app/src/main.avo"),
        r#"use types
use clif_pkg
use llvm_pkg

fn run_ws() -> i64 {
    let mut pool = Pool.new<types.Item>()
    let id = pool.insert(types.Item { value: 40 })
    let s1 = llvm_pkg.consume_u8(clif_pkg.make_u8())
    let s2 = clif_pkg.mutate_rec(llvm_pkg.make_rec())
    let s3 = llvm_pkg.consume_opt_id(pool, clif_pkg.make_opt_id(id), id)
    let s4 = clif_pkg.read_nested_opt(llvm_pkg.make_nested_opt())
    let s5 = llvm_pkg.consume_result_map(clif_pkg.make_result_map())
    return s1 + s2 + s3 + s4 + s5
}

test "mixed package boundaries" {
    assert run_ws() == 438
}

pub fn main() {
    println(run_ws())
}
"#,
    )
    .unwrap();

    let manifest = ws.join("Avocet.toml");
    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .args(["test", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap();
    assert!(jit.status.success(), "{}", text(&jit));

    let dbg_exe = exe(&dir, "ws_dbg");
    let dbg_b = avocet()
        .args(["build", "--manifest-path"])
        .arg(&manifest)
        .arg("-o")
        .arg(&dbg_exe)
        .output()
        .unwrap();
    assert!(dbg_b.status.success(), "{}", text(&dbg_b));
    assert_eq!(stdout(&Command::new(&dbg_exe).output().unwrap()), "438\n");

    let rel_exe = exe(&dir, "ws_rel");
    let rel_b = avocet()
        .env("AVOCET_TEST_CRANELIFT_FNS", "clif_pkg.*")
        .args([
            "build",
            "--release",
            "--allow-cranelift-fallback",
            "--verbose",
            "--manifest-path",
        ])
        .arg(&manifest)
        .arg("-o")
        .arg(&rel_exe)
        .output()
        .unwrap();
    assert!(rel_b.status.success(), "{}", text(&rel_b));
    if used_llvm(&rel_b) {
        let stderr = String::from_utf8_lossy(&rel_b.stderr);
        for llvm_fn in [
            "consume_u8",
            "make_rec",
            "consume_opt_id",
            "make_nested_opt",
            "consume_result_map",
            "run_ws",
            "main",
        ] {
            assert!(
                !stderr.contains(&format!("'{llvm_fn}' (")),
                "expected LLVM for '{llvm_fn}':\n{}",
                text(&rel_b)
            );
        }
        let (llvm_mods, total_mods) = count(&rel_b, "llvm-modules");
        assert!(llvm_mods >= 2, "{llvm_mods}/{total_mods}\n{}", text(&rel_b));
    }
    assert_eq!(stdout(&Command::new(&rel_exe).output().unwrap()), "438\n");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn check_run_build_parity_matches_matrix_contract() {
    let dir = scratch("parity");

    // Rejected Map values report identical diagnostics across check/run/build: scope-bound
    //    values in the front end (`E2044`, RFC-0025 §4), unsupported native values as `E4017`.
    let unsupported_cases = [
        (
            "scoped_enum",
            "enum Wrap {\n    One(TaskHandle<i64>)\n}\nfn main() {\n    let m: {i64: Wrap} = {:}\n    println(m.len)\n}\n",
            "E2044",
            "Enum variant 'Wrap.One' cannot store 'TaskHandle'",
        ),
        (
            "scoped_handle",
            "fn main() {\n    let m: {i64: TaskHandle<i64>} = {:}\n    println(m.len)\n}\n",
            "E2044",
            "scope-bound 'TaskHandle<i64>'",
        ),
        (
            "unsupported_key_fn_value",
            "fn main() {\n    let m: {i64: fn({u8: i64}) -> ()} = {:}\n    println(m.len)\n}\n",
            "E4017",
            "callable ABI",
        ),
    ];

    for (name, source_code, expected_code, expected_reason) in unsupported_cases {
        let path = dir.join(format!("{name}.avo"));
        fs::write(&path, source_code).unwrap();
        let mut reports = Vec::new();
        for cmd in ["check", "run", "build"] {
            let mut command = avocet();
            command.args([cmd, "--error-format", "ai-json"]);
            if cmd == "build" {
                command.arg("-o").arg(exe(&dir, name));
            }
            let out = command.arg(&path).output().unwrap();
            assert_eq!(out.status.code(), Some(1), "{name}/{cmd}: {}", text(&out));
            let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let diag = &report["diagnostics"][0];
            assert_eq!(diag["code"], expected_code, "{name}/{cmd}: {report}");
            assert!(
                diag.to_string().contains(expected_reason),
                "{name}/{cmd}: expected '{expected_reason}' in {report}"
            );
            reports.push(report);
        }
        assert_eq!(reports[0], reports[1], "{name}: check vs run mismatch");
        assert_eq!(reports[0], reports[2], "{name}: check vs build mismatch");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cranelift_map_slot_canary_and_poisoning_guard_all_value_widths() {
    let dir = scratch("slot_canary");
    let src = dir.join("slot_canary.avo");
    fs::write(
        &src,
        r#"struct Item {
    val: i64
    name: str
}

fn check_canary_widths() -> i64 {
    let mut mu: {i64: ()} = {1: ()}
    assert mu.get(1) == Some(())
    assert mu.get(9) == none
    mu[2] = ()
    assert mu.remove(1) == Some(())
    assert mu.remove(9) == none

    let mut mb: {i64: bool} = {1: false, 2: true}
    assert mb[1] == false
    assert mb[2] == true
    assert mb.get(1) == Some(false)
    assert mb.get(9) == none
    mb[1] = true
    assert mb.remove(1) == Some(true)
    assert mb.remove(9) == none

    let mut m8: {i64: u8} = {1: u8(0), 2: u8(255)}
    assert m8[1] == u8(0)
    assert m8[2] == u8(255)
    assert m8.get(2) == Some(u8(255))
    assert m8.get(9) == none
    m8[1] = u8(42)
    assert m8.remove(1) == Some(u8(42))

    let mut m32: {i64: i32} = {1: i32(-7), 2: i32(123456)}
    assert m32[1] == i32(-7)
    assert m32.get(2) == Some(i32(123456))
    assert m32.remove(1) == Some(i32(-7))

    let mut mf: {i64: f32} = {1: f32(1.5), 2: f32(-0.25)}
    assert mf[1] == f32(1.5)
    assert mf.get(2) == Some(f32(-0.25))
    assert mf.remove(1) == Some(f32(1.5))

    let mut mr: {str: Item} = {"a": Item { val: 10, name: "x" + "!" }}
    let snap = mr
    mr["a"] = Item { val: 20, name: "y" + "!" }
    assert snap["a"].val == 10
    assert mr["a"].val == 20
    match mr.remove("a") {
        Some(it) => { assert it.val == 20 }
        none => { assert false }
    }

    let mut pool = Pool.new<Item>()
    let id1 = pool.insert(Item { val: 7, name: "p1" })
    let id2 = pool.insert(Item { val: 8, name: "p2" })
    let mut mid: {i64: Id<Item>?} = {1: Some(id1), 2: none}
    assert mid.get(1) == Some(Some(id1))
    assert mid.get(2) == Some(none)
    assert mid.get(9) == none
    mid[2] = Some(id2)
    assert mid.remove(1) == Some(Some(id1))
    assert mid.remove(9) == none
    return mu.len + mb.len + m8.len + m32.len + mf.len + snap.len + mid.len
}

pub fn main() {
    println(check_canary_widths())
}
"#,
    )
    .unwrap();

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .env("AVOCET_MAP_SLOT_CANARY", "1")
        .args(["run"])
        .arg(&src)
        .output()
        .unwrap();
    assert!(jit.status.success(), "canary JIT failed:\n{}", text(&jit));
    assert_eq!(stdout(&jit).trim(), "7");

    let dbg_exe = exe(&dir, "canary_dbg");
    let dbg_build = avocet()
        .env("AVOCET_MAP_SLOT_CANARY", "1")
        .args(["build", "-o"])
        .arg(&dbg_exe)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        dbg_build.status.success(),
        "canary Debug build failed:\n{}",
        text(&dbg_build)
    );
    let dbg_run = Command::new(&dbg_exe).output().unwrap();
    assert!(
        dbg_run.status.success(),
        "canary Debug run failed:\n{}",
        text(&dbg_run)
    );
    assert_eq!(stdout(&dbg_run).trim(), "7");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn option_more_cases_executes_identically_across_check_jit_debug_and_llvm_release() {
    let dir = scratch("option_more_cases");
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/option_test/option_more_cases.avo");
    let expected = "3\n12\n2\n2\n2\n4";

    let chk = avocet().args(["check"]).arg(&src).output().unwrap();
    assert!(chk.status.success(), "check failed:\n{}", text(&chk));

    let jit = avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .env("AVOCET_MAP_SLOT_CANARY", "1")
        .args(["run"])
        .arg(&src)
        .output()
        .unwrap();
    assert!(jit.status.success(), "JIT failed:\n{}", text(&jit));
    assert_eq!(stdout(&jit).trim(), expected);

    let dbg_exe = exe(&dir, "opt_more_dbg");
    let dbg_build = avocet()
        .env("AVOCET_MAP_SLOT_CANARY", "1")
        .args(["build", "-o"])
        .arg(&dbg_exe)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        dbg_build.status.success(),
        "Debug build failed:\n{}",
        text(&dbg_build)
    );
    let dbg_run = Command::new(&dbg_exe).output().unwrap();
    assert!(
        dbg_run.status.success(),
        "Debug run failed:\n{}",
        text(&dbg_run)
    );
    assert_eq!(stdout(&dbg_run).trim(), expected);

    let rel_exe = exe(&dir, "opt_more_rel");
    let rel_build = avocet()
        .args(["build", "--release", "-o"])
        .arg(&rel_exe)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        rel_build.status.success(),
        "Release build failed:\n{}",
        text(&rel_build)
    );
    let rel_run = Command::new(&rel_exe).output().unwrap();
    assert!(
        rel_run.status.success(),
        "Release run failed:\n{}",
        text(&rel_run)
    );
    assert_eq!(stdout(&rel_run).trim(), expected);
    if used_llvm(&rel_build) {
        let (llvm_fns, total_fns) = count(&rel_build, "llvm-fns");
        assert_eq!(
            llvm_fns,
            total_fns,
            "expected all option_more_cases functions to lower with LLVM:\n{}",
            text(&rel_build)
        );
    }

    let _ = fs::remove_dir_all(&dir);
}
