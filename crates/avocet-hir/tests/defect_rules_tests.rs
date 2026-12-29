//! Diagnostics of the rules that the hotfixes of `testset/defects` restored, for the forms that
//! the reproductions leave out. Accepted forms that run are in `avocet-cli`'s `defect_edges`.

use avocet_diag::{Severity, SourceFile};
use avocet_hir::{ModuleExport, ModuleRegistry, lower_and_check, lower_with_registry};

/// The code and message of each error in `source`.
fn errors(source: &str) -> Vec<String> {
    let file = SourceFile::new("main.avo", source.to_string());
    let parsed = avocet_parser::parse(&file);
    assert!(
        parsed.diagnostics.is_empty(),
        "{source}: {:?}",
        parsed.diagnostics
    );
    lower_and_check(&file, &parsed.program)
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect()
}

/// `source` has one error, with this code and this text in its message.
fn rejects(source: &str, code: &str, text: &str) {
    let found = errors(source);
    assert!(
        found.len() == 1 && found[0].starts_with(code) && found[0].contains(text),
        "{source}\nexpected {code} with '{text}', found {found:#?}"
    );
}

fn accepts(source: &str) {
    assert_eq!(errors(source), Vec::<String>::new(), "{source}");
}

/// `return ()` needs no other type, and any other value is still an error.
#[test]
fn only_a_unit_value_is_returned_from_a_unit_function() {
    for (source, code, text) in [
        (r#"fn f() -> () { return 3 }"#, "E4001", "no return type"),
        (r#"fn f() { return "a" }"#, "E4001", "no return type"),
        (r#"fn f() -> i64 { return () }"#, "E4001", "i64"),
    ] {
        rejects(source, code, text);
    }
}

/// The width reaches both operands of `&`, `|`, `^` and only the left one of a shift.
#[test]
fn bitwise_literals_must_fit_the_expected_type() {
    for (source, code, text) in [
        (r#"const M: u8 = 300 & 1"#, "E4001", "300"),
        (r#"fn f() -> u8 { return 1 | 256 }"#, "E4001", "256"),
    ] {
        rejects(source, code, text);
    }
}

/// A literal above the `i64` range is a `u64` in every conversion.
#[test]
fn a_converted_literal_can_use_the_whole_u64_range() {
    for source in [
        r#"fn f() -> f32 { return f32(18446744073709551615) }"#,
        r#"fn f() -> u64 { return u64(9223372036854775808) }"#,
        r#"fn f() -> i64 { return i64(9223372036854775807) }"#,
    ] {
        accepts(source);
    }
}

/// Integer patterns follow the range rule of integer expressions at any depth.
#[test]
fn pattern_literals_must_fit_the_matched_type() {
    for (source, code, text) in [
        (
            r#"fn f(x: u8) -> i64 { return match x { -1 => 1
 _ => 2 } }"#,
            "E4001",
            "-1",
        ),
        (
            r#"fn f(x: (u8, i64)) -> i64 { return match x { (256, _) => 1
 _ => 2 } }"#,
            "E4001",
            "256",
        ),
        (
            r#"fn f(x: i8?) -> i64 { return match x { Some(128) => 1
 _ => 2 } }"#,
            "E4001",
            "128",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// The least and greatest values are valid patterns.
#[test]
fn pattern_literals_reach_the_limits_of_the_type() {
    for source in [
        r#"fn f(x: i8) -> i64 { return match x { -128 => 1
 127 => 2
 _ => 3 } }"#,
        r#"fn f(x: u64) -> i64 { return match x { 18446744073709551615 => 1
 _ => 2 } }"#,
    ] {
        accepts(source);
    }
}

/// `old(...)` has a value only where the entry state is kept.
#[test]
fn old_reads_entry_values_only_in_ensures() {
    for (source, code, text) in [
        (
            r#"fn f(x: i64) -> i64 { return old(x) }"#,
            "E1027",
            "ensures",
        ),
        (
            r#"fn f(x: i64) -> i64 requires old(x) > 0 { return x }"#,
            "E1027",
            "ensures",
        ),
        (
            r#"struct S { n: i64
 invariant old(n) > 0 }"#,
            "E1027",
            "ensures",
        ),
        (
            r#"test "t" { let x = 1
 assert old(x) == 1 }"#,
            "E1027",
            "ensures",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// Nested in calls and conditions of `ensures`.
#[test]
fn old_is_allowed_in_every_part_of_a_postcondition() {
    for source in [
        r#"fn f(x: mut i64) -> i64 ensures old(x) == 0 or (if old(x) > 1 { result } else { 1 }) > 0 { x += 1
 return x }"#,
    ] {
        accepts(source);
    }
}

