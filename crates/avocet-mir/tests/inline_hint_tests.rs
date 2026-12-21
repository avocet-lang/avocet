//! RFC-0020 `@inline`: a hinted callee is inlined at call sites outside loops, keeps every
//! eligibility check of the automatic loop inliner, and is part of the MIR fingerprint.

use avocet_diag::SourceFile;
use avocet_mir::{MirCallee, MirExpr, MirExprKind, MirProgram, MirStmt, hash_mir_fn};

fn lower(text: &str) -> MirProgram {
    let src = SourceFile::new("main.avo", text);
    let parsed = avocet_parser::parse(&src);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&src, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let mir = avocet_mir::lower_and_check(&src, &hir.program);
    assert!(mir.diagnostics.is_empty(), "{:?}", mir.diagnostics);
    mir.program
}

/// Names of the functions `name` still calls directly.
fn direct_calls(program: &MirProgram, name: &str) -> Vec<String> {
    fn walk(expr: &MirExpr, program: &MirProgram, out: &mut Vec<String>) {
        if let MirExprKind::Call { callee, args } = &expr.kind {
            if let MirCallee::Function(id) = callee {
                out.push(program.functions[id.0].sig.name.clone());
            }
            for arg in args {
                walk(&arg.expr, program, out);
            }
        }
        if let MirExprKind::Binary { left, right, .. } = &expr.kind {
            walk(left, program, out);
            walk(right, program, out);
        }
        if let MirExprKind::Block(block) = &expr.kind {
            walk_block(block, program, out);
        }
    }
    fn walk_block(block: &avocet_mir::MirBlock, program: &MirProgram, out: &mut Vec<String>) {
        for stmt in &block.stmts {
            match stmt {
                MirStmt::Let { value, .. } | MirStmt::Expr(value) => walk(value, program, out),
                MirStmt::Return { value: Some(v), .. } => walk(v, program, out),
                _ => {}
            }
        }
        if let Some(tail) = &block.tail_expr {
            walk(tail, program, out);
        }
    }
    let f = program
        .functions
        .iter()
        .find(|f| f.sig.name == name)
        .unwrap_or_else(|| panic!("no function {name}"));
    let mut out = Vec::new();
    walk_block(&f.body, program, &mut out);
    out
}

const PROGRAM: &str = r#"
@inline
fn hinted(x: i64) -> i64 {
    return x * 2 + 1
}

fn plain(x: i64) -> i64 {
    return x * 2 + 1
}

@inline
fn guarded(x: i64) -> i64
    requires x > 0
{
    return x - 1
}

fn caller(a: i64) -> i64 {
    let b = hinted(a)
    let c = plain(b)
    return guarded(c)
}

fn main() {
    print("{caller(3)}")
}
"#;

#[test]
fn hinted_callees_are_inlined_outside_loops() {
    let program = lower(PROGRAM);
    let stats = &program.inlining_stats;
    assert_eq!(stats.hinted_callees, 1, "{stats:?}");
    assert_eq!(stats.hinted_inlined_sites, 1, "{stats:?}");
    assert_eq!(stats.loop_inlined_sites, 0, "{stats:?}");
    let calls = direct_calls(&program, "caller");
    assert!(!calls.contains(&"hinted".to_string()), "{calls:?}");
    assert!(
        calls.contains(&"plain".to_string()),
        "unhinted calls stay: {calls:?}"
    );
    assert!(
        calls.contains(&"guarded".to_string()),
        "contracts keep a callee out of the inliner even with a hint: {calls:?}"
    );
}

#[test]
fn inline_hint_changes_the_mir_fingerprint() {
    let program = lower(PROGRAM);
    let f = program
        .functions
        .iter()
        .find(|f| f.sig.name == "hinted")
        .unwrap();
    let mut unhinted = f.clone();
    unhinted.sig.inline_hint = false;
    assert_ne!(hash_mir_fn(f), hash_mir_fn(&unhinted));
}

/// A callee whose body ends in an `if` that `return`s from both branches is inlined as a
/// value: no `return` of the callee may remain in the caller, where it would leave the caller.
#[test]
fn returning_if_tail_is_inlined_without_returns() {
    let program = lower(
        r#"
fn label(n: i64) -> i64 {
    if n > 10 {
        return 7
    } else if n > 5 {
        return 6
    } else {
        return 8
    }
}

fn main() {
    let mut i = 0
    while i < 2 {
        print("{label(i)}")
        i += 1
    }
}
"#,
    );
    assert_eq!(
        program.inlining_stats.loop_inlined_sites, 1,
        "{:?}",
        program.inlining_stats
    );
    let main = program
        .functions
        .iter()
        .find(|f| f.sig.name == "main")
        .unwrap();
    let mut returns = 0;
    avocet_mir::visit_block_stmts(&main.body, &mut |stmt| {
        returns += usize::from(matches!(stmt, MirStmt::Return { .. }));
    });
    assert_eq!(returns, 0, "{:#?}", main.body);
}
