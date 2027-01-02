//! Hot-Loop Optimization & LLVM Function Attribute Tuning Pass (Week 31).
//!
//! Runs after `scf`/`memref` progressive lowering and before `llvm` dialect / LLVM IR emission:
//! 1. **Algebraic Simplification & Constant Folding**: Folds constant integer arithmetic
//!    (`addi`, `subi`, `muli`) and eliminates zero-product / identity ops inside hot loops.
//! 2. **Hot Leaf & Small Helper Tagging**: Attaches `llvm.alwaysinline`, `llvm.inlinehint`,
//!    `llvm.nounwind`, and `llvm.pure_leaf` (`willreturn`) attributes so LLVM `-O3`
//!    aggressively inlines small helpers into loops and enables LICM / vectorization.
//! 3. **Induction Variable `nsw` Analysis**: Counts `scf.for` counted loops whose induction
//!    variable updates are lowered to `add nsw i64` for LLVM SCEV trip-count proofs.

use std::collections::HashMap;

use crate::dialect::{ArithIntBinOp, MlirAttr, MlirFunc, MlirModule, MlirOp};

/// Thresholds for MLIR → LLVM function inlining attribute hints.
pub const MLIR_ALWAYSINLINE_MAX_OPS: usize = 24;
pub const MLIR_INLINEHINT_MAX_OPS: usize = 64;
/// Guarded leaf helpers can still be profitable to inline into hot loops. Keep this separate
/// from the nounwind threshold: bounds traps are preserved when LLVM inlines the helper.
pub const MLIR_GUARDED_ALWAYSINLINE_MAX_OPS: usize = 160;

/// Function attribute that `lower` puts on functions declared with `@inline` (RFC-0020).
pub const INLINE_HINT_ATTR: &str = "avocet.inline_hint";

/// Summary metrics produced by [`run_hot_loop_opt_pass`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct HotLoopOptStats {
    pub alwaysinline_fns: usize,
    pub inlinehint_fns: usize,
    pub pure_leaf_fns: usize,
    pub folded_arith_ops: usize,
    pub nsw_loop_ivs: usize,
}

/// Runs constant folding, algebraic simplification, and hot-function attribute tuning on `module`.
pub fn run_hot_loop_opt_pass(module: &mut MlirModule) -> HotLoopOptStats {
    let mut stats = HotLoopOptStats::default();

    // 1. Fold constant integer ops inside every block (and nested `scf.for` / `scf.if` regions).
    for func in &mut module.functions {
        for bb in &mut func.blocks {
            let mut const_ints: HashMap<String, i64> = HashMap::new();
            fold_ops_in_slice(&mut bb.ops, &mut const_ints, &mut stats);
        }
    }

    // 2a. Discover pure leaf contract-clause helpers (`$requires$*`, `$ensures$*`,
    //     `$invariant$*`) that always inline cleanly without side effects, so callers such as
    //     `sift_down` do not lose guarded-leaf `alwaysinline` after contract outlining.
    let empty_clauses = HashMap::new();
    let pure_contract_clauses: HashMap<String, usize> = module
        .functions
        .iter()
        .filter(|func| !func.blocks.is_empty() && is_contract_clause_callee(&func.name))
        .filter_map(|func| {
            let summary = analyze_func(func, &empty_clauses);
            (!summary.has_calls
                && !summary.has_traps
                && !summary.has_mem_writes
                && summary.op_count <= MLIR_ALWAYSINLINE_MAX_OPS)
                .then(|| (func.name.clone(), summary.op_count))
        })
        .collect();

    // 2b. Analyze function body characteristics for LLVM inlining & purity attributes.
    for func in &mut module.functions {
        let summary = analyze_func(func, &pure_contract_clauses);
        stats.nsw_loop_ivs += summary.scf_for_count;

        if func.name != "main" {
            if !summary.has_calls
                && !summary.has_traps
                && summary.op_count <= MLIR_ALWAYSINLINE_MAX_OPS
            {
                set_bool_attr(&mut func.attrs, "llvm.alwaysinline", true);
                set_bool_attr(&mut func.attrs, "llvm.nounwind", true);
                stats.alwaysinline_fns += 1;
            } else if !summary.has_calls
                && summary.has_traps
                && summary.op_count <= MLIR_GUARDED_ALWAYSINLINE_MAX_OPS
            {
                // Preserve bounds-check/trap behavior while eliminating a hot leaf call.
                set_bool_attr(&mut func.attrs, "llvm.alwaysinline", true);
                stats.alwaysinline_fns += 1;
            } else if !summary.has_traps && summary.op_count <= MLIR_INLINEHINT_MAX_OPS {
                set_bool_attr(&mut func.attrs, "llvm.inlinehint", true);
                set_bool_attr(&mut func.attrs, "llvm.nounwind", true);
                stats.inlinehint_fns += 1;
            } else if func_has_bool_attr(func, INLINE_HINT_ATTR) {
                // A user hint only asks LLVM to weigh inlining; it never forces it and makes no
                // `nounwind` claim the heuristics above did not prove.
                set_bool_attr(&mut func.attrs, "llvm.inlinehint", true);
                stats.inlinehint_fns += 1;
            }

            if !summary.has_calls && !summary.has_traps && !summary.has_mem_writes {
                set_bool_attr(&mut func.attrs, "llvm.pure_leaf", true);
                stats.pure_leaf_fns += 1;
            }
        }
    }

    stats
}

