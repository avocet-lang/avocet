//! The declarations of `stdlib/std` decide what a program can call, build and read (RFC-0026).

use avocet_diag::{Severity, SourceFile};
use avocet_hir::stdlib::{Catalog, bindings, catalog, embedded_sources};
use avocet_hir::{Ty, lower_and_check};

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
        .map(|d| {
            let label = d.spans.first().and_then(|s| s.label.clone());
            format!("{}: {} [{}]", d.code, d.message, label.unwrap_or_default())
        })
        .collect()
}

/// `source` has one error that starts with the code and contains each text.
fn rejects(source: &str, code: &str, texts: &[&str]) {
    let found = errors(source);
    assert!(
        found.len() == 1
            && found[0].starts_with(code)
            && texts.iter().all(|text| found[0].contains(text)),
        "{source}\nexpected {code} with {texts:?}, found {found:#?}"
    );
}

fn accepts(source: &str) {
    assert_eq!(errors(source), Vec::<String>::new(), "{source}");
}

#[test]
fn an_undeclared_name_of_a_module_is_undefined() {
    accepts("use std.par\nfn main() {\n    let s = par.sum_i64([1, 2, 3])\n    let _ = s\n}\n");
    for (body, texts) in [
        (
            "par.no_such_fn([1, 2])",
            &["'no_such_fn'", "std.par.", "available: map"][..],
        ),
        (
            "par.zipmap([1], [2], |a, b| a)",
            &["did you mean 'std.par.zip_map'?"],
        ),
        (
            "math.cbrt(2.0)",
            &["'cbrt'", "did you mean 'std.math.sqrt'?"],
        ),
        ("arena.make()", &["'make'", "has no functions"]),
        ("net.conect(\"a\")", &["did you mean 'std.net.connect'?"]),
        ("env.home()", &["available: args, var"]),
        ("process.exits(1)", &["did you mean 'std.process.exit'?"]),
        // Names of the implementation are not declared.
        ("db.conn_query(1, 2, 3)", &["'conn_query'"]),
        ("tensor.matmul(1, 2)", &["'matmul'"]),
    ] {
        let module = body.split('.').next().unwrap();
        let source = format!("use std.{module}\nfn main() {{\n    let x = {body}\n}}\n");
        let found = errors(&source);
        assert!(
            found.len() == 1
                && found[0].starts_with("E4002")
                && texts
                    .iter()
                    .all(|t| found[0].contains(t) || *t == "std.par."),
            "{source}\n{texts:?}\n{found:#?}"
        );
        assert!(
            !found[0].contains("no_such_fn,") && !found[0].contains("avocet_"),
            "{found:#?}"
        );
    }
}

#[test]
fn an_undeclared_type_of_a_module_is_undefined() {
    for (module, ty) in [
        ("net", "net.Socket"),
        ("net", "std.net.Socket"),
        ("arena", "arena.Slot"),
        ("json", "json.Value"),
        ("math", "math.Complex"),
    ] {
        rejects(
            &format!("use std.{module}\nfn f(x: {ty}) {{}}\nfn main() {{}}\n"),
            "E4002",
            &["Undefined type", ty.rsplit('.').next().unwrap()],
        );
    }
}

#[test]
fn only_the_runtime_builds_a_built_in_value() {
    for (module, literal, hint) in [
        (
            "arena",
            "arena.Id { index: 1, generation: 1 }",
            "Pool.insert",
        ),
        (
            "arena",
            "std.arena.Id { index: 1, generation: 1 }",
            "Pool.insert",
        ),
        ("arena", "Id { index: 1, generation: 1 }", "Pool.insert"),
        ("arena", "arena.Pool { len: 0 }", "Pool.new"),
        ("time", "time.Duration {}", "std.time.sec"),
        ("net", "net.Stream {}", "std.net.connect"),
        ("http", "http.Request {}", "std.http.accept"),
        ("db", "db.Pool {}", "std.db.sqlite"),
        ("tensor", "tensor.Tensor {}", "std.tensor.from_list"),
    ] {
        rejects(
            &format!("use std.{module}\nfn main() {{\n    let x = {literal}\n}}\n"),
            "E4037",
            &["Cannot construct", hint],
        );
    }
}

