//! Each kind of difference between a declaration and its implementation is reported.

use avocet_diag::SourceFile;
use avocet_hir::stdlib::{Catalog, embedded_sources};
use avocet_rt::std_abi::RecordLayout;

use super::*;

/// The library with `from` replaced by `to` in one declaration file.
fn changed(module: &str, from: &str, to: &str) -> Catalog {
    let mut sources = embedded_sources();
    let (_, source) = sources
        .iter_mut()
        .find(|(name, _)| name == module)
        .expect("the module exists");
    let text = source.content().replace("\r\n", "\n");
    assert_eq!(text.matches(from).count(), 1, "'{from}' in {module}");
    *source = SourceFile::new(source.name().to_string(), text.replace(from, to));
    Catalog::read(sources).expect("the changed library is valid")
}

fn embedded() -> Catalog {
    Catalog::read(embedded_sources()).expect("the library is valid")
}

/// `found` has a report with each of `texts`.
fn reports(found: &[String], texts: &[&str]) {
    assert!(
        found
            .iter()
            .any(|problem| texts.iter().all(|text| problem.contains(text))),
        "expected a report with {texts:?}, found {found:#?}"
    );
}

#[test]
fn the_library_matches_its_implementations() {
    let found = problems(&embedded(), &Implementations::current());
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn a_declaration_without_an_implementation_is_reported() {
    let source = "pub extern fn exists(path: str) -> bool";
    let more = format!("pub extern fn is_link(path: str) -> bool\n\n{source}");
    let found = problems(
        &changed("std.fs", source, &more),
        &Implementations::current(),
    );
    reports(&found, &["'std.fs.is_link'", "no implementation"]);

    let found = problems(
        &changed("std.fs", source, "pub extern fn present(path: str) -> bool"),
        &Implementations::current(),
    );
    reports(&found, &["'std.fs.present'", "no implementation"]);
    reports(&found, &["'std.fs.exists'", "no declaration"]);
}

#[test]
fn a_missing_runtime_function_is_reported() {
    let mut current = Implementations::current();
    current.core_fns.retain(|f| f.name != "avocet_fs_exists");
    reports(
        &problems(&embedded(), &current),
        &["'std.fs.exists'", "has no function 'avocet_fs_exists'"],
    );

    let mut current = Implementations::current();
    current.std_fns.retain(|f| f.symbol != "avocet_fs_exists");
    reports(
        &problems(&embedded(), &current),
        &["'std.fs.exists'", "does not state its values"],
    );

    let mut current = Implementations::current();
    current.bindings.retain(|b| b.name != "std.fs.exists");
    reports(
        &problems(&embedded(), &current),
        &["no declaration uses", "'avocet_fs_exists'"],
    );
}

#[test]
fn another_signature_is_reported() {
    let source = "pub extern fn exists(path: str) -> bool";
    for (declared, texts) in [
        (
            "pub extern fn exists(path: i64) -> bool",
            &["'i64' as argument 1", "reads Str"][..],
        ),
        (
            "pub extern fn exists(path: str) -> i64",
            &["returns 'i64'", "returns Bool"],
        ),
        (
            "pub extern fn exists(path: str, follow: bool) -> bool",
            &["passes 2 + 0", "takes 1 + 0"],
        ),
    ] {
        let found = problems(
            &changed("std.fs", source, declared),
            &Implementations::current(),
        );
        reports(&found, &[&["'std.fs.exists'"], texts].concat());
    }
}

#[test]
fn another_field_layout_is_reported() {
    let record = |name: &str| {
        *STD_RECORDS
            .iter()
            .find(|r| r.name == name)
            .expect("the runtime builds the record")
    };
    let replaced = |changed: &'static RecordLayout| {
        let mut current = Implementations::current();
        for layout in &mut current.records {
            if layout.name == changed.name {
                *layout = changed;
            }
        }
        problems(&embedded(), &current)
    };
    let output = record("std.process.ProcessOutput");

    // Two fields change places, an offset moves, or the struct grows.
    let mut fields = output.fields.to_vec();
    fields.swap(0, 1);
    let mut moved = output.fields.to_vec();
    moved[1].2 += 8;
    for (fields, size) in [
        (fields, output.size),
        (moved, output.size),
        (output.fields.to_vec(), output.size + 8),
    ] {
        let layout = Box::leak(Box::new(RecordLayout {
            name: output.name,
            fields: fields.leak(),
            size,
            align: output.align,
        }));
        let found = replaced(layout);
        reports(&found, &["'std.process.ProcessOutput' is declared as"]);
    }

    let mut current = Implementations::current();
    current.records.retain(|r| r.name != "std.url.Url");
    reports(&problems(&embedded(), &current), &["the runtime builds"]);
}

#[test]
fn another_wasi_operation_is_reported() {
    let without = |name: &str| match name {
        "std.fs.exists" => None,
        name => wasm_system::operation(name),
    };
    let mut current = Implementations::current();
    current.wasi = without;
    reports(
        &problems(&embedded(), &current),
        &["'std.fs.exists' has no WASI operation"],
    );

    let other = |name: &str| match name {
        "std.fs.exists" => wasm_system::operation("std.fs.read_text"),
        name => wasm_system::operation(name),
    };
    current.wasi = other;
    reports(
        &problems(&embedded(), &current),
        &["'std.fs.exists' returns 'bool'", "WASI operation returns"],
    );
}

#[test]
fn a_contract_that_no_code_checks_is_reported() {
    let map = "    ensures result.len == items.len";
    let found = problems(
        &changed("std.par", map, "    requires items.len > 0"),
        &Implementations::current(),
    );
    reports(&found, &["'std.par.map'", "does not check"]);

    // The generated function around a runtime call checks any contract.
    let exists = "pub extern fn exists(path: str) -> bool";
    let contract = format!("{exists}\n    requires not path.is_empty()");
    let found = problems(
        &changed("std.fs", exists, &contract),
        &Implementations::current(),
    );
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn a_changed_type_is_reported() {
    let stream = "pub extern struct Stream {}";
    let more = format!("pub extern struct Socket {{}}\n\n{stream}");
    let found = problems(
        &changed("std.net", stream, &more),
        &Implementations::current(),
    );
    reports(&found, &["'std.net.Socket' has no implementation"]);

    let found = problems(
        &changed("std.net", stream, "pub struct Stream {}"),
        &Implementations::current(),
    );
    reports(&found, &["'std.net.Stream'", "is declared 'struct'"]);

    let found = problems(
        &changed("std.arena", "pub index: u32", "pub slot: u32"),
        &Implementations::current(),
    );
    reports(&found, &["'std.arena.Id' declares the fields"]);
}
