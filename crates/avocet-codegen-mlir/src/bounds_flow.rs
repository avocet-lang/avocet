//! Flow-sensitive must-analyses on MLIR CFGs for executable backends (LLVM Release & WASM):
//!
//! 1. **Sound Bounds-Check Elimination**: tracks proven `(list, index)` pairs and slot-aware
//!    integer range facts (`v >= 0`, `a <= b`, `u < list.len`) derived from runtime-checked
//!    pure contract clauses, conditional branch edges, and overflow-checked non-negative
//!    arithmetic, invalidating affected facts on every slot write or mutating call.
//! 2. **Unique-List `avocet.make_unique` Elision**: eliminates redundant copy-on-write checks
//!    on freshly allocated, unaliased local list slots.
//! 3. **Counted-Loop Empty-List Preallocation**: attaches an `initial_capacity` hint (clamped
//!    to `MAX_AUTO_PREALLOC`) to an empty `avocet.alloc_list` immediately filled by a
//!    single-block counted `while i < n` push loop.

use std::collections::{HashMap, HashSet, VecDeque};

use avocet_mir::ControlFlow;

use crate::control_flow::{block_positions, control_flow};
use crate::dialect::{ArithIntBinOp, CmpIPred, MlirBlock, MlirTerminator, MlirType, MlirValue};
use crate::{MlirAttr, MlirFunc, MlirModule, MlirOp};

