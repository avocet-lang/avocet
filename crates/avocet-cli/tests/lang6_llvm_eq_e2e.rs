//! LANG-6 structural equality in the LLVM Release backend.

use std::{fs, path::PathBuf, process::Command};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "avocet_lang6_llvm_eq_{name}_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

fn text(out: &std::process::Output) -> String {
    format!(
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// Asserts that LLVM compiled every function of the build: `llvm-fns=n/n`, no Cranelift fallback.
fn assert_all_functions_use_llvm(build: &std::process::Output) {
    let summary = String::from_utf8_lossy(&build.stdout);
    let counts = summary
        .split("llvm-fns=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|counts| counts.split_once('/'))
        .unwrap_or_else(|| panic!("no LLVM function count\n{}", text(build)));
    assert_eq!(counts.0, counts.1, "{}", text(build));
}

/// Asserts that the LLVM IR defines the generated equality function of a compared type
/// (DESIGN-FE-003) and returns how many such functions it defines.
fn llvm_equality_functions(ir: &str) -> usize {
    let count = ir
        .lines()
        .filter(|line| line.starts_with("define ") && line.contains("__eq$"))
        .count();
    assert!(count > 0, "{ir}");
    count
}

#[test]
fn llvm_release_consumes_value_eq_plans_for_lists_records_and_tuples() {
    let dir = scratch("release");
    let source = dir.join("list_eq.avo");
    let executable = dir.join(format!("list_eq{}", std::env::consts::EXE_SUFFIX));
    let llvm_ir = dir.join("list_eq.ll");
    fs::write(
        &source,
        r#"
fn same(left: [i64], right: [i64]) -> bool { return left == right }
fn different(left: [i64], right: [i64]) -> bool { return left != right }
fn same_nested_list(left: [[f64]], right: [[f64]]) -> bool { return left == right }
fn different_nested_list(left: [[f64]], right: [[f64]]) -> bool { return left != right }
fn same_nested_string_list(left: [[str]], right: [[str]]) -> bool { return left == right }
fn different_nested_string_list(left: [[str]], right: [[str]]) -> bool { return left != right }
fn same_nested_generic<T>(left: [[T]], right: [[T]]) -> bool { return left == right }
fn different_nested_generic<T>(left: [[T]], right: [[T]]) -> bool { return left != right }
fn same_optional_list(left: [f64?], right: [f64?]) -> bool { return left == right }
fn different_optional_list(left: [f64?], right: [f64?]) -> bool { return left != right }
fn same_result_list(left: [Result<f64, str>], right: [Result<f64, str>]) -> bool { return left == right }
fn different_result_list(left: [Result<f64, str>], right: [Result<f64, str>]) -> bool { return left != right }
fn same_float(left: f64, right: f64) -> bool { return left == right }
fn different_float(left: f64, right: f64) -> bool { return left != right }
struct Flat { id: i64, value: f64, label: str }
enum Token {
    Empty
    Number(f64)
    Pair(i64, str)
    Record(Flat)
    Tuple((i64, str))
    Values([f64])
    NestedValues([[f64]])
    NestedStrings([[str]])
}

enum Wrapper {
    Empty
    Value(Token)
}
fn same_flat(left: Flat, right: Flat) -> bool { return left == right }
fn different_flat(left: Flat, right: Flat) -> bool { return left != right }
fn same_flat_list(left: [Flat], right: [Flat]) -> bool { return left == right }
fn different_flat_list(left: [Flat], right: [Flat]) -> bool { return left != right }
fn same_tuple(left: (i64, f64, str), right: (i64, f64, str)) -> bool { return left == right }
fn different_tuple(left: (i64, f64, str), right: (i64, f64, str)) -> bool { return left != right }
fn same_tuple_list(left: [(i64, str)], right: [(i64, str)]) -> bool { return left == right }
fn different_tuple_list(left: [(i64, str)], right: [(i64, str)]) -> bool { return left != right }
fn same_generic_list<T>(left: [T], right: [T]) -> bool { return left == right }
fn different_generic_list<T>(left: [T], right: [T]) -> bool { return left != right }
fn same_token_list(left: [Token], right: [Token]) -> bool { return left == right }
fn different_token_list(left: [Token], right: [Token]) -> bool { return left != right }
fn nested_same(left: (Flat, (i64, str)), right: (Flat, (i64, str))) -> bool { return left == right }
fn nested_different(left: (Flat, (i64, str)), right: (Flat, (i64, str))) -> bool { return left != right }
fn same_optional(left: f64?, right: f64?) -> bool { return left == right }
fn different_optional(left: f64?, right: f64?) -> bool { return left != right }
fn same_result(left: Result<f64, str>, right: Result<f64, str>) -> bool { return left == right }
fn different_result(left: Result<f64, str>, right: Result<f64, str>) -> bool { return left != right }
fn same_nested_result(left: Result<f64?, str>, right: Result<f64?, str>) -> bool { return left == right }
fn different_nested_result(left: Result<f64?, str>, right: Result<f64?, str>) -> bool { return left != right }
fn same_token(left: Token, right: Token) -> bool { return left == right }
fn different_token(left: Token, right: Token) -> bool { return left != right }
fn same_wrapper(left: Wrapper, right: Wrapper) -> bool { return left == right }
fn different_wrapper(left: Wrapper, right: Wrapper) -> bool { return left != right }

pub fn main() {
    println(same([1, 2], [1, 2]))
    println(same([1, 2], [1, 3]))
    println(same([], []))
    println(different([1, 2], [1, 3]))
    println(same_nested_list([[1.0, -0.0], [2.0]], [[1.0, 0.0], [2.0]]))
    println(different_nested_list([[1.0], [2.0]], [[1.0, 2.0]]))
    println(same_nested_string_list([["one", "two"], ["three"]], [["one", "two"], ["three"]]))
    println(different_nested_string_list([["one"]], [["two"]]))
    println(same_nested_generic([[1.0, -0.0]], [[1.0, 0.0]]))
    println(different_nested_generic([["x"]], [["y"]]))
    let nan = 0.0 / 0.0
    println(same_optional_list([Some(-0.0), none], [Some(0.0), none]))
    println(different_optional_list([Some(nan)], [Some(nan)]))
    println(same_result_list([Ok(-0.0), Err("bad")], [Ok(0.0), Err("bad")]))
    println(different_result_list([Ok(nan)], [Ok(nan)]))
    println(different_result_list([Ok(1.0)], [Err("bad")]))
    println(same_nested_list([[nan]], [[nan]]))
    println(different_nested_list([[nan]], [[nan]]))
    println(same_float(nan, nan))
    println(different_float(nan, nan))
    println(same_float(-0.0, 0.0))
    println(same_flat(Flat { id: 1, value: 2.0, label: "x" }, Flat { id: 1, value: 2.0, label: "x" }))
    println(same_flat(Flat { id: 1, value: 2.0, label: "x" }, Flat { id: 2, value: 2.0, label: "x" }))
    println(different_flat(Flat { id: 1, value: 2.0, label: "x" }, Flat { id: 2, value: 2.0, label: "x" }))
    println(same_tuple((1, -0.0, "x"), (1, 0.0, "x")))
    println(different_tuple((1, 0.0, "x"), (1, 0.0, "y")))
    println(nested_same((Flat { id: 1, value: 2.0, label: "x" }, (3, "y")), (Flat { id: 1, value: 2.0, label: "x" }, (3, "y"))))
    println(nested_different((Flat { id: 1, value: 2.0, label: "x" }, (3, "y")), (Flat { id: 1, value: 2.0, label: "x" }, (3, "z"))))
    let nan = 0.0 / 0.0
    println(same_optional(none, none))
    println(same_optional(none, Some(0.0)))
    println(different_optional(none, Some(nan)))
    println(same_optional(Some(-0.0), Some(0.0)))
    println(same_optional(Some(nan), Some(nan)))
    println(different_optional(Some(nan), Some(nan)))
    println(same_result(Ok(-0.0), Ok(0.0)))
    println(same_result(Err("bad"), Err("bad")))
    println(same_result(Ok(1.0), Err("bad")))
    println(different_result(Ok(1.0), Err("bad")))
    println(same_result(Ok(nan), Ok(nan)))
    println(same_nested_result(Ok(Some(-0.0)), Ok(Some(0.0))))
    println(same_nested_result(Ok(none), Ok(none)))
    println(same_nested_result(Ok(none), Ok(Some(0.0))))
    println(same_nested_result(Ok(Some(nan)), Ok(Some(nan))))
    println(different_nested_result(Ok(Some(nan)), Ok(Some(nan))))
    println(different_nested_result(Ok(Some(1.0)), Err("bad")))
    println(same_token(Token.Empty, Token.Empty))
    println(same_token(Token.Number(nan), Token.Number(nan)))
    println(same_token(Token.Pair(2, "x"), Token.Pair(2, "x")))
    println(different_token(Token.Pair(2, "x"), Token.Pair(2, "y")))
    println(different_token(Token.Number(1.0), Token.Empty))
    println(same_token(Token.Record(Flat { id: 3, value: 4.0, label: "z" }), Token.Record(Flat { id: 3, value: 4.0, label: "z" })))
    println(different_token(Token.Record(Flat { id: 3, value: 4.0, label: "z" }), Token.Record(Flat { id: 3, value: 5.0, label: "z" })))
    println(same_token(Token.Values([]), Token.Values([])))
    println(same_token(Token.Values([1.0, -0.0]), Token.Values([1.0, 0.0])))
    println(same_token(Token.Values([nan]), Token.Values([nan])))
    println(different_token(Token.Values([nan]), Token.Values([nan])))
    println(same_token(Token.NestedValues([[1.0, -0.0], [2.0]]), Token.NestedValues([[1.0, 0.0], [2.0]])))
    println(different_token(Token.NestedValues([[nan]]), Token.NestedValues([[nan]])))
    println(different_token(Token.NestedValues([[1.0], [2.0]]), Token.NestedValues([[1.0, 2.0]])))
    println(same_token(Token.NestedStrings([["a", "b"], ["c"]]), Token.NestedStrings([["a", "b"], ["c"]])))
    println(different_token(Token.NestedStrings([["a"]]), Token.NestedStrings([["b"]])))
    println(same_wrapper(Wrapper.Value(Token.Pair(4, "nested")), Wrapper.Value(Token.Pair(4, "nested"))))
    println(different_wrapper(Wrapper.Value(Token.Empty), Wrapper.Value(Token.Number(1.0))))
    println(same_flat_list([Flat { id: 7, value: 0.0, label: "row" }], [Flat { id: 7, value: -0.0, label: "row" }]))
    println(different_flat_list([Flat { id: 7, value: 0.0, label: "row" }], [Flat { id: 7, value: 1.0, label: "row" }]))
    println(same_tuple_list([(3, "a"), (4, "b")], [(3, "a"), (4, "b")]))
    println(different_tuple_list([(3, "a")], [(3, "b")]))
    println(same_generic_list([Flat { id: 8, value: 2.0, label: "generic" }], [Flat { id: 8, value: 2.0, label: "generic" }]))
    println(different_generic_list([Flat { id: 8, value: 2.0, label: "generic" }], [Flat { id: 8, value: 3.0, label: "generic" }]))
    println(same_generic_list([(9, "generic")], [(9, "generic")]))
    println(different_generic_list([(9, "generic")], [(10, "generic")]))
    println(same_token_list([Token.Number(2.0), Token.Empty], [Token.Number(2.0), Token.Empty]))
    println(different_token_list([Token.Number(2.0)], [Token.Empty]))
    println(same_generic_list([Token.Pair(5, "generic enum")], [Token.Pair(5, "generic enum")]))
    println(different_generic_list([Token.Empty], [Token.Number(0.0)]))
}

"#,
    )
    .unwrap();

    let build = avocet()
        .args(["build", "--release", "--verbose", "--emit-llvm-ir"])
        .arg(&llvm_ir)
        .arg("-o")
        .arg(&executable)
        .arg(&source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", text(&build));
    let summary = String::from_utf8_lossy(&build.stdout);
    let uses_llvm = summary.contains("LLVM -O3:");
    if !uses_llvm {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
            "{}",
            text(&build)
        );
        fs::remove_dir_all(dir).unwrap();
        return;
    }
    assert_all_functions_use_llvm(&build);

    let ir = fs::read_to_string(&llvm_ir).unwrap();
    // Lists, records, tuples and enums compare through their generated functions, one per
    // compared type, which LLVM compiles like any other function.
    assert!(llvm_equality_functions(&ir) >= 10, "{ir}");
    assert!(ir.contains("call i64 @avocet_str_eq(ptr"), "{ir}");
    assert!(ir.contains("fcmp oeq double"), "{ir}");
    let run = Command::new(&executable).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    let release_stdout = String::from_utf8(run.stdout).unwrap();
    assert_eq!(
        release_stdout,
        "true
false
true
true
true
true
true
true
true
true
true
true
true
true
true
false
true
false
true
true
true
false
true
true
true
true
true
true
false
true
true
false
true
true
true
false
true
false
true
true
false
false
true
true
true
false
true
true
true
true
true
true
true
false
true
true
true
true
true
true
true
true
true
true
true
true
true
true
true
true
true
true
true
true
"
    );
    let debug = avocet().args(["run"]).arg(&source).output().unwrap();
    assert!(debug.status.success(), "{}", text(&debug));
    assert_eq!(release_stdout, String::from_utf8(debug.stdout).unwrap());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn map_equality_uses_borrowed_lookup_and_ignores_iteration_order() {
    let dir = scratch("map_borrowed");
    let source = dir.join("map_eq.avo");
    let executable = dir.join(format!("map_eq{}", std::env::consts::EXE_SUFFIX));
    let llvm_ir = dir.join("map_eq.ll");
    fs::write(
        &source,
        r#"
struct MapRecord {
    value: i64
    label: str
}

struct MapIdItem {
    value: i64
}

enum MapEvent {
    Empty
    Changed(MapRecord)
}

fn same_optional_string_map(left: {i64: str?}, right: {i64: str?}) -> bool {
    return left == right
}

fn same_integer_list_map(left: {i64: [i64]}, right: {i64: [i64]}) -> bool {
    return left == right
}

fn same_string_list_map(left: {i64: [str]}, right: {i64: [str]}) -> bool {
    return left == right
}

fn same_record_map(left: {i64: MapRecord}, right: {i64: MapRecord}) -> bool {
    return left == right
}

fn same_tuple_map(left: {i64: (i64, str)}, right: {i64: (i64, str)}) -> bool {
    return left == right
}

fn same_enum_map(left: {i64: MapEvent}, right: {i64: MapEvent}) -> bool {
    return left == right
}

fn same_id_map(left: {i64: Id<MapIdItem>}, right: {i64: Id<MapIdItem>}) -> bool {
    return left == right
}

fn same_optional_integer_map(left: {i64: i64?}, right: {i64: i64?}) -> bool {
    return left == right
}

fn same_result_map(left: {i64: Result<i64, str>}, right: {i64: Result<i64, str>}) -> bool {
    return left == right
}

fn same_optional_record_map(left: {i64: MapRecord?}, right: {i64: MapRecord?}) -> bool {
    return left == right
}

fn same_result_record_map(left: {i64: Result<MapRecord, str>}, right: {i64: Result<MapRecord, str>}) -> bool {
    return left == right
}

fn same_nested_map(left: {i64: {i64: i64}}, right: {i64: {i64: i64}}) -> bool {
    return left == right
}

fn same_record_list_map(left: {i64: [MapRecord]}, right: {i64: [MapRecord]}) -> bool {
    return left == right
}

fn same_enum_list_map(left: {i64: [MapEvent]}, right: {i64: [MapEvent]}) -> bool {
    return left == right
}

pub fn main() {
    println({1: 10, 2: 20} == {2: 20, 1: 10})
    println({1: 10, 2: 20} != {2: 20, 1: 10})
    println({1: 10} == {1: 11})
    println({1: 10} == {1: 10, 2: 20})
    println({"a": "one", "b": "two"} == {"b": "two", "a": "one"})
    println({"a": "one"} != {"a": "two"})
    println({1: -0.0, 2: 3.0} == {2: 3.0, 1: 0.0})
    let nan = 0.0 / 0.0
    println({1: nan} == {1: nan})
    println({1: nan} != {1: nan})
    println(same_optional_string_map({1: Some("one"), 2: none}, {2: none, 1: Some("one")}))
    println(same_optional_string_map({1: none}, {1: none}))
    println(same_optional_string_map({1: none}, {}))
    println(same_optional_string_map({1: Some("one")}, {1: Some("two")}))
    println(same_integer_list_map({1: [2, 3]}, {1: [2, 3]}))
    println(same_integer_list_map({1: [2, 3]}, {1: [2, 4]}))
    println(same_string_list_map({1: ["a", "b"]}, {1: ["a", "b"]}))
    println(same_string_list_map({1: ["a", "b"]}, {1: ["a", "c"]}))
    println(same_record_map({1: MapRecord { value: 7, label: "same" }}, {1: MapRecord { value: 7, label: "same" }}))
    println(same_record_map({1: MapRecord { value: 7, label: "same" }}, {1: MapRecord { value: 8, label: "same" }}))
    println(same_tuple_map({1: (4, "tuple")}, {1: (4, "tuple")}))
    println(same_tuple_map({1: (4, "tuple")}, {1: (4, "other")}))
    println(same_enum_map({1: MapEvent.Changed(MapRecord { value: 9, label: "event" })}, {1: MapEvent.Changed(MapRecord { value: 9, label: "event" })}))
    println(same_enum_map({1: MapEvent.Empty}, {1: MapEvent.Changed(MapRecord { value: 9, label: "event" })}))
    let mut pool = Pool.new<MapIdItem>()
    let first = pool.insert(MapIdItem { value: 1 })
    let second = pool.insert(MapIdItem { value: 2 })
    println(same_id_map({1: first}, {1: first}))
    println(same_id_map({1: first}, {1: second}))
    println(same_optional_integer_map({1: none}, {1: none}))
    println(same_optional_integer_map({1: none}, {}))
    println(same_result_map({1: Ok(3)}, {1: Ok(3)}))
    println(same_result_map({1: Ok(3)}, {1: Err("3")}))
    println(same_record_list_map({1: [MapRecord { value: 5, label: "list" }]}, {1: [MapRecord { value: 5, label: "list" }]}))
    println(same_record_list_map({1: [MapRecord { value: 5, label: "list" }]}, {1: [MapRecord { value: 6, label: "list" }]}))
    println(same_enum_list_map({1: [MapEvent.Changed(MapRecord { value: 5, label: "list" })]}, {1: [MapEvent.Changed(MapRecord { value: 5, label: "list" })]}))
    println(same_enum_list_map({1: [MapEvent.Empty]}, {1: [MapEvent.Changed(MapRecord { value: 5, label: "list" })]}))
    println(same_record_list_map({1: []}, {1: []}))
    println(same_enum_list_map({1: []}, {1: []}))
    println(same_optional_record_map({1: Some(MapRecord { value: 5, label: "optional" })}, {1: Some(MapRecord { value: 5, label: "optional" })}))
    println(same_optional_record_map({1: none}, {1: none}))
    println(same_optional_record_map({1: none}, {1: Some(MapRecord { value: 5, label: "optional" })}))
    println(same_result_record_map({1: Ok(MapRecord { value: 5, label: "result" })}, {1: Ok(MapRecord { value: 5, label: "result" })}))
    println(same_result_record_map({1: Err("bad")}, {1: Ok(MapRecord { value: 5, label: "result" })}))
    println(same_nested_map({1: {2: 3, 4: 5}}, {1: {4: 5, 2: 3}}))
    println(same_nested_map({1: {2: 3}}, {1: {2: 4}}))
    println(same_nested_map({1: {2: 3}}, {1: {3: 3}}))
}
"#,
    )
    .unwrap();

    let build = avocet()
        .args(["build", "--release", "--verbose", "--emit-llvm-ir"])
        .arg(&llvm_ir)
        .arg("-o")
        .arg(&executable)
        .arg(&source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", text(&build));
    let summary = String::from_utf8_lossy(&build.stdout);
    let uses_llvm = summary.contains("LLVM -O3:");
    if !uses_llvm {
        assert!(
            std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
            "{}",
            text(&build)
        );
        fs::remove_dir_all(dir).unwrap();
        return;
    }
    assert_all_functions_use_llvm(&build);
    let ir = fs::read_to_string(&llvm_ir).unwrap();
    assert!(ir.contains("@avocet_map_iter_next_v1"), "{ir}");
    assert!(ir.contains("@avocet_map_lookup_borrowed_v1"), "{ir}");
    // `str?` values are stored through a descriptor generated for their release layout.
    assert!(ir.contains("@avocet.map.descriptor."), "{ir}");
    llvm_equality_functions(&ir);
    assert!(ir.contains("fcmp oeq double"), "{ir}");

    let run = Command::new(&executable).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    let release_stdout = String::from_utf8(run.stdout).unwrap();
    assert_eq!(
        release_stdout,
        "true\nfalse\nfalse\nfalse\ntrue\ntrue\ntrue\nfalse\ntrue\ntrue\ntrue\nfalse\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\ntrue\ntrue\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\nfalse\n"
    );
    let debug = avocet().args(["run"]).arg(&source).output().unwrap();
    assert!(debug.status.success(), "{}", text(&debug));
    assert_eq!(release_stdout, String::from_utf8(debug.stdout).unwrap());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn jitted_contracts_compare_flat_records_structurally() {
    let dir = scratch("contract");
    let source = dir.join("record_contract.avo");
    fs::write(
        &source,
        r#"
struct Pair { left: i64, right: f64 }
fn same(left: Pair, right: Pair) -> bool
    requires left == right
{ return true }
pub fn main() {
    println(same(Pair { left: 2, right: -0.0 }, Pair { left: 2, right: 0.0 }))
}

"#,
    )
    .unwrap();
    let run = avocet().args(["run"]).arg(&source).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(String::from_utf8(run.stdout).unwrap(), "true\n");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn jitted_and_llvm_lists_compare_id_handles_by_both_identity_words() {
    let dir = scratch("id-list");
    let source = dir.join("id_list_eq.avo");
    let executable = dir.join(format!("id_list_eq{}", std::env::consts::EXE_SUFFIX));
    let llvm_ir = dir.join("id_list_eq.ll");
    fs::write(
        &source,
        r#"
use std.arena

fn same_ids(left: [Id<i64>], right: [Id<i64>]) -> bool { return left == right }
fn different_ids(left: [Id<i64>], right: [Id<i64>]) -> bool { return left != right }
fn same_id(left: Id<i64>, right: Id<i64>) -> bool { return left == right }
fn different_id(left: Id<i64>, right: Id<i64>) -> bool { return left != right }

pub fn main() {
    let mut pool = Pool.new<i64>()
    let first = pool.insert(10)
    let second = pool.insert(20)
    println(same_ids([first], [first]))
    println(different_ids([first], [second]))
    println(same_id(first, first))
    let stale = pool.insert(30)
    let _removed = pool.remove(stale)
    let replacement = pool.insert(40)
    println(different_id(stale, replacement))
    let mut other_pool = Pool.new<i64>()
    let foreign = other_pool.insert(10)
    println(different_id(first, foreign))
}
"#,
    )
    .unwrap();

    let build = avocet()
        .args(["build", "--release", "--verbose", "--emit-llvm-ir"])
        .arg(&llvm_ir)
        .arg("-o")
        .arg(&executable)
        .arg(&source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", text(&build));
    let summary = String::from_utf8_lossy(&build.stdout);
    assert!(summary.contains("LLVM -O3:"), "{}", text(&build));
    assert_all_functions_use_llvm(&build);
    let run = Command::new(&executable).output().unwrap();
    assert!(run.status.success(), "{}", text(&run));
    let release_stdout = String::from_utf8(run.stdout).unwrap();
    assert_eq!(release_stdout, "true\ntrue\ntrue\ntrue\ntrue\n");

    let debug = avocet().args(["run"]).arg(&source).output().unwrap();
    assert!(debug.status.success(), "{}", text(&debug));
    assert_eq!(release_stdout, String::from_utf8(debug.stdout).unwrap());
    fs::remove_dir_all(dir).unwrap();
}
