//! `W7001`: the size limit, and which functions it counts.

use avocet_diag::{Diagnostic, Severity, SourceFile};
use avocet_mir::{LARGE_FUNCTION_INSTS, MirProgram};

fn lower(text: &str) -> (MirProgram, Vec<Diagnostic>) {
    let source = SourceFile::new("large.avo", text);
    let parsed = avocet_parser::parse(&source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    assert!(hir.diagnostics.is_empty(), "{:?}", hir.diagnostics);
    let mir = avocet_mir::lower_and_check_for_codegen(&source, &hir.program);
    (mir.program, mir.diagnostics)
}

/// Each statement is one MIR instruction.
fn adds(count: usize) -> String {
    "    t += 1\n".repeat(count)
}

fn function(count: usize) -> String {
    let body = adds(count);
    format!("fn long(n: i64) -> i64 {{\n    let mut t = n\n{body}    return t\n}}\n")
}

#[test]
fn the_limit_counts_instructions_and_terminators() {
    let (program, _) = lower(&function(1));
    let blocks = &program.functions[0].cfg.blocks;
    let fixed: usize = blocks.iter().map(|bb| bb.insts.len() + 1).sum::<usize>() - 1;

    let (_, diagnostics) = lower(&function(LARGE_FUNCTION_INSTS - fixed));
    assert!(diagnostics.is_empty(), "{diagnostics:?}");

    let (_, diagnostics) = lower(&function(LARGE_FUNCTION_INSTS - fixed + 1));
    let [warning] = diagnostics.as_slice() else {
        panic!("{diagnostics:?}");
    };
    assert_eq!(warning.code, "W7001");
    assert_eq!(warning.category, "large_function");
    assert_eq!(warning.severity, Severity::Warning);
    assert_eq!(warning.spans[0].line, 1);
    let expected = format!(
        "Function 'long' is very large: {} MIR instructions in 1 basic blocks",
        LARGE_FUNCTION_INSTS + 1
    );
    assert!(
        warning.message.starts_with(&expected),
        "{}",
        warning.message
    );
}

#[test]
fn the_instances_of_a_generic_function_get_one_warning() {
    let source = format!(
        "fn long<T>(x: T, n: i64) -> i64 {{\n    let mut t = n\n{}    return t\n}}\n\n\
         fn main() {{\n    println(\"{{long(1, 2) + long(true, 3)}}\")\n}}\n",
        adds(LARGE_FUNCTION_INSTS)
    );
    let (program, diagnostics) = lower(&source);
    assert!(
        program.functions.len() > 3,
        "the template and two instances"
    );
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert!(diagnostics[0].message.starts_with("Function 'long' is"));
}

#[test]
fn methods_count_and_inline_tests_do_not() {
    let body = adds(LARGE_FUNCTION_INSTS);
    let method = format!(
        "struct Counter {{\n    n: i64\n}}\n\nimpl Counter {{\n    fn run(self) -> i64 {{\n    \
         let mut t = self.n\n{body}    return t\n    }}\n}}\n"
    );
    let (_, diagnostics) = lower(&method);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].code, "W7001");
    assert_eq!(diagnostics[0].spans[0].line, 6);

    // LLVM never compiles an inline test.
    let test = format!("test \"long\" {{\n    let mut t = 0\n{body}    assert t > 0\n}}\n");
    let (_, diagnostics) = lower(&test);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}