/// Upper bound on automatic initial list capacity preallocation (1 Mi elements = 8 MiB of `i64`).
const MAX_AUTO_PREALLOC: i64 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Value<'a> {
    Slot(&'a str),
    Param(&'a str),
    Constant(i64),
}

impl Value<'_> {
    fn is_slot(self) -> bool {
        matches!(self, Self::Slot(_))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClauseArg {
    Param(usize),
    Const(i64),
    LenOfParam(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClausePred {
    pred: CmpIPred,
    lhs: ClauseArg,
    rhs: ClauseArg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FactTerm<'a> {
    Val(Value<'a>),
    Len(Value<'a>),
}

impl<'a> FactTerm<'a> {
    fn mentions(self, target: Value<'a>) -> bool {
        match self {
            Self::Val(v) | Self::Len(v) => v == target,
        }
    }

    fn mentions_slot(self) -> bool {
        match self {
            Self::Val(v) | Self::Len(v) => v.is_slot(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Facts<'a> {
    checked: HashSet<(Value<'a>, Value<'a>)>,
    /// Values proven `>= 0`.
    ge_zero: HashSet<Value<'a>>,
    /// Pairs `(a, b)` proven `a <= b`.
    le: HashSet<(Value<'a>, Value<'a>)>,
    /// Pairs `(u, list)` proven `u < list.len` (signed).
    lt_len: HashSet<(Value<'a>, Value<'a>)>,
}

impl<'a> Facts<'a> {
    fn intersect(&mut self, other: &Self) {
        self.checked.retain(|k| other.checked.contains(k));
        self.ge_zero.retain(|k| other.ge_zero.contains(k));
        self.le.retain(|k| other.le.contains(k));
        self.lt_len.retain(|k| other.lt_len.contains(k));
    }

    fn is_ge_zero(&self, v: Value<'a>) -> bool {
        match v {
            Value::Constant(c) => c >= 0,
            _ => self.ge_zero.contains(&v),
        }
    }

    fn proves_in_bounds(&self, base: Value<'a>, idx: Value<'a>) -> bool {
        if self.checked.contains(&(base, idx)) {
            return true;
        }
        if !self.is_ge_zero(idx) {
            return false;
        }
        if self.lt_len.contains(&(idx, base)) {
            return true;
        }
        // One-hop transitivity: `0 <= idx <= u < base.len`.
        self.le
            .iter()
            .any(|&(a, b)| a == idx && self.lt_len.contains(&(b, base)))
    }

    fn add_predicate(&mut self, pred: CmpIPred, lhs: FactTerm<'a>, rhs: FactTerm<'a>) {
        match (pred, lhs, rhs) {
            // `x >= c` with `c >= 0` -> `x >= 0`.
            (CmpIPred::Sge, FactTerm::Val(v), FactTerm::Val(Value::Constant(c))) if c >= 0 => {
                self.ge_zero.insert(v);
            }
            (CmpIPred::Sgt, FactTerm::Val(v), FactTerm::Val(Value::Constant(c))) if c >= -1 => {
                self.ge_zero.insert(v);
            }
            (CmpIPred::Sle, FactTerm::Val(Value::Constant(c)), FactTerm::Val(v)) if c >= 0 => {
                self.ge_zero.insert(v);
            }
            (CmpIPred::Slt, FactTerm::Val(Value::Constant(c)), FactTerm::Val(v)) if c >= -1 => {
                self.ge_zero.insert(v);
            }
            // `a <= b` or `a < b` (both imply `a <= b`).
            (CmpIPred::Sle | CmpIPred::Slt, FactTerm::Val(a), FactTerm::Val(b)) => {
                self.add_le(a, b);
            }
            (CmpIPred::Sge | CmpIPred::Sgt, FactTerm::Val(a), FactTerm::Val(b)) => {
                self.add_le(b, a);
            }
            (CmpIPred::Eq, FactTerm::Val(a), FactTerm::Val(b)) => {
                self.add_le(a, b);
                self.add_le(b, a);
            }
            // `u < list.len`
            (CmpIPred::Slt, FactTerm::Val(u), FactTerm::Len(list))
            | (CmpIPred::Sgt, FactTerm::Len(list), FactTerm::Val(u)) => {
                self.lt_len.insert((u, list));
            }
            _ => {}
        }
    }

    fn add_le(&mut self, a: Value<'a>, b: Value<'a>) {
        if a == b {
            return;
        }
        self.le.insert((a, b));
        if self.is_ge_zero(a) {
            self.ge_zero.insert(b);
        }
        // Close `a <= b <= c` and `c <= a <= b` so chains stay reachable in one hop.
        let upper: Vec<_> = self
            .le
            .iter()
            .filter_map(|&(x, y)| (x == b && y != a).then_some(y))
            .collect();
        let lower: Vec<_> = self
            .le
            .iter()
            .filter_map(|&(x, y)| (y == a && x != b).then_some(x))
            .collect();
        for c in &upper {
            self.le.insert((a, *c));
        }
        for c in &lower {
            self.le.insert((*c, b));
            for u in &upper {
                if c != u {
                    self.le.insert((*c, *u));
                }
            }
        }
        // Propagate `lt_len`: if `b < list.len`, then `a < list.len`.
        let lists: Vec<_> = self
            .lt_len
            .iter()
            .filter_map(|&(u, list)| (u == b).then_some(list))
            .collect();
        for list in lists {
            self.lt_len.insert((a, list));
            for c in &lower {
                self.lt_len.insert((*c, list));
            }
        }
    }

    fn forget_mutable(&mut self) {
        self.checked.clear();
        self.lt_len.clear();
        self.ge_zero.retain(|v| !v.is_slot());
        self.le.retain(|&(a, b)| !a.is_slot() && !b.is_slot());
    }

    fn overwrite_slot(
        &mut self,
        destination: Value<'a>,
        source: Option<Value<'a>>,
        source_is_ge_zero: bool,
    ) {
        // Snapshot facts about `source` BEFORE invalidating `destination`.
        let checked_copies: Vec<_> = source
            .map(|src| {
                self.checked
                    .iter()
                    .filter(|&&(base, index)| base == src || index == src)
                    .map(|&(base, index)| {
                        (
                            if base == src { destination } else { base },
                            if index == src { destination } else { index },
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let le_upper: Vec<_> = source
            .map(|src| {
                self.le
                    .iter()
                    .filter_map(|&(a, b)| (a == src && b != destination).then_some(b))
                    .collect()
            })
            .unwrap_or_default();
        let le_lower: Vec<_> = source
            .map(|src| {
                self.le
                    .iter()
                    .filter_map(|&(a, b)| (b == src && a != destination).then_some(a))
                    .collect()
            })
            .unwrap_or_default();
        let lt_len_as_idx: Vec<_> = source
            .map(|src| {
                self.lt_len
                    .iter()
                    .filter_map(|&(u, list)| (u == src && list != destination).then_some(list))
                    .collect()
            })
            .unwrap_or_default();
        let lt_len_as_list: Vec<_> = source
            .map(|src| {
                self.lt_len
                    .iter()
                    .filter_map(|&(u, list)| (list == src && u != destination).then_some(u))
                    .collect()
            })
            .unwrap_or_default();

        // Invalidate stale facts referencing `destination`.
        self.checked
            .retain(|&(base, index)| base != destination && index != destination);
        self.ge_zero.remove(&destination);
        self.le
            .retain(|&(a, b)| a != destination && b != destination);
        self.lt_len
            .retain(|&(u, list)| u != destination && list != destination);

        // Apply proven facts to `destination`.
        self.checked.extend(checked_copies);
        if source_is_ge_zero {
            self.ge_zero.insert(destination);
        }
        for u in le_upper {
            self.le.insert((destination, u));
        }
        for l in le_lower {
            self.le.insert((l, destination));
        }
        if let Some(src) = source
            && src != destination
        {
            self.le.insert((destination, src));
            self.le.insert((src, destination));
        }
        for list in lt_len_as_idx {
            self.lt_len.insert((destination, list));
        }
        for u in lt_len_as_list {
            self.lt_len.insert((u, destination));
        }
    }
}

/// Extracts single-block pure comparison summaries for contract clause functions in `module`.
fn collect_pure_clause_preds(module: &MlirModule) -> HashMap<String, ClausePred> {
    let mut out = HashMap::new();
    for func in &module.functions {
        if func.blocks.len() != 1 {
            continue;
        }
        let block = &func.blocks[0];
        let MlirTerminator::Return {
            value: Some((ret_val, MlirType::I1)),
        } = &block.terminator
        else {
            continue;
        };
        let mut arg_map: HashMap<&str, ClauseArg> = func
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| (p.value.0.as_str(), ClauseArg::Param(i)))
            .collect();
        let mut cmp_map: HashMap<&str, ClausePred> = HashMap::new();
        let mut pure = true;
        for op in &block.ops {
            match op {
                MlirOp::ConstInt { result, value, .. } | MlirOp::ConstIndex { result, value } => {
                    arg_map.insert(&result.0, ClauseArg::Const(*value));
                }
                MlirOp::IndexCast { result, value, .. } => {
                    if let Some(&mapped) = arg_map.get(value.0.as_str()) {
                        arg_map.insert(&result.0, mapped);
                    }
                }
                MlirOp::AvocetGeneric {
                    op_name,
                    result: Some((res, _)),
                    operands,
                    ..
                } if op_name == "avocet.len" => {
                    if let Some((base, _)) = operands.first()
                        && let Some(&ClauseArg::Param(idx)) = arg_map.get(base.0.as_str())
                    {
                        arg_map.insert(&res.0, ClauseArg::LenOfParam(idx));
                    }
                }
                MlirOp::CmpI {
                    result,
                    pred,
                    lhs,
                    rhs,
                    ..
                } => {
                    if let (Some(&l), Some(&r)) =
                        (arg_map.get(lhs.0.as_str()), arg_map.get(rhs.0.as_str()))
                    {
                        cmp_map.insert(
                            &result.0,
                            ClausePred {
                                pred: *pred,
                                lhs: l,
                                rhs: r,
                            },
                        );
                    }
                }
                _ => {
                    pure = false;
                    break;
                }
            }
        }
        if pure && let Some(&pred) = cmp_map.get(ret_val.0.as_str()) {
            out.insert(func.name.clone(), pred);
        }
    }
    out
}

/// Returns the positions of checks whose base and index were already checked on every path.
/// `flow` is the control flow of `func`.
pub(crate) fn redundant_checks(func: &MlirFunc, flow: &ControlFlow) -> HashSet<(usize, usize)> {
    redundant_checks_with_clauses(func, flow, &HashMap::new())
}

fn redundant_checks_with_clauses(
    func: &MlirFunc,
    flow: &ControlFlow,
    clauses: &HashMap<String, ClausePred>,
) -> HashSet<(usize, usize)> {
    let slots: HashSet<&str> = func
        .blocks
        .iter()
        .flat_map(|block| &block.ops)
        .filter_map(|op| match op {
            MlirOp::AvocetGeneric {
                op_name,
                result: Some((slot, _)),
                ..
            } if op_name == "avocet.alloca" => Some(slot.0.as_str()),
            _ => None,
        })
        .collect();
    let positions = block_positions(&func.blocks);
    let mut inputs: Vec<Option<Facts<'_>>> = vec![None; func.blocks.len()];
    let mut edge_outputs: Vec<HashMap<usize, Facts<'_>>> = vec![HashMap::new(); func.blocks.len()];
    let mut queue = VecDeque::from([0]);

    while let Some(index) = queue.pop_front() {
        let input = if index == 0 {
            Facts::default()
        } else {
            let mut edges = flow
                .predecessors(index)
                .iter()
                .filter_map(|&pred| edge_outputs[pred].get(&index));
            let Some(first) = edges.next().cloned() else {
                continue;
            };
            edges.fold(first, |mut common, other| {
                common.intersect(other);
                common
            })
        };
        if inputs[index].as_ref() == Some(&input) {
            continue;
        }
        inputs[index] = Some(input.clone());
        let out_edges = transfer_block(func, &slots, &positions, clauses, index, input, |_, _| {});
        if edge_outputs[index] != out_edges {
            let changed_succs: Vec<usize> = out_edges
                .iter()
                .filter_map(|(&succ, facts)| {
                    (edge_outputs[index].get(&succ) != Some(facts)).then_some(succ)
                })
                .collect();
            edge_outputs[index] = out_edges;
            queue.extend(changed_succs);
        }
    }

    let mut redundant = HashSet::new();
    for (index, facts) in inputs.into_iter().enumerate() {
        if let Some(facts) = facts {
            transfer_block(
                func,
                &slots,
                &positions,
                clauses,
                index,
                facts,
                |op, already_proven| {
                    if already_proven {
                        redundant.insert((index, op));
                    }
                },
            );
        }
    }
    redundant
}

#[allow(clippy::too_many_arguments)]
fn transfer_block<'a>(
    func: &'a MlirFunc,
    slots: &HashSet<&'a str>,
    positions: &HashMap<&'a str, usize>,
    clauses: &HashMap<String, ClausePred>,
    block: usize,
    mut facts: Facts<'a>,
    mut check: impl FnMut(usize, bool),
) -> HashMap<usize, Facts<'a>> {
    // A load denotes the current slot value only within this block and until the next write.
    let mut values: HashMap<&str, Value<'a>> = func
        .params
        .iter()
        .map(|param| (param.value.0.as_str(), Value::Param(param.value.0.as_str())))
        .collect();
    let mut ssa_ge_zero: HashSet<&str> = HashSet::new();
    let mut len_of: HashMap<&str, Value<'a>> = HashMap::new();
    let mut cmp_map: HashMap<&str, (CmpIPred, FactTerm<'a>, FactTerm<'a>)> = HashMap::new();
    let mut pending_clause: HashMap<&str, (CmpIPred, FactTerm<'a>, FactTerm<'a>)> = HashMap::new();

    for (index, op) in func.blocks[block].ops.iter().enumerate() {
        match op {
            MlirOp::ConstInt { result, value, .. } | MlirOp::ConstIndex { result, value } => {
                values.insert(&result.0, Value::Constant(*value));
                if *value >= 0 {
                    ssa_ge_zero.insert(&result.0);
                }
            }
            MlirOp::IndexCast { result, value, .. } => {
                if let Some(&v) = values.get(value.0.as_str()) {
                    values.insert(&result.0, v);
                }
                if ssa_ge_zero.contains(value.0.as_str()) {
                    ssa_ge_zero.insert(&result.0);
                }
            }
            MlirOp::ArithIntBin {
                result,
                op: ArithIntBinOp::AddI | ArithIntBinOp::MulI,
                lhs,
                rhs,
                ..
            } => {
                // Checked signed integer add/mul traps on overflow before producing a result,
                // so combining two non-negative operands yields a non-negative result.
                let l_nonneg = ssa_ge_zero.contains(lhs.0.as_str())
                    || values
                        .get(lhs.0.as_str())
                        .is_some_and(|&v| facts.is_ge_zero(v));
                let r_nonneg = ssa_ge_zero.contains(rhs.0.as_str())
                    || values
                        .get(rhs.0.as_str())
                        .is_some_and(|&v| facts.is_ge_zero(v));
                if l_nonneg && r_nonneg {
                    ssa_ge_zero.insert(&result.0);
                }
            }
            MlirOp::CmpI {
                result,
                pred,
                lhs,
                rhs,
                ..
            } => {
                let to_term = |name: &str| {
                    len_of
                        .get(name)
                        .copied()
                        .map(FactTerm::Len)
                        .or_else(|| values.get(name).copied().map(FactTerm::Val))
                };
                if let (Some(lt), Some(rt)) = (to_term(&lhs.0), to_term(&rhs.0)) {
                    cmp_map.insert(&result.0, (*pred, lt, rt));
                }
            }
            MlirOp::FuncCall {
                result,
                callee,
                args,
                ..
            } => {
                if let Some(clause) = clauses.get(callee) {
                    // Pure single-comparison clause: does not mutate slots or list lengths.
                    if let Some((res, _)) = result {
                        let resolve_arg = |arg: ClauseArg| match arg {
                            ClauseArg::Const(c) => Some(FactTerm::Val(Value::Constant(c))),
                            ClauseArg::Param(i) => args
                                .get(i)
                                .and_then(|(v, _)| values.get(v.0.as_str()).copied())
                                .map(FactTerm::Val),
                            ClauseArg::LenOfParam(i) => args
                                .get(i)
                                .and_then(|(v, _)| values.get(v.0.as_str()).copied())
                                .map(FactTerm::Len),
                        };
                        if let (Some(lt), Some(rt)) =
                            (resolve_arg(clause.lhs), resolve_arg(clause.rhs))
                        {
                            pending_clause.insert(&res.0, (clause.pred, lt, rt));
                        }
                    }
                } else {
                    forget_block_mutable(
                        &mut facts,
                        &mut values,
                        &mut len_of,
                        &mut cmp_map,
                        &mut pending_clause,
                    );
                }
            }
            MlirOp::AvocetAssume { cond, .. } | MlirOp::AvocetAssert { cond, .. } => {
                // Both LLVM Release and WASM emit a runtime trap before continuing past
                // `AvocetAssume` / `AvocetAssert`, so the checked predicate holds hereafter.
                if let Some(&(pred, lt, rt)) = pending_clause
                    .get(cond.0.as_str())
                    .or_else(|| cmp_map.get(cond.0.as_str()))
                {
                    facts.add_predicate(pred, lt, rt);
                }
            }
            MlirOp::AvocetBoundsCheck {
                base,
                index: offset,
                // Writes and mutable borrows trap on failure too, so a surviving
                // check proves the pair valid on every reachable successor.
                site: Some(_),
                ..
            } => {
                if let (Some(&base), Some(&offset)) =
                    (values.get(base.0.as_str()), values.get(offset.0.as_str()))
                {
                    let proven = facts.proves_in_bounds(base, offset);
                    check(index, proven);
                    facts.checked.insert((base, offset));
                    facts.ge_zero.insert(offset);
                    facts.lt_len.insert((offset, base));
                }
            }
            MlirOp::AvocetGeneric {
                op_name,
                result,
                operands,
                attrs,
            } => match (op_name.as_str(), result, operands.as_slice()) {
                ("avocet.load", Some((result, _)), [(slot, _)])
                    if slots.contains(slot.0.as_str()) =>
                {
                    let v = Value::Slot(&slot.0);
                    values.insert(&result.0, v);
                    if facts.is_ge_zero(v) {
                        ssa_ge_zero.insert(&result.0);
                    }
                }
                ("avocet.store", None, [(source, _), (slot, _)])
                    if slots.contains(slot.0.as_str()) =>
                {
                    let destination = Value::Slot(&slot.0);
                    let src_val = values.get(source.0.as_str()).copied();
                    let src_nonneg = ssa_ge_zero.contains(source.0.as_str())
                        || src_val.is_some_and(|v| facts.is_ge_zero(v));
                    if src_val != Some(destination) {
                        facts.overwrite_slot(destination, src_val, src_nonneg);
                        values.retain(|_, v| *v != destination);
                        len_of.retain(|_, v| *v != destination);
                        cmp_map.retain(|_, (_, l, r)| {
                            !l.mentions(destination) && !r.mentions(destination)
                        });
                        pending_clause.retain(|_, (_, l, r)| {
                            !l.mentions(destination) && !r.mentions(destination)
                        });
                    }
                }
                ("avocet.len", Some((result, _)), [(base, _)]) => {
                    if let Some(&v) = values.get(base.0.as_str()) {
                        len_of.insert(&result.0, v);
                        ssa_ge_zero.insert(&result.0);
                    }
                }
                ("avocet.make_unique", Some((result, _)), [(source, _)])
                    if attrs.iter().any(|(key, value)| {
                        key == "kind" && matches!(value, MlirAttr::Str(kind) if kind == "list")
                    }) =>
                {
                    if let Some(&value) = values.get(source.0.as_str()) {
                        // A copy of a list has the same length as the original.
                        values.insert(&result.0, value);
                    }
                }
                ("avocet.checked_int", Some((result, _)), [(lhs, _), (rhs, _)]) => {
                    let is_add_or_mul = attrs.iter().any(|(k, v)| {
                        k == "operation"
                            && matches!(v, MlirAttr::Str(op) if op == "add" || op == "mul")
                    });
                    if is_add_or_mul {
                        let l_nonneg = ssa_ge_zero.contains(lhs.0.as_str())
                            || values
                                .get(lhs.0.as_str())
                                .is_some_and(|&v| facts.is_ge_zero(v));
                        let r_nonneg = ssa_ge_zero.contains(rhs.0.as_str())
                            || values
                                .get(rhs.0.as_str())
                                .is_some_and(|&v| facts.is_ge_zero(v));
                        if l_nonneg && r_nonneg {
                            ssa_ge_zero.insert(&result.0);
                        }
                    }
                }
                (
                    "avocet.alloca"
                    | "avocet.index_get"
                    | "avocet.index_set"
                    | "avocet.defer_cleanup"
                    | "avocet.checked_shift"
                    | "avocet.numeric_convert"
                    | "avocet.cast"
                    | "avocet.float_neg"
                    | "avocet.float_abs"
                    | "avocet.float_sqrt"
                    | "avocet.float_minmax"
                    | "avocet.checked_clamp",
                    _,
                    _,
                ) => {}
                _ => forget_block_mutable(
                    &mut facts,
                    &mut values,
                    &mut len_of,
                    &mut cmp_map,
                    &mut pending_clause,
                ),
            },
            MlirOp::AvocetTaskScope { .. }
            | MlirOp::AvocetTaskSpawn { .. }
            | MlirOp::ScfIf { .. }
            | MlirOp::ScfFor { .. }
            | MlirOp::AvocetDropReuse { .. }
            | MlirOp::MemRefStore { .. }
            | MlirOp::MemRefDealloc { .. } => {
                forget_block_mutable(
                    &mut facts,
                    &mut values,
                    &mut len_of,
                    &mut cmp_map,
                    &mut pending_clause,
                );
            }
            _ => {}
        }
    }

    let mut out = HashMap::new();
    match &func.blocks[block].terminator {
        MlirTerminator::Br { target } => {
            if let Some(&succ) = positions.get(target.as_str()) {
                out.insert(succ, facts);
            }
        }
        MlirTerminator::CondBr {
            cond,
            then_target,
            else_target,
        } => {
            let mut then_facts = facts.clone();
            let mut else_facts = facts;
            if let Some(&(pred, lt, rt)) = cmp_map.get(cond.0.as_str()) {
                then_facts.add_predicate(pred, lt, rt);
                else_facts.add_predicate(negate_pred(pred), lt, rt);
            }
            if let Some(&then_idx) = positions.get(then_target.as_str()) {
                out.insert(then_idx, then_facts);
            }
            if let Some(&else_idx) = positions.get(else_target.as_str()) {
                out.entry(else_idx)
                    .and_modify(|existing| existing.intersect(&else_facts))
                    .or_insert(else_facts);
            }
        }
        _ => {}
    }
    out
}

fn forget_block_mutable<'a>(
    facts: &mut Facts<'a>,
    values: &mut HashMap<&str, Value<'a>>,
    len_of: &mut HashMap<&str, Value<'a>>,
    cmp_map: &mut HashMap<&str, (CmpIPred, FactTerm<'a>, FactTerm<'a>)>,
    pending_clause: &mut HashMap<&str, (CmpIPred, FactTerm<'a>, FactTerm<'a>)>,
) {
    facts.forget_mutable();
    values.retain(|_, value| !value.is_slot());
    len_of.clear();
    cmp_map.retain(|_, (_, l, r)| {
        !l.mentions_slot()
            && !r.mentions_slot()
            && !matches!(l, FactTerm::Len(_))
            && !matches!(r, FactTerm::Len(_))
    });
    pending_clause.retain(|_, (_, l, r)| {
        !l.mentions_slot()
            && !r.mentions_slot()
            && !matches!(l, FactTerm::Len(_))
            && !matches!(r, FactTerm::Len(_))
    });
}

fn negate_pred(pred: CmpIPred) -> CmpIPred {
    match pred {
        CmpIPred::Eq => CmpIPred::Ne,
        CmpIPred::Ne => CmpIPred::Eq,
        CmpIPred::Slt => CmpIPred::Sge,
        CmpIPred::Sle => CmpIPred::Sgt,
        CmpIPred::Sgt => CmpIPred::Sle,
        CmpIPred::Sge => CmpIPred::Slt,
    }
}

// ---------------------------------------------------------------------------
// Pass 2: Sound unique-list `avocet.make_unique` elision on MLIR
// ---------------------------------------------------------------------------

/// Eliminates `avocet.make_unique` on list slots proven to hold a freshly allocated,
/// unaliased list on every incoming CFG path.
fn elide_unique_list_cow(
    func: &mut MlirFunc,
    flow: &ControlFlow,
    clauses: &HashMap<String, ClausePred>,
) {
    let slots: HashSet<String> = func
        .blocks
        .iter()
        .flat_map(|block| &block.ops)
        .filter_map(|op| match op {
            MlirOp::AvocetGeneric {
                op_name,
                result: Some((slot, _)),
                ..
            } if op_name == "avocet.alloca" => Some(slot.0.clone()),
            _ => None,
        })
        .collect();
    if slots.is_empty() {
        return;
    }

    let mut inputs: Vec<Option<HashSet<String>>> = vec![None; func.blocks.len()];
    let mut outputs: Vec<Option<HashSet<String>>> = vec![None; func.blocks.len()];
    let mut queue = VecDeque::from([0]);
    while let Some(index) = queue.pop_front() {
        let input = if index == 0 {
            HashSet::new()
        } else {
            let mut edges = flow
                .predecessors(index)
                .iter()
                .filter_map(|&pred| outputs[pred].as_ref());
            let Some(first) = edges.next().cloned() else {
                continue;
            };
            edges.fold(first, |mut common, other| {
                common.retain(|slot| other.contains(slot));
                common
            })
        };
        if inputs[index].as_ref() == Some(&input) {
            continue;
        }
        inputs[index] = Some(input.clone());
        let output = transfer_unique_lists(func, &slots, clauses, index, input, |_, _, _, _| {});
        if outputs[index].as_ref() != Some(&output) {
            outputs[index] = Some(output);
            queue.extend(flow.successors(index));
        }
    }

    let mut rewrites: Vec<(usize, usize, String, String, String)> = Vec::new();
    for (index, state) in inputs.into_iter().enumerate() {
        if let Some(state) = state {
            transfer_unique_lists(
                func,
                &slots,
                clauses,
                index,
                state,
                |op_idx, res_ssa, src_ssa, slot_name| {
                    rewrites.push((index, op_idx, res_ssa, src_ssa, slot_name));
                },
            );
        }
    }

    if rewrites.is_empty() {
        return;
    }

    for (block_idx, op_idx, res_ssa, src_ssa, slot_name) in rewrites.into_iter().rev() {
        // Only eliminate when `res_ssa` is not referenced outside `block_idx`.
        let used_elsewhere = func
            .blocks
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != block_idx)
            .any(|(_, b)| block_mentions_ssa(b, &res_ssa));
        if used_elsewhere {
            continue;
        }
        let block = &mut func.blocks[block_idx];
        // Drop redundant `avocet.store(%res, %slot)` immediately following `make_unique` if
        // it writes the unchanged list pointer right back to the same slot.
        let drop_next_store = block.ops.get(op_idx + 1).is_some_and(|next| {
            matches!(
                next,
                MlirOp::AvocetGeneric {
                    op_name,
                    result: None,
                    operands,
                    ..
                } if op_name == "avocet.store"
                    && matches!(operands.as_slice(), [(v, _), (s, _)] if v.0 == res_ssa && s.0 == slot_name)
            )
        });
        if drop_next_store {
            block.ops.remove(op_idx + 1);
        }
        block.ops.remove(op_idx);
        replace_ssa_in_block(block, &res_ssa, &src_ssa);
    }
}

fn transfer_unique_lists(
    func: &MlirFunc,
    slots: &HashSet<String>,
    clauses: &HashMap<String, ClausePred>,
    block: usize,
    mut unique: HashSet<String>,
    mut on_elidable: impl FnMut(usize, String, String, String),
) -> HashSet<String> {
    let mut fresh_ssa: HashSet<String> = HashSet::new();
    // Maps loaded SSA -> owning unique slot name.
    let mut loaded_from: HashMap<String, String> = HashMap::new();

    for (op_idx, op) in func.blocks[block].ops.iter().enumerate() {
        match op {
            MlirOp::AvocetGeneric {
                op_name,
                result,
                operands,
                attrs,
            } => match (op_name.as_str(), result, operands.as_slice()) {
                ("avocet.alloc_list", Some((res, _)), _) => {
                    // Passing a tracked list as an element of a new list aliases it.
                    for (elem, _) in operands {
                        invalidate_ssa_alias(
                            &elem.0,
                            &mut unique,
                            &mut fresh_ssa,
                            &mut loaded_from,
                        );
                    }
                    fresh_ssa.insert(res.0.clone());
                }
                ("avocet.load", Some((res, _)), [(slot, _)]) if slots.contains(&slot.0) => {
                    if unique.contains(&slot.0) {
                        loaded_from.insert(res.0.clone(), slot.0.clone());
                    }
                }
                ("avocet.store", None, [(src, _), (slot, _)]) if slots.contains(&slot.0) => {
                    if fresh_ssa.remove(&src.0) {
                        unique.insert(slot.0.clone());
                        loaded_from.retain(|_, s| s != &slot.0);
                    } else if loaded_from.get(&src.0).map(String::as_str) == Some(slot.0.as_str()) {
                        // Storing the exact same unique list back to its own slot preserves it.
                    } else {
                        // Storing a loaded list into a DIFFERENT slot aliases both!
                        invalidate_ssa_alias(&src.0, &mut unique, &mut fresh_ssa, &mut loaded_from);
                        unique.remove(&slot.0);
                        loaded_from.retain(|_, s| s != &slot.0);
                    }
                }
                ("avocet.make_unique", Some((res, _)), [(src, _)])
                    if attrs.iter().any(|(k, v)| {
                        k == "kind" && matches!(v, MlirAttr::Str(kind) if kind == "list")
                    }) =>
                {
                    if let Some(slot_name) = loaded_from.get(&src.0).cloned()
                        && unique.contains(&slot_name)
                    {
                        on_elidable(op_idx, res.0.clone(), src.0.clone(), slot_name.clone());
                        loaded_from.insert(res.0.clone(), slot_name);
                    } else {
                        invalidate_ssa_alias(&src.0, &mut unique, &mut fresh_ssa, &mut loaded_from);
                    }
                }
                (
                    "avocet.list_push" | "avocet.list_insert" | "avocet.list_remove"
                    | "avocet.list_pop" | "avocet.list_clear",
                    _,
                    args,
                ) => {
                    // Receiver (`args[0]`) stays unique; any pushed/inserted element is aliased.
                    for (elem, _) in args.iter().skip(1) {
                        invalidate_ssa_alias(
                            &elem.0,
                            &mut unique,
                            &mut fresh_ssa,
                            &mut loaded_from,
                        );
                    }
                }
                (
                    "avocet.alloca"
                    | "avocet.len"
                    | "avocet.index_get"
                    | "avocet.defer_cleanup"
                    | "avocet.checked_int"
                    | "avocet.checked_shift"
                    | "avocet.numeric_convert"
                    | "avocet.cast"
                    | "avocet.float_neg"
                    | "avocet.float_abs"
                    | "avocet.float_sqrt"
                    | "avocet.float_minmax"
                    | "avocet.checked_clamp",
                    _,
                    _,
                ) => {}
                ("avocet.index_set", _, args) => {
                    // Writing a value into a list aliases that value (arg[2]), not the list (arg[0]).
                    if let Some((val, _)) = args.get(2) {
                        invalidate_ssa_alias(&val.0, &mut unique, &mut fresh_ssa, &mut loaded_from);
                    }
                }
                _ => {
                    unique.clear();
                    fresh_ssa.clear();
                    loaded_from.clear();
                }
            },
            MlirOp::ConstInt { .. }
            | MlirOp::ConstIndex { .. }
            | MlirOp::ConstFloat { .. }
            | MlirOp::ConstBool { .. }
            | MlirOp::ArithIntBin { .. }
            | MlirOp::ArithFloatBin { .. }
            | MlirOp::CmpI { .. }
            | MlirOp::CmpF { .. }
            | MlirOp::IndexCast { .. }
            | MlirOp::AvocetBoundsCheck { .. }
            | MlirOp::AvocetAssume { .. }
            | MlirOp::AvocetAssert { .. } => {}
            MlirOp::FuncCall { callee, .. } if clauses.contains_key(callee) => {}
            MlirOp::AvocetDup { value, .. } | MlirOp::AvocetDrop { value, .. } => {
                invalidate_ssa_alias(&value.0, &mut unique, &mut fresh_ssa, &mut loaded_from);
            }
            _ => {
                unique.clear();
                fresh_ssa.clear();
                loaded_from.clear();
            }
        }
    }
    unique
}

fn invalidate_ssa_alias(
    ssa: &str,
    unique: &mut HashSet<String>,
    fresh_ssa: &mut HashSet<String>,
    loaded_from: &mut HashMap<String, String>,
) {
    fresh_ssa.remove(ssa);
    if let Some(slot) = loaded_from.remove(ssa) {
        unique.remove(&slot);
        loaded_from.retain(|_, s| s != &slot);
    }
}

fn block_mentions_ssa(block: &MlirBlock, name: &str) -> bool {
    let mentions_op = block.ops.iter().any(|op| op_mentions_ssa(op, name));
    if mentions_op {
        return true;
    }
    match &block.terminator {
        MlirTerminator::CondBr { cond, .. } => cond.0 == name,
        MlirTerminator::Return {
            value: Some((v, _)),
        } => v.0 == name,
        _ => false,
    }
}

fn op_mentions_ssa(op: &MlirOp, name: &str) -> bool {
    match op {
        MlirOp::AvocetGeneric { operands, .. } => operands.iter().any(|(v, _)| v.0 == name),
        MlirOp::AvocetBoundsCheck { base, index, .. } => base.0 == name || index.0 == name,
        MlirOp::FuncCall { args, .. } => args.iter().any(|(v, _)| v.0 == name),
        MlirOp::AvocetDup { value, .. }
        | MlirOp::AvocetDrop { value, .. }
        | MlirOp::AvocetDropReuse { value, .. }
        | MlirOp::AvocetPromoteAtomic { value, .. } => value.0 == name,
        MlirOp::AvocetAllocAt { token, fields, .. } => {
            token.as_ref().is_some_and(|t| t.0 == name)
                || fields.iter().any(|(_, v, _)| v.0 == name)
        }
        MlirOp::AvocetAssume { cond, .. } | MlirOp::AvocetAssert { cond, .. } => cond.0 == name,
        MlirOp::CmpI { lhs, rhs, .. }
        | MlirOp::CmpF { lhs, rhs, .. }
        | MlirOp::ArithIntBin { lhs, rhs, .. }
        | MlirOp::ArithFloatBin { lhs, rhs, .. } => lhs.0 == name || rhs.0 == name,
        MlirOp::IndexCast { value, .. } => value.0 == name,
        MlirOp::ScfIf {
            cond,
            then_ops,
            else_ops,
        } => {
            cond.0 == name
                || then_ops.iter().any(|o| op_mentions_ssa(o, name))
                || else_ops.iter().any(|o| op_mentions_ssa(o, name))
        }
        MlirOp::ScfFor {
            lower,
            upper,
            step,
            body_ops,
            ..
        } => {
            lower.0 == name
                || upper.0 == name
                || step.0 == name
                || body_ops.iter().any(|o| op_mentions_ssa(o, name))
        }
        _ => false,
    }
}

fn replace_ssa_in_block(block: &mut MlirBlock, from: &str, to: &str) {
    let sub = |v: &mut MlirValue| {
        if v.0 == from {
            v.0 = to.to_string();
        }
    };
    for op in &mut block.ops {
        match op {
            MlirOp::AvocetGeneric { operands, .. } => {
                for (v, _) in operands {
                    sub(v);
                }
            }
            MlirOp::AvocetBoundsCheck { base, index, .. } => {
                sub(base);
                sub(index);
            }
            MlirOp::FuncCall { args, .. } => {
                for (v, _) in args {
                    sub(v);
                }
            }
            MlirOp::AvocetDup { value, .. }
            | MlirOp::AvocetDrop { value, .. }
            | MlirOp::AvocetDropReuse { value, .. }
            | MlirOp::AvocetPromoteAtomic { value, .. } => sub(value),
            MlirOp::AvocetAllocAt { token, fields, .. } => {
                if let Some(t) = token {
                    sub(t);
                }
                for (_, v, _) in fields {
                    sub(v);
                }
            }
            _ => {}
        }
    }
    if let MlirTerminator::Return {
        value: Some((v, _)),
    } = &mut block.terminator
    {
        sub(v);
    }
}

// ---------------------------------------------------------------------------
// Pass 3: Automatic preallocation for counted single-block `push` loops
// ---------------------------------------------------------------------------

/// Annotates an empty `avocet.alloc_list` with `initial_capacity` when it is immediately
/// filled by a single-block counted loop `while i < n { ... xs.push(...); i += 1 }`.
fn annotate_counted_list_prealloc(func: &mut MlirFunc, flow: &ControlFlow) {
    let positions = block_positions(&func.blocks);
    let mut annotations: Vec<(usize, usize, i64)> = Vec::new();

    for (pre_idx, pre_block) in func.blocks.iter().enumerate() {
        let MlirTerminator::Br { target: hdr_label } = &pre_block.terminator else {
            continue;
        };
        let Some(&hdr_idx) = positions.get(hdr_label.as_str()) else {
            continue;
        };
        if hdr_idx == pre_idx || flow.predecessors(hdr_idx).len() != 2 {
            continue;
        }
        let hdr_block = &func.blocks[hdr_idx];
        let MlirTerminator::CondBr {
            cond: hdr_cond,
            then_target: body_label,
            ..
        } = &hdr_block.terminator
        else {
            continue;
        };
        let Some(&body_idx) = positions.get(body_label.as_str()) else {
            continue;
        };
        let body_block = &func.blocks[body_idx];
        // Require a single-block loop whose only backedge returns to `hdr_idx`.
        let MlirTerminator::Br { target: back_label } = &body_block.terminator else {
            continue;
        };
        if back_label != hdr_label || !flow.predecessors(hdr_idx).contains(&body_idx) {
            continue;
        }

        // Collect constants and empty list allocations stored to slots in `pre_block`.
        let mut pre_consts: HashMap<&str, i64> = HashMap::new();
        let mut pre_slot_const: HashMap<&str, i64> = HashMap::new();
        let mut empty_alloc_ssa: HashMap<&str, usize> = HashMap::new();
        let mut empty_list_slots: HashMap<&str, usize> = HashMap::new();

        for (op_idx, op) in pre_block.ops.iter().enumerate() {
            match op {
                MlirOp::ConstInt { result, value, .. } => {
                    pre_consts.insert(&result.0, *value);
                }
                MlirOp::AvocetGeneric {
                    op_name,
                    result: Some((res, _)),
                    operands,
                    attrs,
                } if op_name == "avocet.alloc_list"
                    && operands.is_empty()
                    && !attrs.iter().any(|(k, _)| k == "initial_capacity") =>
                {
                    empty_alloc_ssa.insert(&res.0, op_idx);
                }
                MlirOp::AvocetGeneric {
                    op_name,
                    result: None,
                    operands,
                    ..
                } if op_name == "avocet.store" => {
                    if let [(src, _), (slot, _)] = operands.as_slice() {
                        if let Some(&c) = pre_consts.get(src.0.as_str()) {
                            pre_slot_const.insert(&slot.0, c);
                        } else {
                            pre_slot_const.remove(slot.0.as_str());
                        }
                        if let Some(&alloc_op_idx) = empty_alloc_ssa.get(src.0.as_str()) {
                            empty_list_slots.insert(&slot.0, alloc_op_idx);
                        } else {
                            empty_list_slots.remove(slot.0.as_str());
                        }
                    }
                }
                _ => {}
            }
        }
        if empty_list_slots.is_empty() {
            continue;
        }

        // Inspect header condition: `load(%iv_slot) < const_or_slot_n`.
        let mut hdr_loads: HashMap<&str, &str> = HashMap::new();
        let mut hdr_consts: HashMap<&str, i64> = HashMap::new();
        let mut hdr_cmp: Option<(&str, Option<&str>, i64)> = None;
        for op in &hdr_block.ops {
            match op {
                MlirOp::ConstInt { result, value, .. } => {
                    hdr_consts.insert(&result.0, *value);
                }
                MlirOp::AvocetGeneric {
                    op_name,
                    result: Some((res, _)),
                    operands,
                    ..
                } if op_name == "avocet.load" => {
                    if let [(slot, _)] = operands.as_slice() {
                        hdr_loads.insert(&res.0, &slot.0);
                    }
                }
                MlirOp::CmpI {
                    result,
                    pred: CmpIPred::Slt,
                    lhs,
                    rhs,
                    ..
                } if result.0 == hdr_cond.0 => {
                    let Some(&iv_slot) = hdr_loads.get(lhs.0.as_str()) else {
                        continue;
                    };
                    if pre_slot_const.get(iv_slot) != Some(&0) {
                        continue;
                    }
                    if let Some(&n) = hdr_consts.get(rhs.0.as_str()) {
                        hdr_cmp = Some((iv_slot, None, n));
                    } else if let Some(&bound_slot) = hdr_loads.get(rhs.0.as_str())
                        && let Some(&n) = pre_slot_const.get(bound_slot)
                    {
                        hdr_cmp = Some((iv_slot, Some(bound_slot), n));
                    }
                }
                _ => {}
            }
        }
        let Some((iv_slot, bound_slot, n)) = hdr_cmp else {
            continue;
        };
        if n <= 0 {
            continue;
        }
        let cap = n.min(MAX_AUTO_PREALLOC);

        // Verify `body_block`: `bound_slot` is never written, `iv_slot` increments by `+1`
        // once, and an empty list slot receives an unconditional `avocet.list_push`.
        let mut body_loads: HashMap<&str, &str> = HashMap::new();
        let mut body_consts: HashMap<&str, i64> = HashMap::new();
        let mut iv_plus_one: HashSet<&str> = HashSet::new();
        let mut iv_writes = 0usize;
        let mut iv_step_ok = false;
        let mut bound_mutated = false;
        let mut pushed_slots: HashSet<&str> = HashSet::new();
        let mut overwritten_list_slots: HashSet<&str> = HashSet::new();

        for op in &body_block.ops {
            match op {
                MlirOp::ConstInt { result, value, .. } => {
                    body_consts.insert(&result.0, *value);
                }
                MlirOp::AvocetGeneric {
                    op_name,
                    result: Some((res, _)),
                    operands,
                    ..
                } if op_name == "avocet.load" => {
                    if let [(slot, _)] = operands.as_slice() {
                        body_loads.insert(&res.0, &slot.0);
                    }
                }
                MlirOp::AvocetGeneric {
                    op_name,
                    result: Some((res, _)),
                    operands,
                    ..
                } if op_name == "avocet.make_unique" => {
                    if let [(src, _)] = operands.as_slice()
                        && let Some(&slot) = body_loads.get(src.0.as_str())
                    {
                        body_loads.insert(&res.0, slot);
                    }
                }
                MlirOp::ArithIntBin {
                    result,
                    op: ArithIntBinOp::AddI,
                    lhs,
                    rhs,
                    ..
                } => {
                    let is_iv_plus_1 = (body_loads.get(lhs.0.as_str()) == Some(&iv_slot)
                        && body_consts.get(rhs.0.as_str()) == Some(&1))
                        || (body_loads.get(rhs.0.as_str()) == Some(&iv_slot)
                            && body_consts.get(lhs.0.as_str()) == Some(&1));
                    if is_iv_plus_1 {
                        iv_plus_one.insert(&result.0);
                    }
                }
                MlirOp::AvocetGeneric {
                    op_name,
                    result: Some((result, _)),
                    operands,
                    attrs,
                } if op_name == "avocet.checked_int"
                    && attrs.iter().any(|(k, v)| {
                        k == "operation" && matches!(v, MlirAttr::Str(s) if s == "add")
                    }) =>
                {
                    if let [(lhs, _), (rhs, _)] = operands.as_slice() {
                        let is_iv_plus_1 = (body_loads.get(lhs.0.as_str()) == Some(&iv_slot)
                            && body_consts.get(rhs.0.as_str()) == Some(&1))
                            || (body_loads.get(rhs.0.as_str()) == Some(&iv_slot)
                                && body_consts.get(lhs.0.as_str()) == Some(&1));
                        if is_iv_plus_1 {
                            iv_plus_one.insert(&result.0);
                        }
                    }
                }
                MlirOp::AvocetGeneric {
                    op_name,
                    result: None,
                    operands,
                    ..
                } if op_name == "avocet.store" => {
                    if let [(src, _), (slot, _)] = operands.as_slice() {
                        if Some(slot.0.as_str()) == bound_slot {
                            bound_mutated = true;
                        }
                        if slot.0.as_str() == iv_slot {
                            iv_writes += 1;
                            if iv_plus_one.contains(src.0.as_str()) {
                                iv_step_ok = true;
                            }
                        }
                        if empty_list_slots.contains_key(slot.0.as_str())
                            && body_loads.get(src.0.as_str()) != Some(&slot.0.as_str())
                        {
                            overwritten_list_slots.insert(&slot.0);
                        }
                    }
                }
                MlirOp::AvocetGeneric {
                    op_name, operands, ..
                } if op_name == "avocet.list_push" => {
                    if let Some((recv, _)) = operands.first()
                        && let Some(&slot) = body_loads.get(recv.0.as_str())
                        && empty_list_slots.contains_key(slot)
                    {
                        pushed_slots.insert(slot);
                    }
                }
                _ => {}
            }
        }

        if bound_mutated || iv_writes != 1 || !iv_step_ok {
            continue;
        }
        for slot in pushed_slots {
            if !overwritten_list_slots.contains(slot)
                && let Some(&alloc_op_idx) = empty_list_slots.get(slot)
            {
                annotations.push((pre_idx, alloc_op_idx, cap));
            }
        }
    }

    for (block_idx, op_idx, cap) in annotations {
        if let MlirOp::AvocetGeneric { attrs, .. } = &mut func.blocks[block_idx].ops[op_idx] {
            attrs.push(("initial_capacity".to_string(), MlirAttr::Int(cap)));
        }
    }
}

/// Executable backends use value identity and flow-sensitive facts on every incoming
/// path. A comparison on a variable name alone is stale after reassignment.
pub(crate) fn eliminate_redundant_checks(
    module: &mut crate::MlirModule,
) -> crate::ContractOptStats {
    let clauses = collect_pure_clause_preds(module);
    let mut checks = crate::ContractOptStats::default();
    for func in &mut module.functions {
        if func.blocks.is_empty() {
            continue;
        }
        let flow = control_flow(&func.blocks, &block_positions(&func.blocks));
        let redundant = redundant_checks_with_clauses(func, &flow, &clauses);
        for (block_idx, block) in func.blocks.iter_mut().enumerate() {
            let mut op_idx = 0;
            block.ops.retain(|op| {
                let remove = redundant.contains(&(block_idx, op_idx));
                op_idx += 1;
                if matches!(op, MlirOp::AvocetBoundsCheck { .. }) {
                    checks.total_bounds_checks += 1;
                    checks.eliminated_bounds_checks += usize::from(remove);
                    checks.retained_bounds_checks += usize::from(!remove);
                }
                !remove
            });
        }
        elide_unique_list_cow(func, &flow, &clauses);
        annotate_counted_list_prealloc(func, &flow);
    }
    checks
}