fn is_contract_clause_callee(callee: &str) -> bool {
    let short = callee.rsplit("::").next().unwrap_or(callee);
    short.starts_with("$requires$")
        || short.starts_with("$ensures$")
        || short.starts_with("$invariant$")
}

struct FuncSummary {
    op_count: usize,
    scf_for_count: usize,
    has_calls: bool,
    has_traps: bool,
    has_mem_writes: bool,
}

fn analyze_func(func: &MlirFunc, pure_contract_clauses: &HashMap<String, usize>) -> FuncSummary {
    let mut summary = FuncSummary {
        op_count: 0,
        scf_for_count: 0,
        has_calls: false,
        has_traps: false,
        has_mem_writes: false,
    };
    for bb in &func.blocks {
        analyze_ops(&bb.ops, &func.name, pure_contract_clauses, &mut summary);
    }
    summary
}

fn analyze_ops(
    ops: &[MlirOp],
    self_name: &str,
    pure_contract_clauses: &HashMap<String, usize>,
    summary: &mut FuncSummary,
) {
    for op in ops {
        summary.op_count += 1;
        match op {
            MlirOp::FuncCall { callee, .. } => {
                if callee != self_name
                    && let Some(&clause_ops) = pure_contract_clauses.get(callee)
                {
                    summary.op_count += clause_ops;
                } else {
                    summary.has_calls = true;
                    summary.has_mem_writes = true;
                }
            }
            MlirOp::AvocetTaskScope { .. } | MlirOp::AvocetTaskSpawn { .. } => {
                summary.has_calls = true;
                summary.has_mem_writes = true;
            }
            MlirOp::AvocetAssert { .. }
            | MlirOp::AvocetAssume { .. }
            | MlirOp::AvocetBoundsCheck { .. } => {
                summary.has_traps = true;
            }
            MlirOp::AvocetGeneric { op_name, .. } => {
                if op_name == "avocet.invoke" {
                    summary.has_calls = true;
                    summary.has_mem_writes = true;
                } else if op_name == "avocet.bounds_trap" || op_name == "avocet.trap" {
                    summary.has_traps = true;
                } else if matches!(
                    op_name.as_str(),
                    "avocet.store"
                        | "avocet.alloc_struct"
                        | "avocet.alloc_list"
                        | "avocet.field_set"
                        | "avocet.index_set"
                        | "avocet.make_unique"
                ) {
                    summary.has_mem_writes = true;
                }
            }
            MlirOp::MemRefStore { .. }
            | MlirOp::MemRefAlloc { .. }
            | MlirOp::MemRefDealloc { .. }
            | MlirOp::AvocetDup { .. }
            | MlirOp::AvocetDrop { .. }
            | MlirOp::AvocetDropReuse { .. }
            | MlirOp::AvocetAllocAt { .. }
            | MlirOp::AvocetPromoteAtomic { .. } => {
                summary.has_mem_writes = true;
            }
            MlirOp::ScfIf {
                then_ops, else_ops, ..
            } => {
                analyze_ops(then_ops, self_name, pure_contract_clauses, summary);
                analyze_ops(else_ops, self_name, pure_contract_clauses, summary);
            }
            MlirOp::ScfFor { body_ops, .. } => {
                summary.scf_for_count += 1;
                analyze_ops(body_ops, self_name, pure_contract_clauses, summary);
            }
            _ => {}
        }
    }
}

