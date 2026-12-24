//! RFC-0025 §4 (`0.1.6-w6`): the front end rejects `ffi.View<T>`, `ffi.PinGuard<T>`,
//! `TaskHandle<T>`, and `TaskScope` stored inside an optional, `Result`, tuple, record, enum,
//! or collection with `E6010` (FFI) or `E2044` (tasks). `ffi.Ptr<T>?` stays allowed.

use avocet_diag::{Diagnostic, SourceFile};

fn diagnostics(code: &str) -> Vec<Diagnostic> {
    let source = SourceFile::new("scoped.avo", code.to_string());
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    avocet_mir::lower_and_check(&source, &hir.program).diagnostics
}

/// `(code, primary line)` of every diagnostic, in report order.
fn sites(diags: &[Diagnostic]) -> Vec<(String, usize)> {
    diags
        .iter()
        .map(|d| (d.code.clone(), d.spans.first().map_or(0, |s| s.line)))
        .collect()
}

fn expect(code: &str, expected: &[(&str, usize)]) -> Vec<Diagnostic> {
    let diags = diagnostics(code);
    let mut got = sites(&diags);
    got.sort();
    let mut want: Vec<(String, usize)> =
        expected.iter().map(|(c, l)| (c.to_string(), *l)).collect();
    want.sort();
    assert_eq!(
        got,
        want,
        "{}",
        diags
            .iter()
            .map(|d| format!("{} {}", d.code, d.message))
            .collect::<Vec<_>>()
            .join("\n")
    );
    diags
}

#[test]
fn parameters_that_store_scoped_values_are_rejected_in_the_front_end() {
    let diags = expect(
        r#"fn a(v: ffi.View<u8>?) -> i64 { return 0 }
fn b(v: Result<ffi.View<u8>, i64>) -> i64 { return 0 }
fn c(g: ffi.PinGuard<u8>?) -> i64 { return 0 }
fn d(h: TaskHandle<i64>?) -> i64 { return 0 }
fn e(s: [TaskScope]) -> i64 { return 0 }
fn f(t: (ffi.View<u8>, i64)) -> i64 { return 0 }
fn g(m: {str: TaskHandle<i64>}) -> i64 { return 0 }
struct P { n: i64 }
impl P {
    fn h(self, v: ffi.View<u8>?) -> i64 { return 0 }
}
fn main() {
    let k = |v: ffi.PinGuard<u8>?| 0
    println(0)
}
"#,
        &[
            ("E6010", 1),
            ("E6010", 2),
            ("E6010", 3),
            ("E2044", 4),
            ("E2044", 5),
            ("E6010", 6),
            ("E2044", 7),
            ("E6010", 10),
            ("E6010", 13),
        ],
    );
    assert!(
        diags[0]
            .message
            .contains("Parameter 'v' cannot have type 'ffi.View<u8>?'"),
        "{}",
        diags[0].message
    );
    assert!(diags.iter().all(|d| d.patches.len() == 1));
}

#[test]
fn constructions_and_bindings_are_reported_once_per_site() {
    expect(
        r#"fn wrap<T>(x: T) -> T? { return Some(x) }
fn use_view(v: ffi.View<u8>, g: ffi.PinGuard<u8>) -> i64 {
    let o = Some(v)
    let t = (v, 1)
    let xs = [v]
    let m = {"k": v}
    let w = wrap(v)
    let n = [Some(g)].len
    let mut empty: [ffi.View<u8>] = []
    return n
}
fn main() { println(0) }
"#,
        &[
            ("E6010", 3),
            ("E6010", 4),
            ("E6010", 5),
            ("E6010", 6),
            ("E6010", 7),
            ("E6010", 8),
            ("E6010", 9),
        ],
    );
}

#[test]
fn declarations_that_store_scoped_values_are_rejected() {
    let diags = expect(
        r#"struct G { g: ffi.PinGuard<u8> }
struct H { g: ffi.PinGuard<u8>? }
enum E {
    A(TaskHandle<i64>),
    B(ffi.PinGuard<u8>),
    C { s: TaskScope },
}
fn r() -> ffi.PinGuard<u8>? { return none }
struct S { n: i64 }
impl S {
    fn view(self) -> ffi.View<u8>? { return none }
}
fn main() { println(0) }
"#,
        &[
            ("E6010", 1),
            ("E6010", 2),
            ("E2044", 4),
            ("E6010", 5),
            ("E2044", 6),
            ("E6010", 8),
            ("E6010", 11),
        ],
    );
    assert!(
        diags
            .iter()
            .any(|d| d.message.contains("Enum variant 'E.A'"))
    );
}

#[test]
fn plain_scoped_values_and_nullable_pointers_stay_allowed() {
    expect(
        r#"fn take(v: ffi.View<u8>, g: ffi.PinGuard<u8>, p: ffi.Ptr<u8>?, ps: [ffi.Ptr<u8>?]) -> i64 {
    let same = v
    let q: ffi.Ptr<u8>? = p
    let pair = (q, 1)
    return 0
}
fn main() { println(0) }
"#,
        &[],
    );
}

