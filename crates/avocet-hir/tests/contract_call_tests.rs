//! `E4030`: contract clauses call only functions without side effects (RFC-0030).

use avocet_diag::{Diagnostic, SourceFile, SpanRole};
use avocet_hir::{ModuleExport, ModuleRegistry, lower_and_check, lower_with_registry};

const DECLS: &str = "use std.arena
use std.env
use std.fs
use std.par
use std.process
use std.time
struct Box { n: i64 }
enum Shape {
    Dot
    Line(i64)
    Tagged(str, i64)
}
enum Slot<T> {
    Full(T)
    Empty
}
trait Size { fn size(self) -> i64 }
impl Size for Box { fn size(self) -> i64 { return self.n } }
impl Box {
    fn get(self) -> i64 { return self.n }
    fn put(mut self, n: i64) -> i64 {
        self.n = n
        return n
    }
}
fn positive(n: i64) -> bool { return n > 0 }
fn noisy(n: i64) -> bool {
    println(\"x\")
    return n > 0
}
fn nested(n: i64) -> bool { return positive(n) }
fn again(n: i64) -> bool { return n == 0 or again(n - 1) }
fn change(n: mut i64) -> i64 { return n }
fn apply(f: fn(i64) -> bool) -> bool { return f(1) }
fn odd(n: i64, by: bool = positive(1)) -> bool { return by }
fn pure_default(n: i64, by: i64 = 2) -> bool { return n % by == 0 }
fn traps(n: i64, xs: [i64]) -> bool
    requires n > 0
{ return xs[n] / n > 0 }
fn builds(n: i64) -> i64 {
    let mut xs: [i64] = []
    let mut b = Box { n: n }
    b.n += 1
    for i in 0..n { xs.push(i) }
    xs.insert(0, b.n)
    let _ = xs.pop()
    return xs.len
}
fn line(n: i64) -> Shape { return Shape.Line(n) }
fn makes_pool(n: i64) -> bool {
    let mut pool: arena.Pool<i64> = arena.Pool.new()
    let _ = pool.insert(n)
    return pool.len == 1
}
async fn later(n: i64) -> i64 { return n }
";

fn check(source: &str) -> Vec<Diagnostic> {
    let file = SourceFile::new("clauses.avo", source.to_string());
    let ast = avocet_parser::parse(&file);
    assert!(
        ast.diagnostics.is_empty(),
        "{source}: {:?}",
        ast.diagnostics
    );
    lower_and_check(&file, &ast.program).diagnostics
}

fn with_clause(clause: &str) -> String {
    format!(
        "{DECLS}fn f(n: i64, xs: [i64], s: str, b: Box, o: i64?, g: fn(i64) -> bool) -> i64\n    \
         {clause}\n{{ return n }}\n"
    )
}

/// The snippet that a span of the only diagnostic of `source` marks.
fn marked(source: &str, role: SpanRole) -> (String, Option<String>) {
    let found = check(source);
    assert_eq!(found.len(), 1, "{source}: {found:#?}");
    assert_eq!(found[0].code, "E4030", "{found:#?}");
    let text = found[0].spans.iter().find(|s| s.role == role).map(|s| {
        let line = source.lines().nth(s.line - 1).unwrap();
        line[s.col_start - 1..s.col_end - 1].to_string()
    });
    (found[0].message.clone(), text)
}

#[test]
fn functions_without_side_effects_are_allowed() {
    for clause in [
        "requires positive(n)",
        "requires b.get() > 0 and (Box { n: 1 }).get() == 1",
        "requires pure_default(n) and pure_default(n, 3)",
        "requires traps(n, xs)",
        "requires builds(n) == n",
        "requires n.abs() > 0 and s.starts_with(\"a\") and xs.contains(1)",
        "requires time.ms(n) > time.ms(0) and time.ms(n).as_millis() > 0",
        "requires xs.any(|x| positive(x)) and xs.map(|x| x + 1).len > 0",
        "requires (o ?? 1) > 0 and \"{n}\".len > 0 and u8(n) > 0",
        "requires (if n > 0 { xs[0] } else { 1 }) > 0",
        "requires match o { Some(v) => positive(v), none => true }",
        "requires ({\"a\": 1}).keys()[0] == \"a\"",
        "requires Shape.Line(n) != Shape.Dot and line(n) == Shape.Line(n)",
        "requires Slot.Full(n) == Slot.Full(1) and Slot.Full<i64>(n) != Slot.Empty",
        "ensures old(Shape.Tagged(s, n)) == Shape.Tagged(s, result)",
        "ensures positive(result) and old(xs.sorted()).len == xs.len",
        "ensures old(xs.filter(|x| x > n)).len > 0",
    ] {
        let found = check(&with_clause(clause));
        assert!(found.is_empty(), "{clause}: {found:#?}");
    }
}

#[test]
fn side_effects_are_reported_at_the_call() {
    // The clause, the marked call, and what the message names.
    for (clause, call, name) in [
        ("requires fs.exists(s)", "fs.exists(s)", "std.fs.exists"),
        ("requires env.args().len > 0", "env.args()", "std.env.args"),
        (
            "requires time.unix_ms() > 0",
            "time.unix_ms()",
            "std.time.unix_ms",
        ),
        (
            "requires par.map(xs, |x| x).len > 0",
            "par.map(xs, |x| x)",
            "std.par.map",
        ),
        ("ensures b.put(1) == 1", "b.put(1)", "Box.put"),
        ("ensures old(change(n)) == n", "change(n)", "change"),
    ] {
        let (message, text) = marked(&with_clause(clause), SpanRole::Primary);
        assert_eq!(text.as_deref(), Some(call), "{clause}");
        assert!(
            message.contains(&format!("'{name}'")),
            "{clause}: {message}"
        );
    }
}

#[test]
fn a_rejected_function_shows_the_cause() {
    for (clause, call, cause) in [
        ("requires noisy(n)", "noisy(n)", "println(\"x\")"),
        ("requires n > 0 and nested(n)", "nested(n)", "positive(n)"),
        ("requires again(n)", "again(n)", "again(n - 1)"),
        ("requires apply(positive)", "apply(positive)", "f(1)"),
        ("ensures b.put(2) > 0", "b.put(2)", "mut self"),
        ("requires odd(n)", "odd(n)", "positive(1)"),
    ] {
        let source = with_clause(clause);
        assert_eq!(
            marked(&source, SpanRole::Primary).1.as_deref(),
            Some(call),
            "{clause}"
        );
        let text = marked(&source, SpanRole::Secondary).1.unwrap();
        assert!(text.starts_with(cause), "{clause}: {text}");
    }
    // The clauses of a called function count too, and are wrong themselves.
    let checked = "fn checked(n: i64) -> bool requires noisy(n) { return true }\n";
    let found = check(&(with_clause("requires checked(n)") + checked));
    assert_eq!(found.len(), 2, "{found:#?}");
    for (diagnostic, name) in found.iter().zip(["checked", "noisy"]) {
        assert_eq!(diagnostic.code, "E4030");
        assert!(diagnostic.message.contains(name), "{diagnostic:#?}");
    }
}

#[test]
fn values_and_control_flow_that_clauses_reject() {
    for clause in [
        "requires g(n)",
        "requires (|x: i64| x > 0)(n)",
        "requires Slot.Full(noisy(n)) == Slot.Full(true)",
        "requires odd(n)",
        "requires positive(o?)",
        "requires match o { Some(v) => v > 0, none => { return 1 } }",
        "ensures old(result) == n",
        "ensures xs.all(|x| old(x) > 0)",
        "requires makes_pool(n)",
    ] {
        let found = check(&with_clause(clause));
        assert_eq!(found.len(), 1, "{clause}: {found:#?}");
        assert_eq!(found[0].code, "E4030", "{clause}: {found:#?}");
    }
    for declaration in [
        "fn t<T: Size>(v: T) requires v.size() > 0 {}",
        "async fn t(n: i64) requires (await later(n)) > 0 {}",
        "async fn t(n: i64) requires (await task.timeout(5, || 1)) == Ok(1) {}",
    ] {
        let found = check(&format!("{DECLS}{declaration}\n"));
        assert_eq!(found.len(), 1, "{declaration}: {found:#?}");
        assert_eq!(found[0].code, "E4030", "{declaration}: {found:#?}");
    }
}

/// An importer learns from the export whether a function is allowed, and why it is not.
#[test]
fn imported_functions_follow_the_same_rule() {
    let library = "pub fn quiet(n: i64) -> bool { return n > 0 }
pub fn loud(n: i64) -> bool {
    println(\"x\")
    return n > 0
}
fn hidden() -> i64 { return 1 }
pub fn shy(n: i64 = hidden()) -> bool { return n > 0 }
pub fn plain(n: i64 = 1) -> bool { return n > 0 }
";
    let file = SourceFile::new("lib.avo", library.to_string());
    let lowered = lower_and_check(&file, &avocet_parser::parse(&file).program);
    assert!(lowered.diagnostics.is_empty(), "{:?}", lowered.diagnostics);
    for strip in [false, true] {
        for (clause, code) in [
            ("lib.quiet(n)", None),
            ("lib.plain()", None),
            ("lib.shy(n)", None),
            ("lib.loud(n)", Some("lib.avo")),
            ("lib.shy()", Some("lib.avo")),
        ] {
            let mut export = ModuleExport::from_hir("lib", &lowered.program);
            if strip {
                export.strip_spans();
            }
            let mut registry = ModuleRegistry::new();
            registry.register(export);
            let source = format!("use lib\nfn f(n: i64) requires {clause} {{}}\n");
            let main = SourceFile::new("main.avo", source);
            let ast = avocet_parser::parse(&main);
            let found = lower_with_registry(&main, &ast.program, &registry).diagnostics;
            let codes: Vec<_> = found.iter().map(|d| d.code.as_str()).collect();
            assert_eq!(codes, code.map_or(vec![], |_| vec!["E4030"]), "{clause}");
            if let Some(file) = code
                && !strip
            {
                assert!(
                    found[0].spans.iter().any(|s| s.file == file),
                    "{clause}: {found:#?}"
                );
            }
        }
    }
}