fn fold_ops_in_slice(
    ops: &mut [MlirOp],
    const_ints: &mut HashMap<String, i64>,
    stats: &mut HotLoopOptStats,
) {
    for op in ops.iter_mut() {
        match op {
            MlirOp::ConstInt { result, value, .. } => {
                const_ints.insert(result.0.clone(), *value);
            }
            MlirOp::ConstIndex { result, value } => {
                const_ints.insert(result.0.clone(), *value);
            }
            MlirOp::ArithIntBin {
                result,
                op: bin_op,
                lhs,
                rhs,
                ty,
            } => {
                let lc = const_ints.get(&lhs.0).copied();
                let rc = const_ints.get(&rhs.0).copied();
                let folded = match (bin_op, lc, rc) {
                    (ArithIntBinOp::AddI, Some(a), Some(b)) => Some(a.wrapping_add(b)),
                    (ArithIntBinOp::SubI, Some(a), Some(b)) => Some(a.wrapping_sub(b)),
                    (ArithIntBinOp::MulI, Some(a), Some(b)) => Some(a.wrapping_mul(b)),
                    (ArithIntBinOp::MulI, Some(0), _) | (ArithIntBinOp::MulI, _, Some(0)) => {
                        Some(0)
                    }
                    (ArithIntBinOp::DivSI, Some(a), Some(b)) if b != 0 => Some(a.wrapping_div(b)),
                    (ArithIntBinOp::RemSI, Some(a), Some(b)) if b != 0 => Some(a.wrapping_rem(b)),
                    (ArithIntBinOp::AndI, Some(a), Some(b)) => Some(a & b),
                    (ArithIntBinOp::OrI, Some(a), Some(b)) => Some(a | b),
                    _ => None,
                };
                if let Some(val) = folded {
                    let res = result.clone();
                    let rty = ty.clone();
                    const_ints.insert(res.0.clone(), val);
                    *op = MlirOp::ConstInt {
                        result: res,
                        value: val,
                        ty: rty,
                    };
                    stats.folded_arith_ops += 1;
                }
            }
            MlirOp::ScfIf {
                then_ops, else_ops, ..
            } => {
                let mut then_consts = const_ints.clone();
                fold_ops_in_slice(then_ops, &mut then_consts, stats);
                let mut else_consts = const_ints.clone();
                fold_ops_in_slice(else_ops, &mut else_consts, stats);
            }
            MlirOp::ScfFor { body_ops, .. } => {
                let mut body_consts = const_ints.clone();
                fold_ops_in_slice(body_ops, &mut body_consts, stats);
            }
            _ => {}
        }
    }
}

fn set_bool_attr(attrs: &mut Vec<(String, MlirAttr)>, key: &str, value: bool) {
    if let Some((_, existing)) = attrs.iter_mut().find(|(k, _)| k == key) {
        *existing = MlirAttr::Bool(value);
    } else {
        attrs.push((key.to_string(), MlirAttr::Bool(value)));
    }
}

pub(crate) fn func_has_bool_attr(func: &MlirFunc, key: &str) -> bool {
    func.attrs
        .iter()
        .any(|(k, v)| k == key && matches!(v, MlirAttr::Bool(true)))
}
