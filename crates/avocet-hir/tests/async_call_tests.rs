//! `E4029`: an async function is called with `await`, or as the whole body of a task.

use avocet_diag::{Diagnostic, SourceFile};

const DECLS: &str = "use std.http
async fn f(n: i64) -> [i64] { return [n] }
async fn r(n: i64) -> Result<[i64], str> { return Ok([n]) }
async fn id<T>(v: T) -> T { return v }
struct S { n: i64 }
impl S { async fn m(self) -> i64 { return self.n } }
trait Get { async fn get(self) -> i64 }
impl Get for S { async fn get(self) -> i64 { return self.n } }
";

fn check(source: &str) -> Vec<Diagnostic> {
    let file = SourceFile::new("calls.avo", source.to_string());
    let ast = avocet_parser::parse(&file);
    assert!(
        ast.diagnostics.is_empty(),
        "{source}: {:?}",
        ast.diagnostics
    );
    avocet_hir::lower_and_check(&file, &ast.program).diagnostics
}

fn codes(source: &str) -> Vec<String> {
    check(source).into_iter().map(|d| d.code).collect()
}

fn in_async(body: &str) -> String {
    format!("{DECLS}async fn main() {{\n    {body}\n}}\n")
}

#[test]
fn calls_without_await_are_rejected() {
    for body in [
        "f(1)",
        "let x = f(1)",
        "let x = await f(f(1).len)",
        "println(\"{f(1).len}\")",
        "let x = id<i64>(1)",
        "let x = S { n: 1 }.m()",
        "let x = S { n: 1 }.get()",
        "let x = http.get_text(\"u\")",
        "let x: i64 = task.scope(|s| async { return 1 })",
        "let x = task.timeout(5, || 1)",
        "let x = [1].map(|n| f(n))",
        "defer f(1)",
        "let x: i64 = await task.scope(|s| async { return f(1).len })",
        "let x = await task.timeout(5, || [f(1)])",
    ] {
        assert_eq!(codes(&in_async(body)), ["E4029"], "{body}");
    }
    for item in [
        "fn g() -> [i64] { return f(1) }",
        "fn main() { println(f(1).len) }",
        "fn g(xs: [i64] = f(1)) {}",
        "fn g(n: i64) requires f(n).len > 0 {}",
        "fn g<T: Get>(v: T) -> i64 { return v.get() }",
        "test \"t\" { assert f(1) == [1] }",
    ] {
        assert_eq!(codes(&format!("{DECLS}{item}\n")), ["E4029"], "{item}");
    }
}

#[test]
fn async_functions_are_not_values() {
    for body in [
        "let x = [1].map(f)",
        "let g = f",
        "let x: i64 = await task.scope(|s| async {\n        let h = s.spawn(f)\n        return 1\n    })",
    ] {
        assert_eq!(codes(&in_async(body)), ["E4029"], "{body}");
    }
}

#[test]
fn awaited_calls_and_task_bodies_are_accepted() {
    for body in [
        "await f(1)",
        "let x = (await f(1)).len",
        "let x = await f((await f(1)).len)",
        "let x = await id<i64>(1)",
        "let x = await S { n: 1 }.m() + await S { n: 1 }.get()",
        "let x = await http.get_text(\"u\")",
        "let x = [1].map(|n| await f(n))",
        "let x: i64 = await task.scope(|s| async {\n        let h = s.spawn(|| f(1))\n        return (await h).len\n    })",
        "let x: i64 = await task.scope(|s| async {\n        let h = s.spawn(|| task.timeout(5, || r(1)))\n        return 1\n    })",
        "let x = await task.timeout(5, || id<i64>(1))",
    ] {
        assert_eq!(codes(&in_async(body)), [""; 0], "{body}");
    }
    let propagated = "async fn g() -> Result<i64, str> { return Ok((await r(1)?).len) }\n";
    assert_eq!(codes(&format!("{DECLS}{propagated}")), [""; 0]);
    let test = "test \"t\" { assert await f(1) == [1] }\n";
    assert_eq!(codes(&format!("{DECLS}{test}")), [""; 0]);
}

/// Calls through a trait check the trait's signature, so an implementation cannot differ.
#[test]
fn an_implementation_is_async_exactly_when_the_trait_says_so() {
    for (declared, implemented) in [("fn", "async fn"), ("async fn", "fn")] {
        let source = format!(
            "trait T {{ {declared} m(self) -> i64 }}\nstruct S {{ n: i64 }}\n\
             impl T for S {{ {implemented} m(self) -> i64 {{ return self.n }} }}\n"
        );
        let found = check(&source);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].code, "E4001");
        assert!(found[0].message.contains("async"), "{}", found[0].message);
    }
}

#[test]
fn the_suggested_edit_awaits_the_call() {
    for (body, fixed) in [
        ("let x = f(1)", "let x = await f(1)"),
        ("let x = f(1).len", "let x = (await f(1)).len"),
        ("let x = f(1)[0]", "let x = (await f(1))[0]"),
        ("let x = r(1) ?? [2]", "let x = await r(1) ?? [2]"),
        ("let x = r(1)?", "let x = await r(1)?"),
        ("let x = r(1)?.len", "let x = (await r(1)?).len"),
        (
            "let x = f(1)\n        .len",
            "let x = (await f(1))\n        .len",
        ),
    ] {
        let source = |body: &str| {
            format!(
                "{DECLS}async fn g() -> Result<i64, str> {{\n    {body}\n    return Ok(1)\n}}\n"
            )
        };
        let found = check(&source(body));
        assert_eq!(found.len(), 1, "{body}: {found:?}");
        let patch = &found[0].patches[0];
        assert!(patch.safe_auto_apply, "{body}");
        let mut lines: Vec<String> = source(body).lines().map(str::to_string).collect();
        for edit in patch.edits.iter().rev() {
            lines[edit.line_start - 1]
                .replace_range(edit.col_start - 1..edit.col_end - 1, &edit.replacement);
        }
        let text = lines.join("\n") + "\n";
        assert_eq!(text, source(fixed), "{body}");
        assert_eq!(codes(&text), [""; 0], "{fixed}");
    }
    // A synchronous function has to become async first.
    let sync = format!("{DECLS}fn g() -> [i64] {{ return f(1) }}\n");
    assert!(check(&sync)[0].patches.is_empty());
}
