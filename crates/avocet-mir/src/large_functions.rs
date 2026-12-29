//! `W7001` (`large_function`): functions so long that LLVM Release compiles them slowly.
//!
//! The passes of this compiler take time in proportion to a function's length, but LLVM's do
//! not: past the limit, `clang -O3` takes 2 to 5 times as long for a function twice as long. The warning names
//! the function while the user can still split it. It never changes how the function is compiled.

use std::collections::HashMap;

use avocet_diag::{ByteSpan, Diagnostic, ErrorCode, SourceFile, SpanRole};

use crate::cfg::MirCfgBody;
use crate::contracts::source_function;
use crate::mir::MirProgram;

/// The largest body that compiles without a warning, in lines of `--dump-mir`: instructions and
/// terminators. `clang -O3` takes 0.4 to 1.7 seconds for a body of this size (measured in
/// `docs/reports/benchmarks/large-function-policy-windows.md`).
///
/// Instructions follow that time for every shape of code. Blocks and edges do not: a body
/// without a branch is one block, however long it is.
pub const LARGE_FUNCTION_INSTS: usize = 10_000;

/// The number of instructions and terminators of `cfg`.
fn body_insts(cfg: &MirCfgBody) -> usize {
    cfg.blocks.iter().map(|bb| bb.insts.len() + 1).sum()
}

/// Warns about each function of `program` that is larger than [`LARGE_FUNCTION_INSTS`].
///
/// The instances of a generic function share its declaration and get one warning, for the
/// largest. Inline tests are left out because only the JIT compiles them.
pub(crate) fn run_large_function_pass(
    source: &SourceFile,
    program: &MirProgram,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let methods = program.impls.iter().flat_map(|imp| &imp.methods);
    let mut reported: Vec<(ByteSpan, String, usize, usize)> = Vec::new();
    let mut by_span: HashMap<ByteSpan, usize> = HashMap::new();
    for f in program.functions.iter().chain(methods) {
        let insts = body_insts(&f.cfg);
        if insts <= LARGE_FUNCTION_INSTS {
            continue;
        }
        let blocks = f.cfg.blocks.len();
        match by_span.get(&f.sig.span) {
            Some(&at) if reported[at].2 >= insts => {}
            Some(&at) => (reported[at].2, reported[at].3) = (insts, blocks),
            None => {
                by_span.insert(f.sig.span, reported.len());
                reported.push((f.sig.span, source_function(&f.sig.name), insts, blocks));
            }
        }
    }
    for (span, name, insts, blocks) in reported {
        diagnostics.push(
            Diagnostic::builder(
                ErrorCode::W7001,
                format!(
                    "Function '{name}' is very large: {insts} MIR instructions in {blocks} \
                     basic blocks (over {LARGE_FUNCTION_INSTS} instructions). `--release` \
                     compile time grows much faster than the length of a function."
                ),
            )
            .with_span(source.diagnostic_span(
                span,
                SpanRole::Primary,
                Some("split this function into smaller functions".to_string()),
                true,
            ))
            .build(),
        );
    }
}