#[test]
fn escape_rules_keep_reporting_returned_and_assigned_values_once() {
    // A view returned inside `Ok` is the RFC-0004 escape (`E6010`) only.
    expect(
        r#"fn f(v: ffi.View<str>) -> Result<str, str> { return Ok(v) }
fn main() { println(0) }
"#,
        &[("E6010", 1)],
    );
    // An optional handle in the scope: one `E2044` at the construction.
    let diags = expect(
        r#"pub async fn run() -> i64 {
    return await task.scope(|s| async {
        let h = s.spawn(|| 1)
        let o = Some(h)
        return await h
    })
}
fn main() { println(0) }
"#,
        &[("E2044", 4)],
    );
    assert!(
        diags[0]
            .message
            .contains("Cannot store scope-bound 'TaskHandle<i64>'"),
        "{}",
        diags[0].message
    );
    // A handle assigned to an outer optional: the binding and the escape, not the `Some`.
    expect(
        r#"pub async fn leak() -> i64 {
    let mut escaped: TaskHandle<i64>? = none
    await task.scope(|s| async {
        let h = s.spawn(|| 10)
        escaped = Some(h)
    })
    return 0
}
fn main() { println(0) }
"#,
        &[("E2044", 2), ("E2044", 5)],
    );
}

#[test]
fn task_capabilities_in_every_storage_position_are_e2044() {
    let diags = expect(
        r#"use std.arena
fn a(s: TaskScope?) -> i64 { return 0 }
fn b(r: Result<TaskHandle<i64>, str>) -> i64 { return 0 }
fn c(r: Result<i64, TaskHandle<i64>>) -> i64 { return 0 }
fn d(t: (TaskHandle<i64>, i64)) -> i64 { return 0 }
fn e(l: [TaskHandle<i64>]) -> i64 { return 0 }
fn f(m: {str: TaskHandle<i64>}) -> i64 { return 0 }
fn g(p: arena.Pool<TaskHandle<i64>>) -> i64 { return 0 }
fn h(deep: [{str: (i64, TaskHandle<i64>)?}]) -> i64 { return 0 }
struct R { h: TaskHandle<i64> }
enum E { A(TaskScope) }
fn main() { println(0) }
"#,
        &[
            ("E2044", 2),
            ("E2044", 3),
            ("E2044", 4),
            ("E2044", 5),
            ("E2044", 6),
            ("E2044", 7),
            ("E2044", 8),
            ("E2044", 9),
            ("E2044", 10),
            ("E2044", 11),
        ],
    );
    let deep = diags
        .iter()
        .find(|d| d.message.contains("Parameter 'deep'"))
        .unwrap();
    assert!(
        deep.message
            .contains("(list element → map value → optional payload → tuple element 1)"),
        "{}",
        deep.message
    );
    let err_side = diags
        .iter()
        .find(|d| d.message.contains("Parameter 'r'") && d.spans[0].line == 4)
        .unwrap();
    assert!(
        err_side.message.contains("Result error value"),
        "{}",
        err_side.message
    );
}

#[test]
fn task_results_and_ordinary_composite_values_stay_allowed() {
    // `TaskHandle<T?>` is a task whose result is optional, not a stored handle.
    expect(
        r#"use std.arena
fn a(h: TaskHandle<i64?>) -> i64 { return 0 }
fn b(h: TaskHandle<Result<i64, str>>) -> i64 { return 0 }
fn c(h: TaskHandle<[i64]>, s: TaskScope) -> i64 { return 0 }
fn d(i: arena.Id<i64>?, ids: [arena.Id<i64>?], p: ffi.Ptr<u8>?) -> i64 { return 0 }
fn main() { println(0) }
"#,
        &[],
    );
}

#[test]
fn generic_instances_storing_scoped_type_arguments_are_rejected() {
    let diags = expect(
        r#"use std.arena
struct Holder<T> { value: T }
fn keep<T>(x: T) -> i64 {
    let held = Holder { value: x }
    return 1
}
fn task_handle(h: TaskHandle<i64>) -> i64 { return keep(h) }
fn task_scope(s: TaskScope) -> i64 { return keep(s) }
fn view(v: ffi.View<u8>) -> i64 { return keep(v) }
fn plain(n: i64, i: arena.Id<i64>) -> i64 { return keep(n) + keep(i) }
fn annotated(h: Holder<TaskHandle<i64>>) -> i64 { return 0 }
fn main() { println(0) }
"#,
        // The instances share the `held` binding span; each scope-bound type argument is
        // reported there once, and the `i64` and `Id<i64>` instances are not.
        &[("E2044", 4), ("E2044", 4), ("E6010", 4), ("E2044", 11)],
    );
    assert!(
        diags
            .iter()
            .any(|d| d.message.contains("type argument 0 of 'Holder'")),
        "{diags:?}"
    );
}

#[test]
fn recursive_types_are_checked_without_unbounded_search() {
    expect(
        r#"struct Node { next: Node?, h: TaskHandle<i64> }
enum Chain { Link(i64, Chain), End }
struct Tree<T> { kids: [Tree<T>], value: T }
fn walk(c: Chain?, t: Tree<i64>?) -> i64 { return 0 }
fn bad(t: Tree<TaskHandle<i64>>) -> i64 { return 0 }
fn main() { println(0) }
"#,
        &[("E2044", 1), ("E2044", 5)],
    );
}

#[test]
fn generic_record_temporaries_are_reported_once() {
    // The guard has no other check; the view and the handle keep their record-literal escape
    // reports (`E6010`, `E2044`) without a second report at the same field.
    expect(
        r#"struct Holder<T> { value: T }
fn a(g: ffi.PinGuard<u8>) -> i64 {
    let n = Holder { value: g }.value
    return 0
}
fn b(v: ffi.View<u8>) -> i64 {
    let n = Holder { value: v }.value
    return 0
}
fn c(h: TaskHandle<i64>) -> i64 {
    let n = Holder { value: h }.value
    return 0
}
fn main() { println(0) }
"#,
        &[("E6010", 3), ("E6010", 7), ("E2044", 11)],
    );
}