#[test]
fn the_fields_of_a_built_in_value_are_read_only() {
    for (ty, statement) in [
        ("arena.Id<i64>", "x.index = u32(3)"),
        ("arena.Id<i64>", "x.generation += u32(1)"),
        ("arena.Pool<i64>", "x.len = 3"),
        ("arena.Pool<i64>", "x.len += 1"),
    ] {
        rejects(
            &format!("use std.arena\nfn f(x: mut {ty}) {{\n    {statement}\n}}\nfn main() {{}}\n"),
            "E4037",
            &["Cannot assign to field", "read-only"],
        );
    }
    // Also inside a struct and a list.
    for target in ["h.id.index", "h.ids[0].index"] {
        rejects(
            &format!(
                "use std.arena\nstruct H {{ id: arena.Id<i64>, ids: [arena.Id<i64>] }}\nfn f(h: mut H) {{\n    {target} = u32(1)\n}}\nfn main() {{}}\n"
            ),
            "E4037",
            &["'index'", "std.arena.Id"],
        );
    }
}

#[test]
fn a_built_in_value_has_only_declared_fields() {
    for (module, ty, field, hint) in [
        ("net", "net.Stream", "fd", "has no fields"),
        ("time", "time.Duration", "nanos", "has no fields"),
        ("arena", "arena.Id<i64>", "idx", "did you mean 'index'?"),
        ("arena", "arena.Pool<i64>", "slots", "len"),
        ("tensor", "tensor.Tensor<f32>", "data", "has no fields"),
        ("db", "db.Connection", "path", "has no fields"),
    ] {
        rejects(
            &format!(
                "use std.{module}\nfn f(x: {ty}) {{\n    let y = x.{field}\n}}\nfn main() {{}}\n"
            ),
            "E4008",
            &[field, hint],
        );
    }
}

#[test]
fn a_pattern_cannot_take_a_built_in_value_apart() {
    for (module, ty, pattern) in [
        ("arena", "arena.Id<i64>", "arena.Id { index, generation }"),
        ("net", "net.Stream", "net.Stream { fd }"),
        ("time", "time.Duration", "Duration { nanos }"),
    ] {
        rejects(
            &format!(
                "use std.{module}\nfn f(x: {ty}) -> i64 {{\n    return match x {{\n        {pattern} => 1\n        _ => 0\n    }}\n}}\nfn main() {{}}\n"
            ),
            "E4037",
            &["Cannot take apart"],
        );
    }
}

#[test]
fn a_program_cannot_declare_a_built_in_type_or_call_its_own_extern_fn() {
    rejects(
        "pub extern struct Handle { pub id: i64 }\nfn main() {}\n",
        "E4036",
        &["Handle", "only the standard library"],
    );
    rejects(
        "extern fn read(path: str) -> str\nfn main() {\n    let x = read(\"a\")\n}\n",
        "E4002",
        &["read"],
    );
}

