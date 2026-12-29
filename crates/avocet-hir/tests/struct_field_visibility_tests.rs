//! RFC-0028: a struct field without `pub` can be named only in the module that defines the struct.

use avocet_diag::{Diagnostic, Severity, SourceFile};
use avocet_hir::{ModuleExport, ModuleRegistry, lower_with_registry};

const LIB: &str = "\
use std.json
pub struct Inner { x: i64, pub y: i64 }
pub struct Counter {
    count: i64
    pub tag: i64 = 0
    log: [i64] = []
    pub inner: Inner = Inner { x: 1, y: 2 }
    invariant count >= 0
}
pub struct Settings { pub name: str, retries: i64 = 3 }
pub struct Open { pub n: i64 }
pub struct Holder { pub open: Open, pub secret: Sealed }
pub struct Sealed { key: str }
pub struct Box<T> { value: T, pub label: str = \"\" }
pub struct Hook { run: fn(i64) -> i64, pub open: fn(i64) -> i64 }
pub enum Shape { Rect { w: i64, h: i64 = 1 }, Dot(Counter) }
pub trait Show { fn show(self) -> str }
impl Counter {
    pub fn new() -> Counter { return Counter { count: 1 } }
    pub fn read(self) -> i64 { return self.count }
}
pub fn make() -> Counter { return Counter { count: 1 } }
pub fn holder() -> Holder { return Holder { open: Open { n: 1 }, secret: Sealed { key: \"k\" } } }
pub fn hook() -> Hook { return Hook { run: |x: i64| x, open: |x: i64| x } }
pub fn wrap<T>(value: T) -> Box<T> { return Box { value: value } }
pub fn unwrap<T>(b: Box<T>) -> T { return b.value }
pub fn positive(c: Counter) -> bool { return c.count > 0 }
pub fn text<T: json.Serialize>(value: T) -> str { return json.encode(value) }
pub fn own_text(c: Sealed) -> str { return text(c) }
pub fn parse<T: json.Deserialize>(raw: str) -> bool {
    return match json.decode<T>(raw) { Ok(_) => true, Err(_) => false }
}
test \"own fields\" {
    let mut c = Counter { count: 1, log: [1] }
    c.count += 1
    c.log.push(2)
    assert c.count == 2
}
";

/// The errors of `source`, a module that imports [`LIB`] as `lib`.
fn errors(source: &str) -> Vec<Diagnostic> {
    let file = SourceFile::new("lib.avo", LIB.to_string());
    let parsed = avocet_parser::parse(&file);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let library = lower_with_registry(&file, &parsed.program, &ModuleRegistry::new());
    assert!(library.diagnostics.is_empty(), "{:?}", library.diagnostics);
    let mut registry = ModuleRegistry::new();
    registry.register(ModuleExport::from_hir("lib", &library.program));

    let main = SourceFile::new("main.avo", source.to_string());
    let parsed = avocet_parser::parse(&main);
    assert!(
        parsed.diagnostics.is_empty(),
        "{source}: {:?}",
        parsed.diagnostics
    );
    lower_with_registry(&main, &parsed.program, &registry)
        .diagnostics
        .into_iter()
        .filter(|d| d.severity == Severity::Error)
        .collect()
}

/// `body` runs in a function with a counter `c` and has one `E4011` for each of `expected`: the
/// source text that the diagnostic points at, and a part of the message.
fn rejects(body: &str, expected: &[(&str, &str)]) {
    let source = format!(
        "use lib\nuse std.json\nfn change(v: mut i64) {{ v += 1 }}\nfn f(c: mut lib.Counter) {{\n{body}\n}}\n"
    );
    let found = errors(&source);
    let lines: Vec<&str> = source.lines().collect();
    let actual: Vec<_> = found
        .iter()
        .map(|d| {
            let span = &d.spans[0];
            let line = lines[span.line - 1];
            (&line[span.col_start - 1..], d.code.as_str(), &d.message)
        })
        .collect();
    assert_eq!(found.len(), expected.len(), "{body}: {found:#?}");
    for ((at, code, message), (text, part)) in actual.iter().zip(expected) {
        assert_eq!(*code, "E4011", "{body}: {message}");
        assert!(at.starts_with(text), "{body}: points at '{at}'");
        assert!(message.contains(part), "{body}: {message}");
    }
    for d in &found {
        assert!(d.patches.is_empty(), "{body}: no patch widens the API");
    }
}

fn accepts(body: &str) {
    rejects(body, &[]);
}

#[test]
fn every_use_of_a_private_field_by_name_is_rejected() {
    for (body, at) in [
        ("    let n = c.count", "count"),
        ("    let n = lib.make().count + 1", "count"),
        ("    c.count = 5", "count"),
        ("    c.count += 5", "count"),
        ("    change(c.count)", "count"),
        ("    c.log.push(1)", "log"),
        ("    c.log[0] = 1", "log"),
        ("    let n = c.log.len", "log"),
        ("    println(\"{c.count}\")", "count"),
        ("    let g = || c.count", "count"),
        ("    let all = [c].map(|x| x.count)", "count"),
        ("    let n = lib.hook().run(1)", "run"),
        ("    let v = lib.wrap(1).value", "value"),
        ("    c.inner.x = 1", "x"),
    ] {
        rejects(body, &[(at, "is private; mark it 'pub'")]);
    }
    rejects(
        "    let n = c.count",
        &[("count", "Field 'count' of 'lib.Counter' is private")],
    );
}

#[test]
fn public_fields_and_whole_values_stay_usable() {
    for body in [
        "    c.tag = c.tag + c.inner.y",
        "    c.tag += 1\n    change(c.tag)\n    c.inner.y = 3",
        "    let n = lib.hook().open(1)",
        "    let copy = c\n    let all = [c, copy]\n    let same = all[0] == all[1]",
        "    let n = c.read() + lib.Counter.new().read()",
        "    let v = lib.unwrap(lib.wrap(c))",
        "    let s = lib.Shape.Rect { w: 1 }\n    let n = match s {\n        lib.Shape.Rect { w, h } => w + h\n        lib.Shape.Dot(d) => d.tag\n    }",
    ] {
        accepts(body);
    }
}

#[test]
fn each_step_of_a_nested_access_is_checked() {
    rejects(
        "    let h = lib.holder()\n    let k = h.secret.key",
        &[("key", "'lib.Sealed'")],
    );
    let source =
        "use lib\nstruct Wrap { c: lib.Counter }\nfn f(w: Wrap) -> i64 { return w.c.count }\n";
    let found = errors(source);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].code, "E4011");
}

#[test]
fn literals_follow_the_default_of_each_private_field() {
    accepts("    let s = lib.Settings { name: \"a\" }\n    let o = lib.Open { n: 1 }");
    rejects(
        "    let s = lib.Settings { name: \"a\", retries: 1 }",
        &[("retries", "Field 'retries' of 'lib.Settings' is private")],
    );
    rejects(
        "    let d = lib.Counter { tag: 1 }",
        &[("lib.Counter", "private field 'count' has no default")],
    );
    rejects(
        "    let d = lib.Counter { count: 1 }",
        &[("count", "Field 'count' of 'lib.Counter' is private")],
    );
    // A generic struct has the same rules.
    rejects(
        "    let b: lib.Box<i64> = lib.Box { label: \"a\" }",
        &[("lib.Box", "private field 'value' has no default")],
    );
    rejects(
        "    let b = lib.Box { value: 1 }",
        &[("value", "Field 'value' of 'lib.Box' is private")],
    );
    // A shorthand names the field too.
    rejects(
        "    let retries = 1\n    let s = lib.Settings { name: \"a\", retries: retries }",
        &[("retries: retries", "is private")],
    );
}

#[test]
fn an_impl_in_another_module_has_no_access() {
    for source in [
        "use lib\nimpl lib.Counter { fn peek(self) -> i64 { return self.count } }\n",
        "use lib\nimpl lib.Show for lib.Counter { pub fn show(self) -> str { return \"{self.count}\" } }\n",
    ] {
        let found = errors(source);
        assert_eq!(found.len(), 1, "{source}: {found:#?}");
        assert_eq!(found[0].code, "E4011", "{source}");
    }
}

#[test]
fn contracts_use_the_fields_of_their_own_module() {
    accepts("    let ok = lib.positive(c)");
    let own =
        errors("use lib\nfn f(c: lib.Counter) -> i64 requires lib.positive(c) { return 1 }\n");
    assert!(own.is_empty(), "{own:#?}");
    let found = errors("use lib\nfn f(c: lib.Counter) -> i64 requires c.count > 0 { return 1 }\n");
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].code, "E4011");
}