/// `mut` decides how a call passes the argument, so both directions are errors.
#[test]
fn trait_implementations_keep_the_declared_mut() {
    for (source, code, text) in [
        (
            r#"struct S { n: i64 }
trait T { fn f(mut self) -> i64 }
impl T for S { fn f(self) -> i64 { return 1 } }"#,
            "E4001",
            "self",
        ),
        (
            r#"struct S { n: i64 }
trait T { fn f(self) -> i64 }
impl T for S { fn f(mut self) -> i64 { return 1 } }"#,
            "E4001",
            "self",
        ),
        (
            r#"struct S { n: i64 }
trait T { fn f(self, x: i64) -> i64 }
impl T for S { fn f(self, x: mut i64) -> i64 { return 1 } }"#,
            "E4001",
            "'x'",
        ),
        (
            r#"struct S { n: i64 }
trait T { fn f(self, x: mut i64) -> i64 }
impl T for S { fn f(self, x: i64) -> i64 { return 1 } }"#,
            "E4001",
            "'x'",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// The module that a program starts in has a `main` that the entry point can call.
#[test]
fn main_takes_nothing_and_returns_a_status() {
    let entry = |source: &str| {
        let file = SourceFile::new("main.avo", source.to_string());
        let hir = lower_and_check(&file, &avocet_parser::parse(&file).program);
        avocet_hir::entry_point_diagnostic(&file, &hir.program)
    };
    for source in [
        "pub fn main() { }",
        "pub fn main() -> () { }",
        "pub fn main() -> i32 { return 0 }",
        "pub async fn main() -> i32 { return 0 }",
        "pub fn start() -> i64 { return 0 }",
    ] {
        assert!(entry(source).is_none(), "{source}");
    }
    for (source, text) in [
        ("pub fn main() -> i64 { return 0 }", "'i64'"),
        (
            "pub fn main() -> Result<(), str> { return Ok(()) }",
            "Result",
        ),
        ("pub fn main(args: [str]) { }", "parameters"),
        ("pub fn main<T>() { }", "type parameters"),
    ] {
        let found = entry(source).unwrap();
        assert!(
            found.code == "E4001" && found.message.contains(text),
            "{source}: {found:?}"
        );
    }
}

/// Separate `impl` blocks of one type share their method names.
#[test]
fn a_type_defines_each_method_once() {
    for (source, code, text) in [
        (
            r#"struct B<T> { v: T }
impl<T> B<T> { fn get(self) -> i64 { return 1 } }
impl<U> B<U> { fn get(self) -> i64 { return 2 } }"#,
            "E4004",
            "get",
        ),
        (
            r#"struct B<T> { v: T }
impl<T> B<T> { fn get(self) -> i64 { return 1 } }
impl B<i64> { fn get(self) -> i64 { return 2 } }"#,
            "E4004",
            "get",
        ),
        (
            r#"trait N { fn name(self) -> i64 }
struct S { v: i64 }
impl N for S { fn name(self) -> i64 { return 1 } }
impl N for S { fn name(self) -> i64 { return 2 } }"#,
            "E4004",
            "N",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// Names are compared only between blocks that can apply to one type.
#[test]
fn different_types_reuse_method_names() {
    for source in [
        r#"struct A { v: i64 }
struct B { v: i64 }
impl A { fn get(self) -> i64 { return 1 } }
impl B { fn get(self) -> i64 { return 2 } }"#,
        r#"struct B<T> { v: T }
impl B<i64> { fn get(self) -> i64 { return 1 } }
impl B<str> { fn get(self) -> i64 { return 2 } }"#,
    ] {
        accepts(source);
    }
}

/// Declared, built-in and primitive types report the expected number.
#[test]
fn a_type_name_takes_the_declared_number_of_arguments() {
    for (source, code, text) in [
        (
            r#"struct H<A> { v: A }
fn f(x: H) -> i64 { return 1 }"#,
            "E4003",
            "expects 1",
        ),
        (
            r#"enum E<A> { X(A) }
fn f(x: E<i64, i64>) -> i64 { return 1 }"#,
            "E4003",
            "expects 1",
        ),
        (
            r#"struct P { v: i64 }
fn f(x: [P<i64>]) -> i64 { return 1 }"#,
            "E4003",
            "expects 0",
        ),
        (
            r#"fn f(x: i64<str>) -> i64 { return 1 }"#,
            "E4003",
            "expects 0",
        ),
        (
            r#"fn f(x: Result<i64>) -> i64 { return 1 }"#,
            "E4003",
            "expects 2",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// `H` is the parameter here.
#[test]
fn a_type_parameter_hides_a_type_of_the_same_name() {
    for source in [r#"struct H<A> { v: A }
fn f<H>(x: H) -> i64 { return 1 }"#]
    {
        accepts(source);
    }
}

/// The arguments belong to the enum, not to the variant.
#[test]
fn variant_type_arguments_match_the_enum() {
    for (source, code, text) in [
        (
            r#"enum S<T> { F(T)
 E }
fn f() -> i64 { let x = S.E<i64, str>
 return 1 }"#,
            "E4003",
            "1",
        ),
        (
            r#"enum S<T> { F(T)
 E }
fn f() -> i64 { let x: S<str> = S.E<i64>
 return 1 }"#,
            "E4001",
            "S<",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// `std.io.print` and `println` take what the global functions take.
#[test]
fn std_io_writes_like_the_global_functions() {
    for source in [r#"use std.io
fn f(x: u8, s: str, d: std.time.Duration) { io.print(x)
 std.io.println(s)
 io.println("{x}")
 io.println(d) }"#]
    {
        accepts(source);
    }
}

/// The rules are those of the global functions.
#[test]
fn std_io_rejects_values_that_cannot_be_printed() {
    for (source, code, text) in [(
        r#"use std.io
struct P { n: i64 }
fn f(p: P) { io.println(p) }"#,
        "E4001",
        "P",
    )] {
        rejects(source, code, text);
    }
}

/// `str` has only `+`, `Duration` only `+` and `-`.
#[test]
fn compound_assignment_uses_the_operators_of_the_type() {
    for (source, code, text) in [
        (
            r#"fn f() { let mut s = "a"
 s -= "b" }"#,
            "E4001",
            "",
        ),
        (
            r#"fn f() { let mut s = "a"
 s += 1 }"#,
            "E4001",
            "",
        ),
        (
            r#"fn f() { let mut b = true
 b += true }"#,
            "E4001",
            "",
        ),
        (
            r#"fn f() { let mut d = std.time.sec(1)
 d *= std.time.sec(1) }"#,
            "E4001",
            "",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// The returns and the last value of a closure have one type.
#[test]
fn returns_of_a_closure_agree() {
    for (source, code, text) in [
        (
            r#"fn f() -> i64 { let g = |n: i64| { if n > 1 { return "a" }
 return n }
 return 1 }"#,
            "E4001",
            "",
        ),
        (
            r#"fn f() -> i64 { let g = |n: i64| { if n > 1 { return 2 } }
 return 1 }"#,
            "E4",
            "",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// Only a new value can be wrapped below the top level: the parts of an existing one have a layout.
#[test]
fn existing_values_are_not_wrapped_inside() {
    for (source, code, text) in [
        (
            r#"fn f(r: Result<i64, str>) -> Result<i64?, str> { return r }"#,
            "E4001",
            "",
        ),
        (r#"fn f(xs: [i64]) -> [i64?] { return xs }"#, "E4001", ""),
        (
            r#"fn f(p: (i64, i64)) -> (i64?, i64) { return p }"#,
            "E4001",
            "",
        ),
        (
            r#"fn f(m: {str: i64}) -> {str: i64?} { return m }"#,
            "E4001",
            "",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// The payload type also bounds the literal.
#[test]
fn a_literal_in_an_optional_slot_keeps_its_range() {
    for (source, code, text) in [
        (r#"fn f() -> u8? { return 300 }"#, "E4001", ""),
        (r#"fn f() -> u8? { return "a" }"#, "E4001", ""),
    ] {
        rejects(source, code, text);
    }
}

/// The order of evaluation does not move or repeat a diagnostic.
#[test]
fn a_late_constant_is_checked_where_it_is_wrong() {
    for (source, code, text) in [
        (
            r#"const A: i64 = B + 1
const B: i64 = MISSING"#,
            "E4002",
            "MISSING",
        ),
        (
            r#"const A: u8 = B
const B: i64 = 1"#,
            "E4001",
            "",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// A cycle is reported once, at its first declaration, whether or not the constant is used.
#[test]
fn a_constant_cannot_depend_on_itself() {
    for (source, code, text) in [
        (r#"const A: i64 = A + 1"#, "E4007", "'A'"),
        (
            r#"const A: i64 = B
const B: i64 = A"#,
            "E4007",
            "'A'",
        ),
        (
            r#"const A: i64 = B
const B: i64 = C
const C: i64 = A
const D: i64 = C + 1"#,
            "E4007",
            "'A'",
        ),
        (
            r#"const USE: i64 = A
const A: i64 = B
const B: i64 = A
fn f() -> i64 { return USE }"#,
            "E4007",
            "'A'",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// Its value must be known when compiling.
#[test]
fn an_optional_constant_is_a_constant() {
    for (source, code, text) in [(
        r#"fn g() -> i64 { return 1 }
const A: i64? = g()"#,
        "E4007",
        "",
    )] {
        rejects(source, code, text);
    }
}

/// The element type must support `==`.
#[test]
fn searching_a_list_needs_equality() {
    for (source, code, text) in [
        (
            r#"fn f(xs: [fn(i64) -> i64], g: fn(i64) -> i64) -> bool { return xs.contains(g) }"#,
            "E40",
            "",
        ),
        (
            r#"fn f(xs: [i64]) -> bool { return xs.contains("a") }"#,
            "E4001",
            "",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// It returns the value as an independent one.
#[test]
fn clone_takes_no_arguments() {
    for (source, code, text) in [(r#"fn f(a: i64) -> i64 { return a.clone(1) }"#, "E4003", "")] {
        rejects(source, code, text);
    }
}

/// Hotfix 11t: a constant obeys the range of the conversion.
#[test]
fn a_constant_float_conversion_is_range_checked() {
    for (source, code, text) in [(
        r#"const N: i64 = i64(1.0e19)
fn main() { println("{N}") }"#,
        "E3021",
        "i64",
    )] {
        rejects(source, code, text);
    }
}

/// Hotfix 13b: a method of `impl<T: Score> Box<T>` needs `T: Score`.
#[test]
fn a_call_satisfies_the_bounds_of_the_impl() {
    for (source, code, text) in [(
        r#"trait Score {
    fn score(self) -> i64
}
struct Box<T> {
    item: T
}
impl<T: Score> Box<T> {
    fn rank(self) -> i64 { return self.item.score() }
}
fn main() { println("{Box { item: 1 }.rank()}") }"#,
        "E4014",
        "Score",
    )] {
        rejects(source, code, text);
    }
}

/// Hotfix 13c: another bound does not make a type parameter printable.
#[test]
fn only_a_display_bound_allows_interpolation() {
    for (source, code, text) in [(
        r#"trait Score {
    fn score(self) -> i64
}
fn text<T: Score>(value: T) -> str { return "{value}" }
fn main() {}"#,
        "E4001",
        "T",
    )] {
        rejects(source, code, text);
    }
}

/// Hotfix 12w: written types and constructed values obey the bounds of a struct or enum.
#[test]
fn a_type_argument_satisfies_the_bound_of_its_type() {
    for (source, code, text) in [
        (
            r#"trait Score {
    fn score(self) -> i64
}
struct Player {
    points: i64
}
impl Score for Player {
    fn score(self) -> i64 { return self.points }
}
struct Ranked<T: Score> {
    item: T
}
enum Slot<T: Score> {
    Empty
    Full(T)
}
fn main() { println("{Ranked { item: 1 }.item}") }"#,
            "E4014",
            "Ranked",
        ),
        (
            r#"trait Score {
    fn score(self) -> i64
}
struct Player {
    points: i64
}
impl Score for Player {
    fn score(self) -> i64 { return self.points }
}
struct Ranked<T: Score> {
    item: T
}
enum Slot<T: Score> {
    Empty
    Full(T)
}
fn size(items: [Ranked<str>]) -> i64 { return items.len }
fn main() {}"#,
            "E4014",
            "'str'",
        ),
        (
            r#"trait Score {
    fn score(self) -> i64
}
struct Player {
    points: i64
}
impl Score for Player {
    fn score(self) -> i64 { return self.points }
}
struct Ranked<T: Score> {
    item: T
}
enum Slot<T: Score> {
    Empty
    Full(T)
}
struct Holder {
    slot: Slot<bool>?
}
fn main() {}"#,
            "E4014",
            "Slot",
        ),
        (
            r#"trait Score {
    fn score(self) -> i64
}
struct Player {
    points: i64
}
impl Score for Player {
    fn score(self) -> i64 { return self.points }
}
struct Ranked<T: Score> {
    item: T
}
enum Slot<T: Score> {
    Empty
    Full(T)
}
fn main() {
    let slot = Slot.Full(2)
    match slot {
        Slot.Full(n) => println("{n}")
        Slot.Empty => println("empty")
    }
}"#,
            "E4014",
            "Slot",
        ),
        (
            r#"trait Score {
    fn score(self) -> i64
}
struct Player {
    points: i64
}
impl Score for Player {
    fn score(self) -> i64 { return self.points }
}
struct Ranked<T: Score> {
    item: T
}
enum Slot<T: Score> {
    Empty
    Full(T)
}
fn wrap<T>(item: T) -> Ranked<T> { return Ranked { item: item } }
fn main() {}"#,
            "E4014",
            "'T'",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// Hotfix 12w: a bound in scope satisfies the bound of the type.
#[test]
fn a_type_parameter_with_the_bound_is_an_argument() {
    for source in [
        r#"trait Score {
    fn score(self) -> i64
}
struct Player {
    points: i64
}
impl Score for Player {
    fn score(self) -> i64 { return self.points }
}
struct Ranked<T: Score> {
    item: T
}
enum Slot<T: Score> {
    Empty
    Full(T)
}
fn wrap<T: Score>(item: T) -> Ranked<T> { return Ranked { item: item } }
fn main() { println("{wrap(Player { points: 1 }).item.points}") }"#,
        r#"trait Score {
    fn score(self) -> i64
}
struct Player {
    points: i64
}
impl Score for Player {
    fn score(self) -> i64 { return self.points }
}
struct Ranked<T: Score> {
    item: T
}
enum Slot<T: Score> {
    Empty
    Full(T)
}
struct Team<T: Score> {
    best: Ranked<T>
}
fn main() {}"#,
    ] {
        accepts(source);
    }
}

/// Hotfix 13h: a stored function value has to take the element and return what the adapter needs.
#[test]
fn adapters_check_the_type_of_a_function_value() {
    for (source, code, text) in [
        (
            r#"fn main() {
    let size = |s: str| s.len()
    let n = [1].map(size)
}"#,
            "E4001",
            "",
        ),
        (
            r#"fn main() {
    let n = [1].map(|s: str| s.len())
}"#,
            "E4001",
            "",
        ),
        (
            r#"fn size(s: str) -> i64 { return s.len() }
fn main() {
    let n = [1].map(size)
}"#,
            "E4001",
            "",
        ),
        (
            r#"fn size(s: i64?) -> i64 { return s ?? 0 }
fn main() {
    let n = [1].map(size)
}"#,
            "E4001",
            "",
        ),
        (
            r#"fn main() {
    let double = |x: i64| x * 2
    let n = [1].filter(double)
}"#,
            "E4001",
            "",
        ),
        (
            r#"fn main() {
    let add = |a: i64, b: i64| a + b
    let n = [1].map(add)
}"#,
            "E4003",
            "",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// Hotfix 13g: async and overloaded functions of built-in modules are not values.
#[test]
fn std_function_values_need_one_synchronous_type() {
    for (source, code, text) in [
        (
            r#"fn main() {
    let f = std.fs.read_text_async
}"#,
            "E4029",
            "std.fs.read_text_async",
        ),
        (
            r#"fn main() {
    let f = std.json.stringify
}"#,
            "E4001",
            "std.json.stringify",
        ),
        (
            r#"use std.path as path
fn main() {
    let f = path.normalise
}"#,
            "E4002",
            "normalise",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// Hotfix 12y: an implementation gives each type parameter of its trait one type.
#[test]
fn a_generic_trait_is_implemented_with_its_type_arguments() {
    for (source, code, text) in [
        (
            r#"trait Convert<T> {
    fn convert(self) -> T
}
struct C {
    n: i64
}
impl Convert<str> for C {
    fn convert(self) -> i64 { return self.n }
}
fn main() {}"#,
            "E4001",
            "expected 'str'",
        ),
        (
            r#"trait Convert<T> {
    fn convert(self) -> T
}
struct C {
    n: i64
}
impl Convert for C {
    fn convert(self) -> i64 { return self.n }
}
fn main() {}"#,
            "E4003",
            "expects 1 type argument(s), found 0",
        ),
        (
            r#"trait Named {
    fn label(self) -> str
}
struct C {
    n: i64
}
impl Named<str> for C {
    fn label(self) -> str { return "" }
}
fn main() {}"#,
            "E4003",
            "expects 0 type argument(s), found 1",
        ),
        (
            r#"trait Convert<T> {
    fn convert(self) -> T
}
struct C {
    n: i64
}
impl Convert<str> for C {
    fn convert(self) -> str { return "" }
}
impl Convert<i64> for C {
    fn convert(self) -> i64 { return self.n }
}
fn main() {}"#,
            "E4004",
            "impl Convert for C",
        ),
        (
            r#"trait Convert<T> {
    fn convert(self) -> T
}
fn f<U: Convert>(x: U) {}
fn main() {}"#,
            "E4003",
            "cannot be a bound",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// Hotfix 13a: only a bound says which of the traits a call means.
#[test]
fn a_method_of_two_traits_is_ambiguous_on_the_type() {
    for (source, code, text) in [
        (
            r#"trait A {
    fn label(self) -> str
}
trait B {
    fn label(self) -> str
}
struct C {
    n: i64
}
impl A for C {
    fn label(self) -> str { return "a" }
}
impl B for C {
    fn label(self) -> str { return "b" }
}
fn main() {
    let s = C { n: 1 }.label()
}"#,
            "E4008",
            "traits 'A' and 'B' declare it",
        ),
        (
            r#"trait A {
    fn label(self) -> str
}
trait B {
    fn label(self) -> str
}
struct C {
    n: i64
}
impl A for C {
    fn label(self) -> str { return "a" }
}
impl B for C {
    fn label(self) -> str { return "b" }
}
fn both<T: A + B>(value: T) -> str { return value.label() }
fn main() {}"#,
            "E4008",
            "traits 'A' and 'B' declare it",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// Hotfix 12z: an implementation belongs to one type or one form of types.
#[test]
fn an_implementation_applies_to_its_target_type() {
    for (source, code, text) in [
        (
            r#"impl i64 {
    fn tag(self) -> str { return "x" }
}
"#,
            "E4001",
            "built-in type 'i64' need a trait",
        ),
        (
            r#"impl<U> [U] {
    fn tag(self) -> str { return "x" }
}
"#,
            "E4001",
            "built-in type '[U]' need a trait",
        ),
        (
            r#"trait A {
    fn tag(self) -> str
}
trait B {
    fn tag(self) -> str
}
struct Box<T> {
    v: T
}
fn of<T: A>(v: T) -> str { return v.tag() }
impl<U> A for U {
    fn tag(self) -> str { return "x" }
}
"#,
            "E4001",
            "cannot target every type 'U'",
        ),
        (
            r#"trait A {
    fn tag(self) -> str
}
trait B {
    fn tag(self) -> str
}
struct Box<T> {
    v: T
}
fn of<T: A>(v: T) -> str { return v.tag() }
impl A for i64 {
    fn tag(self) -> str { return "x" }
}
impl A for i64 {
    fn tag(self) -> str { return "x" }
}
"#,
            "E4004",
            "impl A for i64",
        ),
        (
            r#"trait A {
    fn tag(self) -> str
}
trait B {
    fn tag(self) -> str
}
struct Box<T> {
    v: T
}
fn of<T: A>(v: T) -> str { return v.tag() }
impl<U> A for [U] {
    fn tag(self) -> str { return "x" }
}
impl A for [i64] {
    fn tag(self) -> str { return "x" }
}
"#,
            "E4004",
            "impl A for [T]",
        ),
        (
            r#"trait A {
    fn tag(self) -> str
}
trait B {
    fn tag(self) -> str
}
struct Box<T> {
    v: T
}
fn of<T: A>(v: T) -> str { return v.tag() }
impl A for str {
    fn tag(self) -> str { return "x" }
}
impl B for str {
    fn tag(self) -> str { return "x" }
}
fn f() -> str { return "s".tag() }"#,
            "E4008",
            "traits 'A' and 'B' declare it",
        ),
        (
            r#"trait A {
    fn tag(self) -> str
}
trait B {
    fn tag(self) -> str
}
struct Box<T> {
    v: T
}
fn of<T: A>(v: T) -> str { return v.tag() }
impl A for Box<i64> {
    fn tag(self) -> str { return "x" }
}
fn f() -> str { return Box { v: "s" }.tag() }"#,
            "E4008",
            "tag",
        ),
        (
            r#"trait A {
    fn tag(self) -> str
}
trait B {
    fn tag(self) -> str
}
struct Box<T> {
    v: T
}
fn of<T: A>(v: T) -> str { return v.tag() }
impl A for Box<i64> {
    fn tag(self) -> str { return "x" }
}
fn f() -> str { return of(Box { v: "s" }) }"#,
            "E4014",
            "'Box<str>' does not implement trait 'A'",
        ),
        (
            r#"trait A {
    fn tag(self) -> str
}
trait B {
    fn tag(self) -> str
}
struct Box<T> {
    v: T
}
fn of<T: A>(v: T) -> str { return v.tag() }
impl<U: A> A for [U] {
    fn tag(self) -> str { return "x" }
}
fn f() -> str { return of([1.5]) }"#,
            "E4014",
            "'[f64]' does not implement trait 'A'",
        ),
        (
            r#"trait A {
    fn tag(self) -> str
}
trait B {
    fn tag(self) -> str
}
struct Box<T> {
    v: T
}
fn of<T: A>(v: T) -> str { return v.tag() }
impl A for i64 {
    fn tag(self) -> str {
        println("x")
        return "x"
    }
}
fn f(n: i64)
    requires n.tag() == "x"
{
}"#,
            "E4030",
            "Function 'tag' cannot be called",
        ),
        (
            r#"trait A {
    fn tag(self) -> str
}
trait B {
    fn tag(self) -> str
}
struct Box<T> {
    v: T
}
fn of<T: A>(v: T) -> str { return v.tag() }
impl A for i64 {
    fn tag(self) -> str { return "x" }
}
fn f() -> str { return of(1.5) }"#,
            "E4014",
            "'f64' does not implement trait 'A'",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// A type has one implementation of a trait, also when other modules hold them.
#[test]
fn modules_do_not_repeat_an_implementation() {
    let named = "trait_module.Named for i64 { fn label(self) -> i64 { return 1 } }\n";
    let modules = [
        (
            "trait_module",
            "pub trait Named { fn label(self) -> i64 }\n".to_string(),
        ),
        ("a", format!("use trait_module\nimpl {named}")),
        ("b", format!("use trait_module\nimpl {named}")),
    ];
    let mut registry = ModuleRegistry::new();
    let mut check = |name: &str, source: &str| {
        let file = SourceFile::new(format!("{name}.avo"), source.to_string());
        let ast = avocet_parser::parse(&file);
        let result = lower_with_registry(&file, &ast.program, &registry);
        registry.register(ModuleExport::from_hir(name, &result.program));
        let found = result.diagnostics.iter();
        found
            .map(|d| format!("{}: {}", d.code, d.message))
            .collect::<Vec<_>>()
    };
    for (name, source) in &modules {
        assert_eq!(check(name, source), Vec::<String>::new());
    }
    let both = check("both", "use a\nuse b\n");
    assert_eq!(
        both,
        ["E4004: Modules 'a' and 'b' both implement 'trait_module.Named' for 'i64'."]
    );
    let own = check("own", &format!("use trait_module\nuse a\nimpl {named}"));
    assert_eq!(
        own,
        ["E4004: Module 'a' already implements 'trait_module.Named' for 'i64'."]
    );
}

/// Hotfix 12t: `Type.name()` calls a function, `value.name()` a method.
#[test]
fn a_function_without_self_is_called_on_its_type() {
    for (source, code, text) in [
        (
            r#"struct Point { x: i64 }
enum Shape {
    Dot
    Line(i64)
}
trait Make { fn make() -> Self }
impl Point {
    fn origin() -> Point { return Point { x: 0 } }
    fn moved(self) -> Point { return self }
    fn log() -> i64 {
        println("x")
        return 1
    }
    async fn load() -> i64 { return 1 }
}
impl Shape { fn unit() -> Shape { return Shape.Dot } }
struct Box<T> { items: [T] }
impl<T> Box<T> { fn empty() -> Box<T> { return Box { items: [] } } }
fn f(p: Point, s: Shape, b: Box<i64>) {
    let r = p.origin()
}"#,
            "E4008",
            "Function 'origin' of 'Point' has no 'self'",
        ),
        (
            r#"struct Point { x: i64 }
enum Shape {
    Dot
    Line(i64)
}
trait Make { fn make() -> Self }
impl Point {
    fn origin() -> Point { return Point { x: 0 } }
    fn moved(self) -> Point { return self }
    fn log() -> i64 {
        println("x")
        return 1
    }
    async fn load() -> i64 { return 1 }
}
impl Shape { fn unit() -> Shape { return Shape.Dot } }
struct Box<T> { items: [T] }
impl<T> Box<T> { fn empty() -> Box<T> { return Box { items: [] } } }
fn f(p: Point, s: Shape, b: Box<i64>) {
    let r = s.unit()
}"#,
            "E4008",
            "Function 'unit' of 'Shape' has no 'self'",
        ),
        (
            r#"struct Point { x: i64 }
enum Shape {
    Dot
    Line(i64)
}
trait Make { fn make() -> Self }
impl Point {
    fn origin() -> Point { return Point { x: 0 } }
    fn moved(self) -> Point { return self }
    fn log() -> i64 {
        println("x")
        return 1
    }
    async fn load() -> i64 { return 1 }
}
impl Shape { fn unit() -> Shape { return Shape.Dot } }
struct Box<T> { items: [T] }
impl<T> Box<T> { fn empty() -> Box<T> { return Box { items: [] } } }
fn f(p: Point, s: Shape, b: Box<i64>) {
    let r = b.empty()
}"#,
            "E4008",
            "Function 'empty' of 'Box' has no 'self'",
        ),
        (
            r#"struct Point { x: i64 }
enum Shape {
    Dot
    Line(i64)
}
trait Make { fn make() -> Self }
impl Point {
    fn origin() -> Point { return Point { x: 0 } }
    fn moved(self) -> Point { return self }
    fn log() -> i64 {
        println("x")
        return 1
    }
    async fn load() -> i64 { return 1 }
}
impl Shape { fn unit() -> Shape { return Shape.Dot } }
struct Box<T> { items: [T] }
impl<T> Box<T> { fn empty() -> Box<T> { return Box { items: [] } } }
fn f<T: Make>(v: T) -> T { return v.make() }"#,
            "E4008",
            "Function 'make' of 'T' has no 'self'",
        ),
        (
            r#"struct Point { x: i64 }
enum Shape {
    Dot
    Line(i64)
}
trait Make { fn make() -> Self }
impl Point {
    fn origin() -> Point { return Point { x: 0 } }
    fn moved(self) -> Point { return self }
    fn log() -> i64 {
        println("x")
        return 1
    }
    async fn load() -> i64 { return 1 }
}
impl Shape { fn unit() -> Shape { return Shape.Dot } }
struct Box<T> { items: [T] }
impl<T> Box<T> { fn empty() -> Box<T> { return Box { items: [] } } }
fn f(p: Point, s: Shape, b: Box<i64>) {
    let r = Point.moved()
}"#,
            "E4008",
            "Method 'moved' of 'Point' needs a value",
        ),
        (
            r#"struct Point { x: i64 }
enum Shape {
    Dot
    Line(i64)
}
trait Make { fn make() -> Self }
impl Point {
    fn origin() -> Point { return Point { x: 0 } }
    fn moved(self) -> Point { return self }
    fn log() -> i64 {
        println("x")
        return 1
    }
    async fn load() -> i64 { return 1 }
}
impl Shape { fn unit() -> Shape { return Shape.Dot } }
struct Box<T> { items: [T] }
impl<T> Box<T> { fn empty() -> Box<T> { return Box { items: [] } } }
fn f(p: Point, s: Shape, b: Box<i64>) {
    let r = Point.other()
}"#,
            "E4008",
            "Unknown function 'other' of type 'Point'",
        ),
        (
            r#"struct Point { x: i64 }
enum Shape {
    Dot
    Line(i64)
}
trait Make { fn make() -> Self }
impl Point {
    fn origin() -> Point { return Point { x: 0 } }
    fn moved(self) -> Point { return self }
    fn log() -> i64 {
        println("x")
        return 1
    }
    async fn load() -> i64 { return 1 }
}
impl Shape { fn unit() -> Shape { return Shape.Dot } }
struct Box<T> { items: [T] }
impl<T> Box<T> { fn empty() -> Box<T> { return Box { items: [] } } }
fn f(p: Point, s: Shape, b: Box<i64>) {
    let r = Point.origin(1)
}"#,
            "E4003",
            "expects 0 argument(s), found 1",
        ),
        (
            r#"struct Point { x: i64 }
enum Shape {
    Dot
    Line(i64)
}
trait Make { fn make() -> Self }
impl Point {
    fn origin() -> Point { return Point { x: 0 } }
    fn moved(self) -> Point { return self }
    fn log() -> i64 {
        println("x")
        return 1
    }
    async fn load() -> i64 { return 1 }
}
impl Shape { fn unit() -> Shape { return Shape.Dot } }
struct Box<T> { items: [T] }
impl<T> Box<T> { fn empty() -> Box<T> { return Box { items: [] } } }
fn f(p: Point, s: Shape, b: Box<i64>) {
    let r = Point.load()
}"#,
            "E4029",
            "'load'",
        ),
        (
            r#"struct Point { x: i64 }
enum Shape {
    Dot
    Line(i64)
}
trait Make { fn make() -> Self }
impl Point {
    fn origin() -> Point { return Point { x: 0 } }
    fn moved(self) -> Point { return self }
    fn log() -> i64 {
        println("x")
        return 1
    }
    async fn load() -> i64 { return 1 }
}
impl Shape { fn unit() -> Shape { return Shape.Dot } }
struct Box<T> { items: [T] }
impl<T> Box<T> { fn empty() -> Box<T> { return Box { items: [] } } }
fn f(n: i64)
    requires Point.log() == n
{
}"#,
            "E4030",
            "'log'",
        ),
        (
            r#"struct Point { x: i64 }
enum Shape {
    Dot
    Line(i64)
}
trait Make { fn make() -> Self }
impl Point {
    fn origin() -> Point { return Point { x: 0 } }
    fn moved(self) -> Point { return self }
    fn log() -> i64 {
        println("x")
        return 1
    }
    async fn load() -> i64 { return 1 }
}
impl Shape { fn unit() -> Shape { return Shape.Dot } }
struct Box<T> { items: [T] }
impl<T> Box<T> { fn empty() -> Box<T> { return Box { items: [] } } }
impl Shape { fn Dot() -> i64 { return 1 } }"#,
            "E4004",
            "'Shape.Dot'",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// Another module calls the `pub` functions of a type only.
#[test]
fn a_private_function_of_a_type_stays_in_its_module() {
    let lib = "pub struct Counter { n: i64 }\nimpl Counter {\n    fn hidden() -> i64 { return 1 }\n    pub fn new() -> Counter { return Counter { n: 1 } }\n}\n";
    let mut registry = ModuleRegistry::new();
    let mut check = |name: &str, source: &str| {
        let file = SourceFile::new(format!("{name}.avo"), source.to_string());
        let ast = avocet_parser::parse(&file);
        let result = lower_with_registry(&file, &ast.program, &registry);
        registry.register(ModuleExport::from_hir(name, &result.program));
        let found = result.diagnostics.iter();
        found
            .map(|d| format!("{}: {}", d.code, d.message))
            .collect::<Vec<_>>()
    };
    assert_eq!(check("lib", lib), Vec::<String>::new());
    let call = |f: &str| format!("use lib\nfn f() {{\n    let r = lib.Counter.{f}\n}}\n");
    assert_eq!(check("a", &call("new()")), Vec::<String>::new());
    let hidden = check("b", &call("hidden()"));
    assert!(
        hidden.len() == 1 && hidden[0].starts_with("E4011: Method 'hidden'"),
        "{hidden:?}"
    );
    let value = check("c", &call("new().new()"));
    assert!(
        value.len() == 1 && value[0].starts_with("E4008: Function 'new'"),
        "{value:?}"
    );
}

/// Hotfix 12u: `fn(mut T)` and `fn(T)` are different types.
#[test]
fn mut_is_a_part_of_the_function_type() {
    for (source, code, text) in [
        (
            r#"fn f() { let g: fn(mut i64) -> i64 = |x: i64| x }"#,
            "E4001",
            "expected 'fn(mut i64) -> i64', found 'fn(i64) -> i64'",
        ),
        (
            r#"fn call(g: fn(i64)) { g(1) }
fn f() {
    let step = |x: mut i64| { x += 1 }
    call(step)
}"#,
            "E4001",
            "Function value of type 'fn(mut i64)' has a 'mut' parameter",
        ),
        (
            r#"fn f(xs: [i64]) -> [i64] {
    let step = |x: mut i64| x + 1
    return xs.map(step)
}"#,
            "E4001",
            "Function value of type 'fn(mut i64) -> i64' has a 'mut' parameter",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// Hotfix 13f: a function that takes a variable is not a `fn(T)`.
#[test]
fn a_function_with_a_mut_parameter_is_not_called_with_a_value() {
    for (source, code, text) in [
        (
            r#"fn plus(x: mut i64) -> i64 { return x + 1 }
fn small(x: mut i64) -> bool { return x > 1 }
fn f(xs: [i64]) -> [i64] { return xs.map(plus) }"#,
            "E4001",
            "Function value of type 'fn(mut i64) -> i64' has a 'mut' parameter, but it is called with a value",
        ),
        (
            r#"fn plus(x: mut i64) -> i64 { return x + 1 }
fn small(x: mut i64) -> bool { return x > 1 }
fn f(xs: [i64]) -> [i64] { return xs.filter(small) }"#,
            "E4001",
            "Function value of type 'fn(mut i64) -> bool' has a 'mut' parameter, but it is called with a value",
        ),
        (
            r#"fn plus(x: mut i64) -> i64 { return x + 1 }
fn small(x: mut i64) -> bool { return x > 1 }
fn f(o: i64?) -> i64? { return o.map(plus) }"#,
            "E4001",
            "Function value of type 'fn(mut i64) -> i64' has a 'mut' parameter, but it is called with a value",
        ),
        (
            r#"fn plus(x: mut i64) -> i64 { return x + 1 }
fn small(x: mut i64) -> bool { return x > 1 }
fn call(g: fn(i64) -> i64) -> i64 { return g(1) }
fn f() -> i64 { return call(plus) }"#,
            "E4001",
            "Function value of type 'fn(mut i64) -> i64' has a 'mut' parameter, but it is called with a value",
        ),
        (
            r#"fn plus(x: mut i64) -> i64 { return x + 1 }
fn small(x: mut i64) -> bool { return x > 1 }
fn f() { let g: fn(i64) -> i64 = plus }"#,
            "E4001",
            "Function value of type 'fn(mut i64) -> i64' has a 'mut' parameter, but it is called with a value",
        ),
    ] {
        rejects(source, code, text);
    }
}

/// Hotfix 11w: the contracts of a trait method are checked where they are written, and an
/// implementation cannot add a precondition (ADR-0030).
#[test]
fn trait_contracts_are_checked_and_implementations_add_no_precondition() {
    let with = |clauses: &str, own: &str| {
        format!(
            "trait T {{\n    fn a(self, n: i64) -> i64\n        {clauses}\n    fn b(self) -> i64\n}}\nstruct S {{ n: i64 }}\nimpl T for S {{\n    fn a(self, k: i64) -> i64\n        {own}\n    {{\n        return k\n    }}\n    fn b(self) -> i64 {{\n        return self.n\n    }}\n}}\n"
        )
    };
    for (clauses, own, code, text) in [
        (
            "requires n > 0",
            "requires k > 0",
            "E4032",
            "Method 'a' implements trait 'T'",
        ),
        (
            "",
            "requires k > 0",
            "E4032",
            "cannot have a 'requires' clause",
        ),
        (
            "ensures result > 0",
            "requires k > 1\n        ensures result > 1",
            "E4032",
            "'requires'",
        ),
        ("requires n > missing", "", "E4002", "missing"),
        ("requires k > 0", "", "E4002", "'k'"),
        ("ensures result", "", "E4001", "contract condition"),
        ("requires old(n) > 0", "", "E1027", "old"),
        ("requires self.b() > 0", "", "E4030", "Self.b"),
        ("requires println(\"x\") == ()", "", "E4030", "println"),
        ("ensures old(result) > 0", "", "E4030", "result"),
    ] {
        rejects(&with(clauses, own), code, text);
    }
    accepts(&with(
        "requires n > 0\n        ensures result > 0",
        "ensures result == k",
    ));
    // A clause that calls a function makes the method unfit for other clauses, as in any method.
    let called = "fn ok(n: i64) -> bool { return n > 0 }\n".to_string()
        + &with("requires CLAUSE", "")
        + "fn f(s: S)\n    requires s.a(1) > 0\n{\n}\n";
    accepts(&called.replace("CLAUSE", "n > 0"));
    rejects(&called.replace("CLAUSE", "ok(n)"), "E4030", "S.a");
    // Without a trait, a method can have any contract.
    accepts(
        "struct S { n: i64 }\nimpl S {\n    fn a(self, k: i64) -> i64\n        requires k > 0\n    {\n        return k\n    }\n}\n",
    );
}

/// The condition of an invariant follows the rules of contract clauses and reads only fields.
#[test]
fn invariant_conditions_follow_the_rules_of_contract_clauses() {
    for (condition, code, text) in [
        ("loud(n)", "E4030", "loud"),
        ("n", "E4001", "struct invariant"),
        ("missing > 0", "E4002", "missing"),
        ("old(n) == 0", "E1027", "old"),
        ("result > 0", "E4002", "result"),
        ("self.n > 0", "E4002", "self"),
    ] {
        let source = format!(
            "fn loud(n: i64) -> bool {{\n    println(\"x\")\n    return n > 0\n}}\n\
             struct A {{\n    n: i64\n    invariant {condition}\n}}\n"
        );
        rejects(&source, code, text);
    }
    accepts(
        "fn small(n: i64) -> bool { return n < 9 }\nstruct A {\n    n: i64\n    xs: [i64]\n    invariant small(n) and xs.all(|x| x < n)\n}\n",
    );
}