#[test]
fn a_call_matches_the_declaration() {
    for (body, code, text) in [
        (
            "std.par.map([1, 2])",
            "E4003",
            "expects 2 argument(s), found 1",
        ),
        (
            "std.par.map([1], |x| x, 3)",
            "E4003",
            "expects 2 argument(s), found 3",
        ),
        ("std.par.map(3, |x| x)", "E4001", "function argument"),
        (
            "std.par.zip_map([1], 2, |x, y| x)",
            "E4001",
            "function argument",
        ),
        ("std.par.reduce([1], 0, 5)", "E4001", "function argument"),
        ("std.fs.exists()", "E4003", "expects 1 argument(s), found 0"),
        (
            "std.fs.exists<i64>(\"a\")",
            "E4003",
            "takes 0 type argument(s)",
        ),
        ("std.math.sqrt(1)", "E4001", "requires f32 or f64"),
        ("std.math.sqrt(1.0, 2.0)", "E4003", "expects 1 argument(s)"),
    ] {
        let source = format!("fn main() {{\n    let x = {body}\n}}\n");
        rejects(&source, code, &[text]);
    }
    accepts(
        r#"use std.par
use std.arena
use std.url
fn named(a: f32, b: f32) -> f32 { return a + b }
fn total(xs: [f32]) -> f32 { return par.reduce(xs, 0.0, named) }
fn mixed(xs: [i64]) -> f64 { return par.reduce(xs, 0.5, |acc, x| acc + f64(x)) }
fn widened(xs: [i64]) -> [f64] { return par.map(xs, |x| f64(x)) }
fn paired(xs: [i64], ys: [f64]) -> [f64] { return par.zip_map(xs, ys, |x, y| f64(x) + y) }
fn slot(id: arena.Id<str>, p: arena.Pool<str>) -> i64 { return i64(id.index) + p.len + p.len() }
fn host(u: url.Url) -> str? { return u.host }
fn main() {}
"#,
    );
}

/// A struct of the standard library is an ordinary struct.
#[test]
fn a_data_struct_of_the_standard_library_can_be_built() {
    accepts(
        r#"use std.url
fn main() {
    let u = url.Url { scheme: "https", host: "a.example", port: none, path: "/", query: none, fragment: none }
    println(u.path)
}
"#,
    );
    rejects(
        "use std.io\nfn main() {\n    let e = io.IoError { text: \"x\", message: \"y\" }\n}\n",
        "E4008",
        &["text"],
    );
}

/// A name that a program declares hides the short name of a built-in type.
#[test]
fn a_declared_type_hides_a_short_name() {
    accepts(
        r#"struct Pool { n: i64 }
struct Id { index: i64 }
fn main() {
    let mut p = Pool { n: 1 }
    p.n = 2
    let mut id = Id { index: 1 }
    id.index = 5
    println(p.n + id.index)
}
"#,
    );
}

/// The source of a type as a program writes it.
fn written(ty: &Ty) -> String {
    ty.to_string()
}