#[test]
fn json_needs_access_to_every_field() {
    accepts(
        "    let a = json.encode(lib.Open { n: 1 })\n    let b = json.decode<lib.Open>(a)\n    let t = lib.text(lib.Open { n: 1 })\n    let s = lib.own_text(lib.holder().secret)",
    );
    for (body, at, part) in [
        (
            "    let a = json.encode(lib.holder().secret)",
            "json.encode",
            "'key'",
        ),
        (
            "    let a = json.decode<lib.Sealed>(\"\")",
            "json.decode",
            "'key'",
        ),
        (
            "    let a = json.encode(lib.holder())",
            "json.encode",
            "'secret.key'",
        ),
        (
            "    let a = lib.text(lib.holder())",
            "lib.text",
            "'secret.key'",
        ),
        (
            "    let a = lib.parse<lib.Sealed>(\"\")",
            "lib.parse",
            "'key'",
        ),
    ] {
        rejects(body, &[(at, part)]);
    }
    // A type parameter is judged where it becomes concrete, also through another `impl`.
    let source = "\
use lib
use std.json
trait Text { fn text(self) -> str }
struct Of<T> { v: T }
impl<T: json.Serialize> Text for Of<T> { pub fn text(self) -> str { return json.encode(self.v) } }
fn relay<T: json.Serialize>(v: T) -> str { return lib.text(v) }
fn show<T: Text>(v: T) -> str { return v.text() }
fn f(s: lib.Sealed, o: lib.Open) {
    let a = relay(o)
    let b = show(Of { v: o })
    let c = relay(s)
    let d = show(Of { v: s })
}
";
    let found = errors(source);
    let lines: Vec<_> = found
        .iter()
        .map(|d| (d.code.as_str(), d.spans[0].line))
        .collect();
    assert_eq!(lines, [("E4011", 11), ("E4011", 12)], "{found:#?}");
}

#[test]
fn an_unsupported_json_type_keeps_its_own_error() {
    let found =
        errors("use lib\nuse std.json\nfn f(h: lib.Hook) -> str { return json.encode(h) }\n");
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].code, "E4014");
}

#[test]
fn fields_of_runtime_records_and_ids_are_public() {
    let source = "\
use std.json
use std.fs
fn f(id: Id<i64>) -> i64 {
    let n = match json.decode<i64>(\"x\") { Ok(v) => v, Err(e) => e.line + e.column }
    let m = match fs.read_text(\"x\") { Ok(t) => t, Err(e) => \"{e}\" }
    return n + i64(id.index) + i64(id.generation)
}
";
    let found = errors(source);
    assert!(found.is_empty(), "{found:#?}");
}