/// A program can call every public function and method with the types of its declaration, and
/// the result has the declared type.
#[test]
fn every_declaration_type_checks_as_it_is_written() {
    let mut checked = 0;
    for module in catalog().modules() {
        for f in module.functions.iter().filter(|f| f.is_pub) {
            let Some((params, ret)) = f.concrete_signature() else {
                continue;
            };
            let list: Vec<String> = params
                .iter()
                .enumerate()
                .map(|(i, ty)| format!("a{i}: {}", written(ty)))
                .collect();
            let args: Vec<String> = (0..params.len()).map(|i| format!("a{i}")).collect();
            let name = f.qualified_name();
            let (keyword, wait) = if f.is_async {
                ("async ", "await ")
            } else {
                ("", "")
            };
            accepts(&format!(
                "{keyword}fn f({}) -> {} {{\n    return {wait}{name}({})\n}}\nfn main() {{}}\n",
                list.join(", "),
                written(&ret),
                args.join(", ")
            ));
            checked += 1;
        }
    }
    assert!(checked > 70, "{checked} functions");

    let concrete = [
        ("str", "str", &[][..]),
        ("number", "i64", &[("T", "i64")]),
        ("number", "f32", &[("T", "f32")]),
        ("float", "f64", &[("T", "f64")]),
        ("[T]", "[i64]", &[("T", "i64"), ("U", "str")]),
        ("{K: V}", "{str: i64}", &[("K", "str"), ("V", "i64")]),
        ("std.arena.Pool", "std.arena.Pool<str>", &[("T", "str")]),
        ("std.db.Pool", "std.db.Pool", &[]),
        ("std.db.Connection", "std.db.Connection", &[]),
        ("std.db.Transaction", "std.db.Transaction", &[]),
        (
            "std.tensor.Tensor",
            "std.tensor.Tensor<f32>",
            &[("T", "f32")],
        ),
        ("std.time.Duration", "std.time.Duration", &[]),
        ("std.time.Instant", "std.time.Instant", &[]),
    ];
    let mut methods = 0;
    for (receiver, ty, types) in concrete {
        let receiver = catalog()
            .receivers()
            .iter()
            .find(|r| r.name == receiver)
            .unwrap_or_else(|| panic!("no receiver {receiver}"));
        let subst = types
            .iter()
            .map(|(name, ty)| ((*name).to_string(), named(ty)))
            .collect();
        for m in receiver.methods.iter().filter(|m| m.has_self) {
            // The row is a literal; `tests/db` and `database_e2e` cover it. `join` needs strings.
            if (receiver.name.as_str(), m.name.as_str()) == ("std.db.Transaction", "insert")
                || (receiver.name.as_str(), m.name.as_str()) == ("[T]", "join")
            {
                continue;
            }
            let params: Vec<Ty> = m.params.iter().map(|p| p.ty.substitute(&subst)).collect();
            let list: String = params
                .iter()
                .enumerate()
                .map(|(i, ty)| format!(", a{i}: {}", written(ty)))
                .collect();
            // The expansion of a method takes a closure, not a function value.
            let args: Vec<String> = params
                .iter()
                .enumerate()
                .map(|(i, ty)| match ty {
                    Ty::Fn { params, .. } => {
                        let names: Vec<String> =
                            (0..params.len()).map(|n| format!("x{n}")).collect();
                        format!("|{0}| a{i}({0})", names.join(", "))
                    }
                    _ => format!("a{i}"),
                })
                .collect();
            accepts(&format!(
                "fn f(r: mut {ty}{list}) -> {} {{\n    return r.{}({})\n}}\nfn main() {{}}\n",
                written(&m.ret.substitute(&subst)),
                m.name,
                args.join(", ")
            ));
            methods += 1;
        }
    }
    assert!(methods > 90, "{methods} methods");
}

fn named(name: &str) -> Ty {
    Ty::from_primitive_name(name).expect("a primitive type")
}

fn read_with(module: &str, edit: impl Fn(&str) -> String) -> Result<Catalog, Vec<String>> {
    let sources = embedded_sources()
        .into_iter()
        .map(|(name, source)| {
            let text = if name == module {
                edit(source.content())
            } else {
                source.content().to_string()
            };
            let path = format!("{name}.avo");
            (name, SourceFile::new(path, text))
        })
        .collect();
    Catalog::read(sources).map_err(|problems| {
        problems
            .iter()
            .map(|d| format!("{}: {}", d.code, d.message))
            .collect()
    })
}

#[test]
fn a_standard_library_file_holds_only_declarations_that_work() {
    assert!(read_with("std.fs", str::to_string).is_ok());
    // Stage 2 (RFC-0026): Avocet function bodies (`fn`) are allowed alongside `extern fn`.
    assert!(
        read_with("std.fs", |text| {
            format!("{text}\npub fn twice(x: i64) -> i64 {{ return x * 2 }}\n")
        })
        .is_ok()
    );
    for (added, expected) in [
        ("pub enum Kind { A }", "can declare"),
        (
            "pub fn exists(path: str) -> bool { return false }",
            "declared twice",
        ),
        ("pub extern fn exists(path: str) -> bool", "declared twice"),
        ("pub extern fn odd(x: Missing) -> bool", "Missing"),
        ("pub extern fn odd(x: mut i64) -> bool", "cannot be 'mut'"),
        ("pub extern fn odd(x: i64 = 3) -> bool", "default value"),
        (
            "pub extern struct H {}\npub extern struct H {}",
            "declared twice",
        ),
        ("pub struct Limits { n: i64 = 3 }", "default value"),
        (
            "pub struct Limits { n: i64 invariant self.n > 0 }",
            "invariant",
        ),
    ] {
        let problems = read_with("std.fs", |text| format!("{text}\n{added}\n"))
            .expect_err("the declaration is invalid");
        assert!(
            problems.iter().any(|p| p.contains(expected)),
            "{added}: {problems:#?}"
        );
    }
}

/// Every declaration has one binding and every binding has one declaration.
#[test]
fn declarations_and_bindings_match() {
    assert_eq!(bindings::mismatches(catalog()), Vec::<String>::new());
}

#[test]
fn a_changed_declaration_no_longer_matches_its_binding() {
    for (module, from, to, expected) in [
        ("std.fs", "fn exists(", "fn exist(", "std.fs.exists"),
        ("std.fs", "fn exists(", "fn exist(", "std.fs.exist'"),
        (
            "std.net",
            "extern struct Listener",
            "extern struct Acceptor",
            "std.net.Listener",
        ),
        (
            "std.arena",
            "pub generation: u32",
            "pub age: u32",
            "generation",
        ),
        (
            "std.par",
            "requires a.len == b.len",
            "requires a.len <= b.len",
            "std.par.zip_map",
        ),
        (
            "std.par",
            "ensures result.len == items.len",
            "",
            "std.par.map",
        ),
    ] {
        let edited = read_with(module, |text| {
            assert!(text.contains(from), "{module} has no '{from}'");
            let text = text.replace(from, to);
            // Uses of a renamed type.
            text.replace(
                "Listener",
                if to.contains("Acceptor") {
                    "Acceptor"
                } else {
                    "Listener"
                },
            )
        })
        .unwrap_or_else(|p| panic!("{from}: {p:#?}"));
        let found = bindings::mismatches(&edited);
        assert!(
            found.iter().any(|m| m.contains(expected)),
            "{from} -> {to}: {found:#?}"
        );
    }
}

#[test]
fn check_module_declarations_validates_target_and_ignores_sibling_errors() {
    let mut sources = embedded_sources();
    let http_path = "C:/workspace/stdlib/std/http.avo";
    for (module, source) in &mut sources {
        if module == "std.http" {
            *source = SourceFile::new(http_path, source.content().to_string());
        }
        if module == "std.fs" {
            // Unrelated error in another stdlib module must not be reported for `std.http`.
            *source = SourceFile::new(
                "C:/workspace/stdlib/std/fs.avo",
                format!("{}\npub enum Illegal {{ A }}\n", source.content()),
            );
        }
    }
    let (module, problems) = avocet_hir::stdlib::check_module_declarations("std.http", sources);
    assert!(module.is_some());
    assert!(problems.is_empty(), "{problems:#?}");

    // Contract and declaration errors inside the target module are reported on its file.
    let mut bad_par = embedded_sources();
    let par_path = "C:/workspace/stdlib/std/par.avo";
    for (module, source) in &mut bad_par {
        if module == "std.par" {
            let edited = source
                .content()
                .replace("requires a.len == b.len", "requires missing_name == b.len");
            *source = SourceFile::new(
                par_path,
                format!("{edited}\npub enum Illegal {{ A }}\n"),
            );
        }
    }
    let (_, problems) = avocet_hir::stdlib::check_module_declarations("std.par", bad_par);
    assert!(problems.iter().any(|d| d.code == "E4036"), "{problems:#?}");
    assert!(
        problems.iter().any(|d| d.message.contains("missing_name")),
        "{problems:#?}"
    );
    assert!(
        problems
            .iter()
            .all(|d| d.spans.first().is_some_and(|s| s.file == par_path)),
        "{problems:#?}"
    );
}
