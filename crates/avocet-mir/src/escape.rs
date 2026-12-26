//! Escape Analysis & Stack Promotion MIR pass (Week 20, RFC-0001 §4.3).
//!
//! Identifies local struct allocations (`StructInit`) and small fixed-size arrays (`ListInit`
//! with `len <= MAX_STACK_LIST_ELEMS`) that never escape their enclosing function frame, promotes
//! them directly to the stack (`StackStructInit` / `StackListInit`), and removes **100% of their
//! heap headers and RC (`dup`/`drop`) operations**.

use std::collections::{HashMap, HashSet};

use avocet_hir::Ty;

use crate::cfg::{MirCfgBody, MirInst, MirOperand, MirPlace, MirRvalue, ParamOwnership};
use crate::mir::MirProgram;
use crate::perceus::needs_rc;
use crate::uniqueness::{StructFields, place_ty, struct_fields};

/// Default maximum number of elements in a literal `[e0, ..., ek]` eligible for stack promotion.
pub const MAX_STACK_LIST_ELEMS: usize = 16;

/// Release-tuned maximum stack-promoted list length (64 × 8 bytes = 512 bytes) for scratch arrays.
pub const RELEASE_MAX_STACK_LIST_ELEMS: usize = 64;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
enum VarKey {
    Local(usize),
    Temp(usize),
}

/// Runs Escape Analysis & Stack Promotion across every function, impl method, and inline test
/// using the default stack-list threshold (`MAX_STACK_LIST_ELEMS`).
pub fn run_escape_analysis_pass(program: &mut MirProgram) {
    run_escape_analysis_pass_with_limit(program, MAX_STACK_LIST_ELEMS);
}

/// Runs Escape Analysis & Stack Promotion with a configurable stack-list element limit.
pub fn run_escape_analysis_pass_with_limit(program: &mut MirProgram, max_stack_list_elems: usize) {
    let mut all_structs = program.structs.clone();
    all_structs.extend(program.imported_structs.iter().cloned());
    let structs = struct_fields(&all_structs);

    let (table, param_escapes) = compute_param_escape_summaries(program, &structs);

    for f in &mut program.functions {
        promote_non_escaping_in_body(
            &mut f.cfg,
            &table,
            &param_escapes,
            &structs,
            max_stack_list_elems,
        );
    }
    for imp in &mut program.impls {
        for m in &mut imp.methods {
            promote_non_escaping_in_body(
                &mut m.cfg,
                &table,
                &param_escapes,
                &structs,
                max_stack_list_elems,
            );
        }
    }
    for t in &mut program.tests {
        promote_non_escaping_in_body(
            &mut t.cfg,
            &table,
            &param_escapes,
            &structs,
            max_stack_list_elems,
        );
    }
}

/// Resolved module-local callable table used by interprocedural parameter escape analysis.
///
/// Entries map to `Some(fn_idx)` only when resolution is unique and order-independent.
/// Any duplicate/ambiguous key maps to `None`, which is conservatively treated as escaping.
struct CalleeTable {
    exact: HashMap<String, Option<usize>>,
    methods: HashMap<(String, String), Option<usize>>,
}

impl CalleeTable {
    fn new() -> Self {
        Self {
            exact: HashMap::new(),
            methods: HashMap::new(),
        }
    }

    fn insert_exact(&mut self, name: String, idx: usize) {
        self.exact
            .entry(name)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(idx));
    }

    fn insert_method(&mut self, recv_ty: String, method_name: String, idx: usize) {
        self.methods
            .entry((recv_ty, method_name))
            .and_modify(|slot| *slot = None)
            .or_insert(Some(idx));
    }
}

/// Resolves a CFG call target to a unique module-local function/method index when possible.
///
/// Short method names (`.method`) are resolved using the receiver operand's concrete type so
/// analysis is completely independent of `impl` declaration order. Unknown or ambiguous callees
/// return `None` and are conservatively treated as escaping all arguments.
fn resolve_callee(
    callee: &str,
    args: &[crate::cfg::MirCfgArg],
    body: &MirCfgBody,
    structs: &StructFields<'_>,
    table: &CalleeTable,
) -> Option<usize> {
    if let Some(method_name) = callee.strip_prefix('.') {
        let recv_place = match args.first().map(|a| &a.operand) {
            Some(MirOperand::Place(place)) => place,
            _ => return None,
        };
        let recv_ty = place_ty(body, structs, recv_place)?;
        return table
            .methods
            .get(&(recv_ty.to_string(), method_name.to_string()))
            .copied()
            .flatten();
    }
    table.exact.get(callee).copied().flatten()
}

/// Computes a conservative interprocedural fixed-point summary `param_escapes[fn_idx][param_idx]`
/// over all functions and methods in `program`.
///
/// - `false` means the parameter is proven not to escape the callee frame (neither returned, nor
///   stored into `mut` parameters / heap containers / closures / tasks, nor passed to any
///   escaping or unknown callee).
/// - `true` means the parameter may escape (or its escape behavior cannot be proven).
/// - Monotonic updates (`false -> true`) over a finite boolean lattice guarantee termination,
///   including for direct and mutual recursion.
fn compute_param_escape_summaries(
    program: &MirProgram,
    structs: &StructFields<'_>,
) -> (CalleeTable, Vec<Vec<bool>>) {
    let mut table = CalleeTable::new();
    let mut bodies: Vec<&MirCfgBody> = Vec::new();

    for f in &program.functions {
        let idx = bodies.len();
        table.insert_exact(f.cfg.name.clone(), idx);
        bodies.push(&f.cfg);
    }
    for imp in &program.impls {
        let recv_ty = imp.target_type.to_string();
        for m in &imp.methods {
            let idx = bodies.len();
            table.insert_exact(m.cfg.name.clone(), idx);
            table.insert_method(recv_ty.clone(), m.sig.name.clone(), idx);
            bodies.push(&m.cfg);
        }
    }

    // Initial state: non-Borrowed (`Owned`/`MutRef`) parameters immediately escape (`true`);
    // `Borrowed` parameters start at `false` and monotonically rise to `true` when any escape
    // path is discovered.
    let mut param_escapes: Vec<Vec<bool>> = bodies
        .iter()
        .map(|body| {
            let has_opaque_capture = body_has_opaque_capture(body);
            body.params
                .iter()
                .map(|p| {
                    p.ownership != ParamOwnership::Borrowed
                        || (has_opaque_capture && needs_rc(&p.ty))
                })
                .collect()
        })
        .collect();

    loop {
        let mut changed = false;
        for (fn_idx, body) in bodies.iter().enumerate() {
            for param_idx in 0..body.params.len() {
                if param_escapes[fn_idx][param_idx] {
                    continue;
                }
                if param_may_escape_in_body(body, param_idx, structs, &table, &param_escapes) {
                    param_escapes[fn_idx][param_idx] = true;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    (table, param_escapes)
}

/// Returns `true` when `body` contains a `Lambda` or `AsyncSpawn` rvalue whose captured bindings
/// are not listed as explicit CFG operands (which happens when `task_outline` has not run, e.g.
/// `avocet check`). In that case any RC binding in the function may be captured and must be
/// treated conservatively as escaping.
fn body_has_opaque_capture(body: &MirCfgBody) -> bool {
    body.blocks.iter().any(|bb| {
        bb.insts.iter().any(|inst| match inst {
            MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } => {
                matches!(rvalue, MirRvalue::Lambda { .. } | MirRvalue::AsyncSpawn(_))
            }
            _ => false,
        })
    })
}

fn operand_carries_taint(
    op: &MirOperand,
    tainted: &HashSet<VarKey>,
    body: &MirCfgBody,
    structs: &StructFields<'_>,
) -> bool {
    let MirOperand::Place(place) = op else {
        return false;
    };
    let Some(root) = root_key(place) else {
        return false;
    };
    if !tainted.contains(&root) {
        return false;
    }
    if exact_key(place).is_some() {
        return true;
    }
    // Reading a scalar field or element (e.g., `p.x` or `xs[0]` for `[i64]`) copies no reference
    // to the object itself. Any RC-managed or unknown-typed projection carries taint.
    place_ty(body, structs, place).is_none_or(|ty| needs_rc(&ty))
}

fn rvalue_carries_taint(
    rvalue: &MirRvalue,
    tainted: &HashSet<VarKey>,
    body: &MirCfgBody,
    structs: &StructFields<'_>,
) -> bool {
    match rvalue {
        MirRvalue::Use(op)
        | MirRvalue::UnwrapTry(op)
        | MirRvalue::PropagateTry(op)
        | MirRvalue::VariantField { operand: op, .. }
        | MirRvalue::IterNext(op) => operand_carries_taint(op, tainted, body, structs),
        MirRvalue::Binary {
            op: avocet_parser::BinaryOp::Coalesce,
            left,
            right,
        } => {
            operand_carries_taint(left, tainted, body, structs)
                || operand_carries_taint(right, tainted, body, structs)
        }
        MirRvalue::StructInit { fields, .. }
        | MirRvalue::StackStructInit { fields, .. }
        | MirRvalue::AllocAt { fields, .. } => fields
            .iter()
            .any(|(_, op)| operand_carries_taint(op, tainted, body, structs)),
        MirRvalue::ListInit(ops) | MirRvalue::StackListInit(ops) | MirRvalue::TupleInit(ops) => ops
            .iter()
            .any(|op| operand_carries_taint(op, tainted, body, structs)),
        MirRvalue::MapInit(entries) => entries.iter().any(|(k, v)| {
            operand_carries_taint(k, tainted, body, structs)
                || operand_carries_taint(v, tainted, body, structs)
        }),
        MirRvalue::StrAppendOwned { left, right } => {
            operand_carries_taint(left, tainted, body, structs)
                || operand_carries_taint(right, tainted, body, structs)
        }
        _ => false,
    }
}

/// Checks whether parameter `param_idx` of `body` may escape under the current `param_escapes`
/// summary table.
fn param_may_escape_in_body(
    body: &MirCfgBody,
    param_idx: usize,
    structs: &StructFields<'_>,
    table: &CalleeTable,
    param_escapes: &[Vec<bool>],
) -> bool {
    let param = &body.params[param_idx];
    if !needs_rc(&param.ty) {
        return false;
    }

    let mut var_types: HashMap<VarKey, Ty> = HashMap::new();
    let mut mut_params: HashSet<VarKey> = HashSet::new();
    for p in &body.params {
        let k = VarKey::Local(p.local.0);
        var_types.insert(k, p.ty.clone());
        if p.is_mut || p.ownership == ParamOwnership::MutRef {
            mut_params.insert(k);
        }
    }
    for l in &body.locals {
        var_types
            .entry(VarKey::Local(l.id.0))
            .or_insert_with(|| l.ty.clone());
    }
    for t in &body.temps {
        var_types.insert(VarKey::Temp(t.id.0), t.ty.clone());
    }

    // 1. Transitive alias/containment taint propagation within `body`.
    let mut tainted: HashSet<VarKey> = HashSet::new();
    tainted.insert(VarKey::Local(param.local.0));

    let mut grew = true;
    while grew {
        grew = false;
        for bb in &body.blocks {
            for inst in &bb.insts {
                match inst {
                    MirInst::Assign { place, rvalue, .. } => {
                        if let Some(dst_key) = exact_key(place) {
                            let carries = match rvalue {
                                MirRvalue::Call { callee, args } => {
                                    // If a known callee does not escape argument `j`, it cannot
                                    // return a reference to `j` (returned references mark `j` as
                                    // escaping). For any other call, the escape check below marks
                                    // the parameter escaping anyway.
                                    let _ = (callee, args);
                                    false
                                }
                                other => rvalue_carries_taint(other, &tainted, body, structs),
                            };
                            if carries
                                && var_types.get(&dst_key).is_none_or(needs_rc)
                                && tainted.insert(dst_key)
                            {
                                grew = true;
                            }
                        } else if matches!(place, MirPlace::Field { .. } | MirPlace::Index { .. })
                            && rvalue_carries_taint(rvalue, &tainted, body, structs)
                            && let Some(root) = root_key(place)
                            && tainted.insert(root)
                        {
                            grew = true;
                        }
                    }
                    MirInst::ListMove { dst, src, .. } => {
                        if root_key(src).is_some_and(|k| tainted.contains(&k))
                            && let Some(dst_root) = root_key(dst)
                            && tainted.insert(dst_root)
                        {
                            grew = true;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // 2. Check all escape sinks for any binding in `tainted`.
    for bb in &body.blocks {
        for inst in &bb.insts {
            match inst {
                MirInst::Assign { place, rvalue, .. } => {
                    // Conservative return escape: any tainted reference reaching ReturnSlot escapes.
                    if matches!(place, MirPlace::ReturnSlot)
                        && rvalue_carries_taint(rvalue, &tainted, body, structs)
                    {
                        return true;
                    }
                    // Storing into a field/index of a `mut` parameter escapes to the caller.
                    if matches!(place, MirPlace::Field { .. } | MirPlace::Index { .. })
                        && root_key(place).is_some_and(|k| mut_params.contains(&k))
                        && rvalue_carries_taint(rvalue, &tainted, body, structs)
                    {
                        return true;
                    }
                    if rvalue_escapes_tainted(rvalue, &tainted, body, structs, table, param_escapes)
                    {
                        return true;
                    }
                }
                MirInst::Eval { rvalue, .. } => {
                    if rvalue_escapes_tainted(rvalue, &tainted, body, structs, table, param_escapes)
                    {
                        return true;
                    }
                }
                MirInst::CompoundAssign { place, operand, .. } => {
                    if root_key(place).is_some_and(|k| mut_params.contains(&k))
                        && operand_carries_taint(operand, &tainted, body, structs)
                    {
                        return true;
                    }
                }
                MirInst::ListMove { dst, src, .. } => {
                    if root_key(src).is_some_and(|k| tainted.contains(&k))
                        && root_key(dst).is_some_and(|k| mut_params.contains(&k))
                    {
                        return true;
                    }
                }
                MirInst::PromoteAtomic { place, .. } | MirInst::FfiPin { place, .. }
                    if root_key(place).is_some_and(|k| tainted.contains(&k)) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        if let crate::cfg::MirTerminator::Return { value: Some(op) } = &bb.terminator
            && operand_carries_taint(op, &tainted, body, structs)
        {
            return true;
        }
    }

    false
}

fn rvalue_escapes_tainted(
    rvalue: &MirRvalue,
    tainted: &HashSet<VarKey>,
    body: &MirCfgBody,
    structs: &StructFields<'_>,
    table: &CalleeTable,
    param_escapes: &[Vec<bool>],
) -> bool {
    match rvalue {
        MirRvalue::DropReuse { place, .. } => root_key(place).is_some_and(|k| tainted.contains(&k)),
        MirRvalue::AllocAt { fields, .. } => fields
            .iter()
            .any(|(_, op)| operand_carries_taint(op, tainted, body, structs)),
        MirRvalue::TupleInit(ops) => ops
            .iter()
            .any(|op| operand_carries_taint(op, tainted, body, structs)),
        MirRvalue::MapInit(entries) => entries.iter().any(|(k, v)| {
            operand_carries_taint(k, tainted, body, structs)
                || operand_carries_taint(v, tainted, body, structs)
        }),
        MirRvalue::Lambda { .. } | MirRvalue::AsyncSpawn(_) => true,
        MirRvalue::Call { callee, args } => {
            let summary = resolve_callee(callee, args, body, structs, table)
                .map(|fn_idx| &param_escapes[fn_idx]);
            for (i, a) in args.iter().enumerate() {
                if !operand_carries_taint(&a.operand, tainted, body, structs) {
                    continue;
                }
                let proven_non_escaping =
                    !a.pass_by_mut && summary.and_then(|s| s.get(i).copied()) == Some(false);
                if !proven_non_escaping {
                    return true;
                }
            }
            // Also check mutating builtin calls whose receiver is embedded in `callee`
            // (e.g., `tainted_list.push(x)`).
            let mut receiver_mutated = HashSet::new();
            mark_mutated_receiver(rvalue, body, structs, &mut receiver_mutated);
            receiver_mutated.iter().any(|k| tainted.contains(k))
        }
        _ => false,
    }
}

fn promote_non_escaping_in_body(
    body: &mut MirCfgBody,
    table: &CalleeTable,
    param_escapes: &[Vec<bool>],
    structs: &StructFields<'_>,
    max_stack_list_elems: usize,
) {
    // If `body` contains a `Lambda` or `AsyncSpawn` without explicit capture operands (e.g.,
    // before `task_outline`), any local RC value could be captured by the closure/task.
    if body_has_opaque_capture(body) {
        return;
    }
    // 1. Collect variable types and mark parameters as non-promotable (caller-owned/borrowed).
    let mut var_types: HashMap<VarKey, Ty> = HashMap::new();
    let mut non_promotable: HashSet<VarKey> = HashSet::new();

    for p in &body.params {
        let k = VarKey::Local(p.local.0);
        var_types.insert(k, p.ty.clone());
        non_promotable.insert(k);
    }
    for l in &body.locals {
        let k = VarKey::Local(l.id.0);
        var_types.entry(k).or_insert_with(|| l.ty.clone());
        if l.is_param || l.borrowed {
            non_promotable.insert(k);
        }
    }
    for t in &body.temps {
        var_types.insert(VarKey::Temp(t.id.0), t.ty.clone());
    }

    // 2. Scan all assignments to discover:
    //    - candidate stack-eligible allocation roots (`StructInit` or small `ListInit`)
    //    - copy/move links (`lhs = rhs`) between local/temp variables
    //    - variables defined by non-promotable sources (calls, AllocAt, large lists, maps, etc.)
    let mut alloc_roots: HashSet<VarKey> = HashSet::new();
    let mut copy_edges: Vec<(VarKey, VarKey)> = Vec::new();
    // `(dst, src)`: `dst` may hold a pointer into `src` without being a copy of it: the result
    // of `a ?? b`, or a heap field read out of `src`. When `dst` escapes, so does `src`.
    let mut alias_edges: Vec<(VarKey, VarKey)> = Vec::new();
    let mut alloc_children: HashMap<VarKey, Vec<MirOperand>> = HashMap::new();

    for bb in &body.blocks {
        for inst in &bb.insts {
            if let MirInst::Assign { place, rvalue, .. } = inst {
                let Some(dst_key) = exact_key(place) else {
                    continue;
                };
                match rvalue {
                    // An enum struct variant (`Shape.Rect { .. }`, typed `Shape`) is a tagged box,
                    // not a record: it stays on the heap.
                    MirRvalue::StructInit { type_name, .. }
                        if var_types
                            .get(&dst_key)
                            .and_then(Ty::named_type_name)
                            .and_then(|enum_name| type_name.strip_prefix(enum_name))
                            .is_some_and(|rest| rest.starts_with('.')) =>
                    {
                        non_promotable.insert(dst_key);
                    }
                    MirRvalue::StructInit { fields, .. } => {
                        alloc_roots.insert(dst_key);
                        let ops: Vec<MirOperand> =
                            fields.iter().map(|(_, op)| op.clone()).collect();
                        alloc_children.entry(dst_key).or_default().extend(ops);
                    }
                    MirRvalue::ListInit(elems) if elems.len() <= max_stack_list_elems => {
                        alloc_roots.insert(dst_key);
                        alloc_children
                            .entry(dst_key)
                            .or_default()
                            .extend(elems.iter().cloned());
                    }
                    MirRvalue::Use(MirOperand::Place(rhs_place)) => {
                        if let Some(src_key) = exact_key(rhs_place) {
                            copy_edges.push((dst_key, src_key));
                        } else {
                            // Loaded from field/index/ReturnSlot -> not a fresh local allocation
                            non_promotable.insert(dst_key);
                            if let Some(src_key) = root_key(rhs_place)
                                && var_types.get(&dst_key).is_some_and(needs_rc)
                            {
                                alias_edges.push((dst_key, src_key));
                            }
                        }
                    }
                    MirRvalue::Binary {
                        op: avocet_parser::BinaryOp::Coalesce,
                        left,
                        right,
                    } => {
                        non_promotable.insert(dst_key);
                        for op in [left, right] {
                            if let MirOperand::Place(p) = op
                                && let Some(src_key) = root_key(p)
                            {
                                alias_edges.push((dst_key, src_key));
                            }
                        }
                    }
                    // A callee whose summary proves parameter `i` non-escaping cannot return a
                    // reference to it; all other calls mark their argument escaped directly.
                    MirRvalue::Call { .. } => {
                        non_promotable.insert(dst_key);
                    }
                    _ => {
                        non_promotable.insert(dst_key);
                    }
                }
            }
        }
    }

    if alloc_roots.is_empty() {
        return;
    }

    // 3. Direct escape seeds: mark variables that escape the function frame or require heap RC.
    let mut escaped: HashSet<VarKey> = non_promotable.clone();
    // Values that really leave the frame or are mutated, as opposed to merely not being fresh
    // allocations; through `alias_edges` they take what they point into along.
    let mut leaving: HashSet<VarKey> = HashSet::new();
    for bb in &body.blocks {
        for inst in &bb.insts {
            match inst {
                MirInst::Assign { place, rvalue, .. } => {
                    // Returned values and values stored into a field or element.
                    if matches!(
                        place,
                        MirPlace::ReturnSlot | MirPlace::Field { .. } | MirPlace::Index { .. }
                    ) {
                        mark_rvalue_vars(rvalue, &mut leaving);
                    }
                    check_rvalue_leaves(rvalue, table, param_escapes, body, structs, &mut leaving);
                    mark_mutated_receiver(rvalue, body, structs, &mut leaving);
                }
                MirInst::Eval { rvalue, .. } => {
                    check_rvalue_leaves(rvalue, table, param_escapes, body, structs, &mut leaving);
                    mark_mutated_receiver(rvalue, body, structs, &mut leaving);
                }
                _ => {}
            }
        }
        if let crate::cfg::MirTerminator::Return { value: Some(op) } = &bb.terminator {
            mark_operand_var(op, &mut leaving);
        }
    }
    let mut grew = true;
    while grew {
        grew = false;
        for &(dst, src) in &copy_edges {
            if leaving.contains(&dst) && leaving.insert(src) {
                grew = true;
            }
            if leaving.contains(&src) && leaving.insert(dst) {
                grew = true;
            }
        }
        for &(dst, src) in &alias_edges {
            if leaving.contains(&dst) && leaving.insert(src) {
                grew = true;
            }
        }
    }
    escaped.extend(
        alias_edges
            .iter()
            .map(|&(_, src)| src)
            .filter(|k| leaving.contains(k)),
    );

    for bb in &body.blocks {
        for inst in &bb.insts {
            // Nested copy-on-write can replace a child, which the container must own.
            if let MirInst::Assign { place, .. } | MirInst::CompoundAssign { place, .. } = inst
                && let MirPlace::Field { base, .. } | MirPlace::Index { base, .. } = place
                && matches!(
                    base.as_ref(),
                    MirPlace::Field { .. } | MirPlace::Index { .. }
                )
                && let Some(k) = root_key(base)
            {
                escaped.insert(k);
            }
            match inst {
                MirInst::Assign { place, rvalue, .. } => {
                    // Return slot assignment -> escapes!
                    if matches!(place, MirPlace::ReturnSlot) {
                        mark_rvalue_vars(rvalue, &mut escaped);
                        continue;
                    }
                    // Storing into a field/index of an already-escaped base (e.g. `self.f = v`)
                    if matches!(place, MirPlace::Field { .. } | MirPlace::Index { .. })
                        && let Some(base_k) = root_key(place)
                        && escaped.contains(&base_k)
                    {
                        mark_rvalue_vars(rvalue, &mut escaped);
                    }
                    // Check rvalue escapes (calls, owning constructors, FBIP drop_reuse, maps/tuples)
                    check_rvalue_escapes(rvalue, table, param_escapes, body, structs, &mut escaped);
                    mark_mutated_receiver(rvalue, body, structs, &mut escaped);
                }
                MirInst::Eval { rvalue, .. } => {
                    check_rvalue_escapes(rvalue, table, param_escapes, body, structs, &mut escaped);
                    mark_mutated_receiver(rvalue, body, structs, &mut escaped);
                }
                // Objects crossing a `task.scope` / `s.spawn` thread boundary MUST stay on the
                // heap with their 8-byte Perceus `ObjHeader` so `00 -> 01` atomic RC promotion
                // is sound. Likewise, FFI-pinned buffers need a real header for `flags.pinned`
                // and are observed by foreign code (RFC-0004 rule 1).
                MirInst::PromoteAtomic { place, .. } | MirInst::FfiPin { place, .. } => {
                    if let Some(k) = root_key(place) {
                        escaped.insert(k);
                    }
                }
                _ => {}
            }
        }
        if let crate::cfg::MirTerminator::Return { value: Some(op) } = &bb.terminator {
            mark_operand_var(op, &mut escaped);
        }
    }

    keep_updated_shared_values_on_heap(
        body,
        structs,
        &var_types,
        &copy_edges,
        &alias_edges,
        &alloc_children,
        &mut escaped,
    );

    keep_values_outliving_their_slot_on_heap(
        body,
        &alloc_roots,
        &copy_edges,
        &alias_edges,
        &alloc_children,
        &mut escaped,
    );

    // 4. Fixed-point propagation:
    //    (a) Copy/alias edges (`a = b`): if either escapes, both escape.
    //    (b) Stored into an escaped/non-promotable aggregate (`StructInit`/`ListInit`): stored value escapes.
    //    (c) Child heap-ownership safety: a stack-promoted allocation can only drop its RC header
    //        safely when every stored field/element is either scalar, constant/none, or itself
    //        stack-promoted (guarantees 0 leaked heap children!).
    let mut changed = true;
    while changed {
        changed = false;

        // (a) Undirected copy propagation
        for &(dst, src) in &copy_edges {
            if escaped.contains(&dst) && escaped.insert(src) {
                changed = true;
            }
            if escaped.contains(&src) && escaped.insert(dst) {
                changed = true;
            }
        }

        // (b) Storing into an escaped struct/list/field causes stored operands to escape
        for bb in &body.blocks {
            for inst in &bb.insts {
                if let MirInst::Assign { place, rvalue, .. } = inst {
                    let dst_escaped = match place {
                        MirPlace::ReturnSlot => true,
                        other => root_key(other).is_some_and(|k| escaped.contains(&k)),
                    };
                    if dst_escaped {
                        match rvalue {
                            MirRvalue::StructInit { fields, .. } => {
                                for (_, op) in fields {
                                    if mark_operand_var(op, &mut escaped) {
                                        changed = true;
                                    }
                                }
                            }
                            MirRvalue::ListInit(ops)
                            | MirRvalue::TupleInit(ops)
                            | MirRvalue::StackListInit(ops) => {
                                for op in ops {
                                    if mark_operand_var(op, &mut escaped) {
                                        changed = true;
                                    }
                                }
                            }
                            MirRvalue::MapInit(entries) => {
                                for (k, v) in entries {
                                    if mark_operand_var(k, &mut escaped) {
                                        changed = true;
                                    }
                                    if mark_operand_var(v, &mut escaped) {
                                        changed = true;
                                    }
                                }
                            }
                            MirRvalue::Use(op)
                            | MirRvalue::UnwrapTry(op)
                            | MirRvalue::PropagateTry(op)
                                if matches!(
                                    place,
                                    MirPlace::Field { .. } | MirPlace::Index { .. }
                                ) && mark_operand_var(op, &mut escaped) =>
                            {
                                changed = true;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        // (c) Child heap-ownership safety for candidate stack allocations
        for (&root_k, children) in &alloc_children {
            if escaped.contains(&root_k) {
                continue;
            }
            let all_children_safe = children
                .iter()
                .all(|op| operand_is_stack_safe(op, &var_types, &escaped));
            if !all_children_safe && escaped.insert(root_k) {
                changed = true;
            }
        }
    }

    // 5. Collect the final set of stack-promoted variables (reachable from surviving alloc_roots
    //    via copy edges and NOT in `escaped`).
    let mut promoted: HashSet<VarKey> = alloc_roots
        .into_iter()
        .filter(|k| !escaped.contains(k))
        .collect();

    let mut grow = true;
    while grow {
        grow = false;
        for &(dst, src) in &copy_edges {
            if promoted.contains(&src) && !escaped.contains(&dst) && promoted.insert(dst) {
                grow = true;
            }
            if promoted.contains(&dst) && !escaped.contains(&src) && promoted.insert(src) {
                grow = true;
            }
        }
    }

    if promoted.is_empty() {
        return;
    }

    // 6. Mark `stack_promoted = true` on locals/temps, rewrite allocations to `Stack*Init`,
    //    and strip 100% of `dup`/`drop` instructions for promoted variables!
    for l in &mut body.locals {
        if promoted.contains(&VarKey::Local(l.id.0)) {
            l.stack_promoted = true;
        }
    }
    for t in &mut body.temps {
        if promoted.contains(&VarKey::Temp(t.id.0)) {
            t.stack_promoted = true;
        }
    }

    for bb in &mut body.blocks {
        let mut new_insts = Vec::with_capacity(bb.insts.len());
        for inst in std::mem::take(&mut bb.insts) {
            match inst {
                MirInst::Dup { ref place, .. } | MirInst::Drop { ref place, .. } => {
                    if root_key(place).is_some_and(|k| promoted.contains(&k)) {
                        // Stack-promoted: 0 heap header, 0 RC operations!
                        continue;
                    }
                    new_insts.push(inst);
                }
                MirInst::Assign {
                    place,
                    rvalue,
                    span,
                } => {
                    let is_promoted_dst = exact_key(&place).is_some_and(|k| promoted.contains(&k));
                    let new_rvalue = if is_promoted_dst {
                        match rvalue {
                            MirRvalue::StructInit {
                                struct_id,
                                type_name,
                                fields,
                            } => MirRvalue::StackStructInit {
                                struct_id,
                                type_name,
                                fields,
                            },
                            MirRvalue::ListInit(elems) => MirRvalue::StackListInit(elems),
                            other => other,
                        }
                    } else {
                        rvalue
                    };
                    new_insts.push(MirInst::Assign {
                        place,
                        rvalue: new_rvalue,
                        span,
                    });
                }
                other => new_insts.push(other),
            }
        }
        bb.insts = new_insts;
    }
}

/// MVS on the stack. A stack object counts no references, so code generation cannot tell when
/// an in-place update (`a.x = 1`, `xs[i] = v`) writes into an object that another binding also
/// sees; it leaves stack bindings out of copy-on-write (`uniqueness.rs`). So a value that is
/// both updated in place and shared stays on the heap, where its reference count decides:
///
/// - *updated*: the root of a field or element assignment, or an object stored in an updated
///   object (an update of `o.inner.x` writes into what `o.inner` holds);
/// - *shared*: copied out of a named binding (`b = a`), stored into another object while a named
///   binding (or a field of one) still holds it, or read out of by a binding that may point into
///   it (`s = a.inner`).
///
/// Values that are updated but never shared, the common case, stay on the stack.
#[allow(clippy::too_many_arguments)]
fn keep_updated_shared_values_on_heap(
    body: &MirCfgBody,
    structs: &StructFields<'_>,
    var_types: &HashMap<VarKey, Ty>,
    copy_edges: &[(VarKey, VarKey)],
    alias_edges: &[(VarKey, VarKey)],
    alloc_children: &HashMap<VarKey, Vec<MirOperand>>,
    escaped: &mut HashSet<VarKey>,
) {
    // Bindings joined by copies hold the same object: one group each.
    let mut parent: HashMap<VarKey, VarKey> = HashMap::new();
    fn find(parent: &mut HashMap<VarKey, VarKey>, k: VarKey) -> VarKey {
        let p = *parent.get(&k).unwrap_or(&k);
        if p == k {
            return k;
        }
        let root = find(parent, p);
        parent.insert(k, root);
        root
    }
    for &(dst, src) in copy_edges {
        let (a, b) = (find(&mut parent, dst), find(&mut parent, src));
        if a != b {
            parent.insert(a, b);
        }
    }
    let shareable = |ty: &Ty| needs_rc(ty) && *ty != Ty::Str;

    let mut updated: HashSet<VarKey> = HashSet::new();
    let mut shared: HashSet<VarKey> = HashSet::new();
    // Groups whose objects take a heap value in place: a stack object releases no field or
    // element, so it would keep that value alive forever.
    let mut takes_heap: HashSet<VarKey> = HashSet::new();
    // `(group, operand)`: the operand is stored into an object of the group.
    let mut children: Vec<(VarKey, MirOperand)> = Vec::new();
    for (&root, ops) in alloc_children {
        let group = find(&mut parent, root);
        children.extend(ops.iter().map(|op| (group, op.clone())));
    }
    for bb in &body.blocks {
        for inst in &bb.insts {
            let (place, stored) = match inst {
                MirInst::Assign { place, rvalue, .. } => (
                    place,
                    match rvalue {
                        MirRvalue::Use(op) => Some(op),
                        _ => None,
                    },
                ),
                MirInst::CompoundAssign { place, .. } => (place, None),
                MirInst::ListMove { dst, .. } => (dst, None),
                _ => continue,
            };
            if !matches!(place, MirPlace::Field { .. } | MirPlace::Index { .. }) {
                continue;
            }
            let Some(root) = root_key(place) else {
                continue;
            };
            let group = find(&mut parent, root);
            updated.insert(group);
            if let Some(op) = stored {
                if place_ty(body, structs, place).is_none_or(|ty| needs_rc(&ty)) {
                    takes_heap.insert(group);
                }
                children.push((group, op.clone()));
            }
        }
    }
    // A copy out of a named binding shares its object, unless the copy is a temporary that
    // only reads through it (`for x in xs` copies `xs` into a temporary it indexes) and is dead
    // wherever the object is updated.
    let readers = read_only_copies(body, copy_edges);
    let live_readers = live_at_updates(body, &readers);
    for &(dst, src) in copy_edges {
        if matches!(src, VarKey::Local(_))
            && (!readers.contains(&dst) || live_readers.contains(&dst))
        {
            shared.insert(find(&mut parent, src));
        }
    }
    for &(dst, src) in alias_edges {
        if var_types.get(&dst).is_some_and(shareable) {
            shared.insert(find(&mut parent, src));
        }
    }
    for (group, op) in &children {
        let MirOperand::Place(p) = op else {
            continue;
        };
        match exact_key(p) {
            Some(k @ VarKey::Local(_)) => {
                shared.insert(find(&mut parent, k));
            }
            Some(VarKey::Temp(_)) => {}
            None => {
                if let Some(root) = root_key(p)
                    && place_ty(body, structs, p).is_none_or(|ty| shareable(&ty))
                {
                    shared.insert(find(&mut parent, root));
                    shared.insert(*group);
                }
            }
        }
    }
    let mut grew = true;
    while grew {
        grew = false;
        for (group, op) in &children {
            if updated.contains(group)
                && let MirOperand::Place(p) = op
                && let Some(k) = exact_key(p)
            {
                let child = find(&mut parent, k);
                grew |= updated.insert(child);
            }
        }
    }
    let keys: Vec<VarKey> = var_types.keys().copied().collect();
    for k in keys {
        let group = find(&mut parent, k);
        if updated.contains(&group) && shared.contains(&group) || takes_heap.contains(&group) {
            escaped.insert(k);
        }
    }
}

/// Temporaries copied out of a named binding (`_t = xs`) whose every use reads through them: an
/// element, a field or the length, or their release. None of them gives the object to another
/// holder.
fn read_only_copies(body: &MirCfgBody, copy_edges: &[(VarKey, VarKey)]) -> HashSet<VarKey> {
    let mut candidates: HashSet<VarKey> = copy_edges
        .iter()
        .filter(|(dst, src)| matches!(dst, VarKey::Temp(_)) && matches!(src, VarKey::Local(_)))
        .map(|&(dst, _)| dst)
        .collect();
    // A whole use: the temporary itself as an operand, or named as a method receiver.
    let whole_use = |op: &MirOperand, candidates: &mut HashSet<VarKey>| {
        if let MirOperand::Place(p) = op
            && let Some(k) = exact_key(p)
        {
            candidates.remove(&k);
        }
    };
    let receiver_named = |callee: &str, candidates: &mut HashSet<VarKey>| {
        candidates.retain(|k| match k {
            VarKey::Temp(t) => !callee.starts_with(&format!("_t{t}.")),
            VarKey::Local(_) => true,
        });
    };
    for bb in &body.blocks {
        for inst in &bb.insts {
            let rvalue = match inst {
                MirInst::Assign { place, rvalue, .. } => {
                    // The defining copy itself is not a use.
                    if exact_key(place).is_some_and(|k| candidates.contains(&k))
                        && matches!(rvalue, MirRvalue::Use(MirOperand::Place(src)) if exact_key(src).is_some())
                    {
                        continue;
                    }
                    rvalue
                }
                MirInst::Eval { rvalue, .. } => rvalue,
                MirInst::CompoundAssign { operand, .. } => {
                    whole_use(operand, &mut candidates);
                    continue;
                }
                MirInst::ListMove { dst, src, .. } => {
                    if let Some(k) = root_key(dst) {
                        candidates.remove(&k);
                    }
                    if let Some(k) = root_key(src) {
                        candidates.remove(&k);
                    }
                    continue;
                }
                MirInst::ContractCheck {
                    operand: Some(op), ..
                } => {
                    whole_use(op, &mut candidates);
                    continue;
                }
                MirInst::PromoteAtomic { place, .. }
                | MirInst::FfiPin { place, .. }
                | MirInst::FfiUnpin { place, .. } => {
                    if let Some(k) = root_key(place) {
                        candidates.remove(&k);
                    }
                    continue;
                }
                _ => continue,
            };
            let mut ops: Vec<&MirOperand> = Vec::new();
            match rvalue {
                MirRvalue::Use(op)
                | MirRvalue::Unary { operand: op, .. }
                | MirRvalue::NumericConvert { operand: op, .. }
                | MirRvalue::FloatUnary { operand: op, .. }
                | MirRvalue::UnwrapTry(op)
                | MirRvalue::PropagateTry(op)
                | MirRvalue::IterNext(op)
                | MirRvalue::VariantTag(op)
                | MirRvalue::VariantField { operand: op, .. } => ops.push(op),
                MirRvalue::Binary { left, right, .. }
                | MirRvalue::FloatMinMax { left, right, .. }
                | MirRvalue::Shift { left, right, .. }
                | MirRvalue::StrAppendOwned { left, right } => ops.extend([left, right]),
                MirRvalue::StructInit { fields, .. }
                | MirRvalue::StackStructInit { fields, .. }
                | MirRvalue::AllocAt { fields, .. } => ops.extend(fields.iter().map(|(_, op)| op)),
                MirRvalue::ListInit(items)
                | MirRvalue::StackListInit(items)
                | MirRvalue::TupleInit(items)
                | MirRvalue::StringInterp { parts: items, .. } => ops.extend(items),
                MirRvalue::MapInit(entries) => {
                    ops.extend(entries.iter().flat_map(|(k, v)| [k, v]));
                }
                MirRvalue::Call { callee, args } => {
                    receiver_named(callee, &mut candidates);
                    ops.extend(args.iter().map(|a| &a.operand));
                }
                MirRvalue::DropReuse { place, .. } => {
                    if let Some(k) = root_key(place) {
                        candidates.remove(&k);
                    }
                }
                MirRvalue::Lambda { .. } | MirRvalue::OldSnapshot(_) | MirRvalue::AsyncSpawn(_) => {
                }
            }
            for op in ops {
                whole_use(op, &mut candidates);
            }
        }
        match &bb.terminator {
            crate::cfg::MirTerminator::SwitchBool { cond: op, .. }
            | crate::cfg::MirTerminator::SwitchTry { scrutinee: op, .. }
            | crate::cfg::MirTerminator::SwitchReuse { token: op, .. }
            | crate::cfg::MirTerminator::SwitchMatch { scrutinee: op, .. }
            | crate::cfg::MirTerminator::Return { value: Some(op) } => {
                whole_use(op, &mut candidates)
            }
            _ => {}
        }
    }
    candidates
}

/// The temporaries of `tracked` that are live right after some in-place update (a field or
/// element assignment): a later instruction still reads the object through them.
fn live_at_updates(body: &MirCfgBody, tracked: &HashSet<VarKey>) -> HashSet<VarKey> {
    if tracked.is_empty() {
        return HashSet::new();
    }
    // Every tracked temporary an instruction or terminator names.
    let uses = |inst: &MirInst| -> Vec<VarKey> {
        let mut out = HashSet::new();
        match inst {
            MirInst::Assign { place, rvalue, .. } => {
                if !matches!(place, MirPlace::Local { .. } | MirPlace::Temp(_))
                    && let Some(k) = root_key(place)
                {
                    out.insert(k);
                }
                mark_rvalue_vars(rvalue, &mut out);
            }
            MirInst::Eval { rvalue, .. } => mark_rvalue_vars(rvalue, &mut out),
            MirInst::CompoundAssign { place, operand, .. } => {
                out.extend(root_key(place));
                mark_operand_var(operand, &mut out);
            }
            MirInst::ListMove {
                dst,
                dst_index,
                src,
                src_index,
                ..
            } => {
                out.extend(root_key(dst));
                out.extend(root_key(src));
                mark_operand_var(dst_index, &mut out);
                mark_operand_var(src_index, &mut out);
            }
            MirInst::Dup { place, .. }
            | MirInst::Drop { place, .. }
            | MirInst::MakeUnique { place, .. }
            | MirInst::PromoteAtomic { place, .. }
            | MirInst::FfiPin { place, .. }
            | MirInst::FfiUnpin { place, .. } => out.extend(root_key(place)),
            MirInst::ContractCheck {
                operand: Some(op), ..
            } => {
                mark_operand_var(op, &mut out);
            }
            _ => {}
        }
        out.into_iter().filter(|k| tracked.contains(k)).collect()
    };
    let def = |inst: &MirInst| match inst {
        MirInst::Assign { place, .. } => exact_key(place).filter(|k| tracked.contains(k)),
        _ => None,
    };
    let term_uses = |term: &crate::cfg::MirTerminator| -> Vec<VarKey> {
        let mut out = HashSet::new();
        match term {
            crate::cfg::MirTerminator::SwitchBool { cond: op, .. }
            | crate::cfg::MirTerminator::SwitchTry { scrutinee: op, .. }
            | crate::cfg::MirTerminator::SwitchReuse { token: op, .. }
            | crate::cfg::MirTerminator::SwitchMatch { scrutinee: op, .. }
            | crate::cfg::MirTerminator::Return { value: Some(op) } => {
                mark_operand_var(op, &mut out);
            }
            _ => {}
        }
        out.into_iter().filter(|k| tracked.contains(k)).collect()
    };
    let n = body.blocks.len();
    let mut live_in: Vec<HashSet<VarKey>> = vec![HashSet::new(); n];
    let mut changed = true;
    while changed {
        changed = false;
        for idx in (0..n).rev() {
            let bb = &body.blocks[idx];
            let mut live: HashSet<VarKey> = bb
                .terminator
                .successors()
                .iter()
                .filter(|s| s.0 < n)
                .flat_map(|s| live_in[s.0].iter().copied())
                .collect();
            live.extend(term_uses(&bb.terminator));
            for inst in bb.insts.iter().rev() {
                if let Some(k) = def(inst) {
                    live.remove(&k);
                }
                live.extend(uses(inst));
            }
            if live != live_in[idx] {
                live_in[idx] = live;
                changed = true;
            }
        }
    }
    let mut out = HashSet::new();
    for bb in &body.blocks {
        let mut live: HashSet<VarKey> = bb
            .terminator
            .successors()
            .iter()
            .filter(|s| s.0 < n)
            .flat_map(|s| live_in[s.0].iter().copied())
            .collect();
        live.extend(term_uses(&bb.terminator));
        for inst in bb.insts.iter().rev() {
            let updates = matches!(
                inst,
                MirInst::Assign {
                    place: MirPlace::Field { .. } | MirPlace::Index { .. },
                    ..
                } | MirInst::CompoundAssign {
                    place: MirPlace::Field { .. } | MirPlace::Index { .. },
                    ..
                }
            );
            if updates {
                out.extend(live.iter().copied());
            }
            if let Some(k) = def(inst) {
                live.remove(&k);
            }
            live.extend(uses(inst));
        }
    }
    out
}

/// Marks the binding whose list or pool a builtin method changes, directly (`xs.push(v)`) or
/// through a field or element (`b.items.push(v)`). It stays on the heap: code generation makes
/// the receiver unique first, and a stack object never is, so the update would replace it with
/// a heap copy that no stack object releases.
///
/// CFG MIR spells the receiver in the callee (`b.items.push`, without an argument for it) or
/// passes it first (`.push`).
fn mark_mutated_receiver(
    rvalue: &MirRvalue,
    body: &MirCfgBody,
    structs: &StructFields<'_>,
    escaped: &mut HashSet<VarKey>,
) {
    let MirRvalue::Call { callee, args } = rvalue else {
        return;
    };
    let Some((receiver, method)) = callee.rsplit_once('.') else {
        return;
    };
    if !crate::mir::MUTATING_METHODS.contains(&method) {
        return;
    }
    if receiver.is_empty() {
        if let Some(MirOperand::Place(place)) = args.first().map(|arg| &arg.operand)
            && matches!(place_ty(body, structs, place), Some(Ty::List(_)))
        {
            escaped.extend(root_key(place));
        }
        return;
    }
    mark_spelled_receiver(receiver, body, escaped);
}

/// Marks the root binding of a receiver that CFG MIR spells in the callee (`b.items`).
fn mark_spelled_receiver(receiver: &str, body: &MirCfgBody, out: &mut HashSet<VarKey>) {
    let root = receiver.split(['.', '[']).next().unwrap_or(receiver);
    for l in body.locals.iter().filter(|l| l.name == root) {
        out.insert(VarKey::Local(l.id.0));
    }
    for t in &body.temps {
        if MirPlace::Temp(t.id).to_string() == root {
            out.insert(VarKey::Temp(t.id.0));
        }
    }
}

/// Stack slot lifetime invariant (DESIGN-MEM-005):
/// A `StackStructInit` / `StackListInit` lowers to a single fixed stack slot per allocation site.
/// If that allocation site lies on a CFG cycle (loop) and any reference to the object (through
/// copies, field/element aliases, or parent aggregates) is still live immediately before the
/// allocation executes again, the next iteration would overwrite the live object in place.
/// Any such allocation stays on the heap. Every backend relies on this check and reuses the slot
/// without checking again, whichever blocks of the iteration read the value.
///
/// An async body is lowered to a poll function that returns at each suspension point. The
/// coroutine frame keeps the bindings, but not the stack slots they point to, so an object that is
/// still referenced after a suspension point stays on the heap as well.
fn keep_values_outliving_their_slot_on_heap(
    body: &MirCfgBody,
    alloc_roots: &HashSet<VarKey>,
    copy_edges: &[(VarKey, VarKey)],
    alias_edges: &[(VarKey, VarKey)],
    alloc_children: &HashMap<VarKey, Vec<MirOperand>>,
    escaped: &mut HashSet<VarKey>,
) {
    let n = body.blocks.len();
    if n == 0 || alloc_roots.is_empty() {
        return;
    }

    // 1. Identify blocks that can reach themselves via >= 1 CFG edges (i.e. inside a loop/cycle).
    let mut in_cycle = vec![false; n];
    for start in 0..n {
        let mut visited = vec![false; n];
        let mut stack: Vec<usize> = body.blocks[start]
            .terminator
            .successors()
            .into_iter()
            .filter_map(|s| (s.0 < n).then_some(s.0))
            .collect();
        while let Some(cur) = stack.pop() {
            if cur == start {
                in_cycle[start] = true;
                break;
            }
            if visited[cur] {
                continue;
            }
            visited[cur] = true;
            for succ in body.blocks[cur].terminator.successors() {
                if succ.0 < n && !visited[succ.0] {
                    stack.push(succ.0);
                }
            }
        }
    }

    // Collect candidate allocation sites: inside cyclic blocks, or anywhere in a body that
    // suspends.
    let suspends = body
        .blocks
        .iter()
        .any(|bb| bb.insts.iter().any(is_suspension_point));
    let mut allocs: Vec<(usize, usize, VarKey)> = Vec::new();
    for (bb_idx, bb) in body.blocks.iter().enumerate() {
        if !in_cycle[bb_idx] && !suspends {
            continue;
        }
        for (inst_idx, inst) in bb.insts.iter().enumerate() {
            if let MirInst::Assign { place, rvalue, .. } = inst
                && matches!(
                    rvalue,
                    MirRvalue::StructInit { .. } | MirRvalue::ListInit(_)
                )
                && let Some(dst_key) = exact_key(place)
                && alloc_roots.contains(&dst_key)
                && !escaped.contains(&dst_key)
            {
                allocs.push((bb_idx, inst_idx, dst_key));
            }
        }
    }
    if allocs.is_empty() {
        return;
    }

    // 2. Standard backward liveness over all variables in `body`.
    let inst_uses = |inst: &MirInst| -> HashSet<VarKey> {
        let mut out = HashSet::new();
        // A builtin method names its receiver in the callee, not among the arguments.
        if let MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } = inst
            && let MirRvalue::Call { callee, .. } = rvalue
            && let Some((receiver, _)) = callee.rsplit_once('.')
        {
            mark_spelled_receiver(receiver, body, &mut out);
        }
        match inst {
            MirInst::Assign { place, rvalue, .. } => {
                if !matches!(place, MirPlace::Local { .. } | MirPlace::Temp(_))
                    && let Some(k) = root_key(place)
                {
                    out.insert(k);
                }
                mark_rvalue_vars(rvalue, &mut out);
            }
            MirInst::Eval { rvalue, .. } => mark_rvalue_vars(rvalue, &mut out),
            MirInst::CompoundAssign { place, operand, .. } => {
                out.extend(root_key(place));
                mark_operand_var(operand, &mut out);
            }
            MirInst::ListMove {
                dst,
                dst_index,
                src,
                src_index,
                ..
            } => {
                out.extend(root_key(dst));
                out.extend(root_key(src));
                mark_operand_var(dst_index, &mut out);
                mark_operand_var(src_index, &mut out);
            }
            MirInst::Dup { place, .. }
            | MirInst::Drop { place, .. }
            | MirInst::MakeUnique { place, .. }
            | MirInst::PromoteAtomic { place, .. }
            | MirInst::FfiPin { place, .. }
            | MirInst::FfiUnpin { place, .. } => {
                out.extend(root_key(place));
            }
            MirInst::ContractCheck {
                operand: Some(op), ..
            } => {
                mark_operand_var(op, &mut out);
            }
            _ => {}
        }
        out
    };
    let inst_def = |inst: &MirInst| match inst {
        MirInst::Assign { place, .. } => exact_key(place),
        _ => None,
    };
    let term_uses = |term: &crate::cfg::MirTerminator| -> HashSet<VarKey> {
        let mut out = HashSet::new();
        match term {
            crate::cfg::MirTerminator::SwitchBool { cond: op, .. }
            | crate::cfg::MirTerminator::SwitchTry { scrutinee: op, .. }
            | crate::cfg::MirTerminator::SwitchReuse { token: op, .. }
            | crate::cfg::MirTerminator::SwitchMatch { scrutinee: op, .. }
            | crate::cfg::MirTerminator::Return { value: Some(op) } => {
                mark_operand_var(op, &mut out);
            }
            _ => {}
        }
        out
    };

    let mut live_in: Vec<HashSet<VarKey>> = vec![HashSet::new(); n];
    let mut changed = true;
    while changed {
        changed = false;
        for idx in (0..n).rev() {
            let bb = &body.blocks[idx];
            let mut live: HashSet<VarKey> = bb
                .terminator
                .successors()
                .iter()
                .filter(|s| s.0 < n)
                .flat_map(|s| live_in[s.0].iter().copied())
                .collect();
            live.extend(term_uses(&bb.terminator));
            for inst in bb.insts.iter().rev() {
                if let Some(k) = inst_def(inst) {
                    live.remove(&k);
                }
                live.extend(inst_uses(inst));
            }
            if live != live_in[idx] {
                live_in[idx] = live;
                changed = true;
            }
        }
    }

    // The variables live right before `body.blocks[bb_idx].insts[from]`.
    let live_before = |bb_idx: usize, from: usize| {
        let bb = &body.blocks[bb_idx];
        let mut live: HashSet<VarKey> = bb
            .terminator
            .successors()
            .iter()
            .filter(|s| s.0 < n)
            .flat_map(|s| live_in[s.0].iter().copied())
            .collect();
        live.extend(term_uses(&bb.terminator));
        for inst in bb.insts[from..].iter().rev() {
            if let Some(k) = inst_def(inst) {
                live.remove(&k);
            }
            live.extend(inst_uses(inst));
        }
        live
    };
    let mut live_after_suspension: HashSet<VarKey> = HashSet::new();
    for (bb_idx, bb) in body.blocks.iter().enumerate() {
        for (inst_idx, inst) in bb.insts.iter().enumerate() {
            if is_suspension_point(inst) {
                live_after_suspension.extend(live_before(bb_idx, inst_idx + 1));
            }
        }
    }

    // 3. For each allocation site, compute the set of variables that can hold a reference to the
    //    allocated slot (copies, derived aliases, and enclosing aggregates) and check whether any
    //    of them is live after a suspension point, or immediately before a cyclic allocation site
    //    re-executes.
    for (bb_idx, target_inst_idx, dst_key) in allocs {
        let mut slot_refs: HashSet<VarKey> = HashSet::new();
        slot_refs.insert(dst_key);
        let mut grew = true;
        while grew {
            grew = false;
            for &(dst, src) in copy_edges {
                if slot_refs.contains(&src) && slot_refs.insert(dst) {
                    grew = true;
                }
                if slot_refs.contains(&dst) && slot_refs.insert(src) {
                    grew = true;
                }
            }
            for &(dst, src) in alias_edges {
                if slot_refs.contains(&src) && slot_refs.insert(dst) {
                    grew = true;
                }
            }
            for (&parent_k, children) in alloc_children {
                if children.iter().any(|op| {
                    if let MirOperand::Place(p) = op {
                        root_key(p).is_some_and(|k| slot_refs.contains(&k))
                    } else {
                        false
                    }
                }) && slot_refs.insert(parent_k)
                {
                    grew = true;
                }
            }
        }

        let reused = || {
            let live = live_before(bb_idx, target_inst_idx);
            slot_refs.iter().any(|k| live.contains(k))
        };
        if slot_refs.iter().any(|k| live_after_suspension.contains(k))
            || in_cycle[bb_idx] && reused()
        {
            escaped.insert(dst_key);
        }
    }
}

/// Whether the poll function of an async body returns at `inst` and later resumes after it. An
/// `await` is not one: it polls the callee to completion on the calling thread.
fn is_suspension_point(inst: &MirInst) -> bool {
    matches!(
        inst,
        MirInst::Eval { rvalue: MirRvalue::Call { callee, .. }, .. } if callee == "task.sleep_ms"
    )
}

/// [`check_rvalue_escapes`] for the values that leave the frame: a scalar read out of a
/// value (`println(c.len)`) passes no reference to the callee, so it does not take the value
/// along.
fn check_rvalue_leaves(
    rvalue: &MirRvalue,
    table: &CalleeTable,
    param_escapes: &[Vec<bool>],
    body: &MirCfgBody,
    structs: &StructFields<'_>,
    leaving: &mut HashSet<VarKey>,
) {
    let MirRvalue::Call { args, .. } = rvalue else {
        check_rvalue_escapes(rvalue, table, param_escapes, body, structs, leaving);
        return;
    };
    let mut seeds = HashSet::new();
    check_rvalue_escapes(rvalue, table, param_escapes, body, structs, &mut seeds);
    seeds.retain(|k| {
        args.iter().any(|a| match &a.operand {
            MirOperand::Place(p @ (MirPlace::Field { .. } | MirPlace::Index { .. })) => {
                root_key(p) == Some(*k)
                    && place_ty(body, structs, p).map_or_else(
                        // `xs.len` of a list or string
                        || !matches!(p, MirPlace::Field { field, .. } if field == "len"),
                        |ty| needs_rc(&ty),
                    )
            }
            MirOperand::Place(p) => root_key(p) == Some(*k),
            _ => false,
        })
    });
    leaving.extend(seeds);
}

fn check_rvalue_escapes(
    rvalue: &MirRvalue,
    table: &CalleeTable,
    param_escapes: &[Vec<bool>],
    body: &MirCfgBody,
    structs: &StructFields<'_>,
    escaped: &mut HashSet<VarKey>,
) {
    match rvalue {
        MirRvalue::DropReuse { place, .. } => {
            if let Some(k) = root_key(place) {
                escaped.insert(k);
            }
        }
        MirRvalue::AllocAt { fields, .. } => {
            for (_, op) in fields {
                mark_operand_var(op, escaped);
            }
        }
        MirRvalue::TupleInit(ops) => {
            for op in ops {
                mark_operand_var(op, escaped);
            }
        }
        MirRvalue::MapInit(entries) => {
            for (k, v) in entries {
                mark_operand_var(k, escaped);
                mark_operand_var(v, escaped);
            }
        }
        MirRvalue::Call { callee, args } => {
            let summary = resolve_callee(callee, args, body, structs, table)
                .map(|fn_idx| &param_escapes[fn_idx]);
            for (i, a) in args.iter().enumerate() {
                // Only arguments proven non-escaping by the callee's body summary stay eligible
                // for stack promotion. `Borrowed` calling convention alone never implies no-escape.
                let proven_non_escaping =
                    !a.pass_by_mut && summary.and_then(|s| s.get(i).copied()) == Some(false);
                if !proven_non_escaping {
                    mark_operand_var(&a.operand, escaped);
                }
            }
        }
        _ => {}
    }
}

fn operand_is_stack_safe(
    op: &MirOperand,
    var_types: &HashMap<VarKey, Ty>,
    escaped: &HashSet<VarKey>,
) -> bool {
    match op {
        MirOperand::ConstInt(_)
        | MirOperand::ConstU64(_)
        | MirOperand::ConstFloat(_)
        | MirOperand::ConstFloat32(_)
        | MirOperand::ConstBool(_)
        | MirOperand::ConstNone
        | MirOperand::ConstUnit
        | MirOperand::ConstRef { .. }
        | MirOperand::FnRef { .. }
        | MirOperand::EnumVariant { .. } => true,
        // String literals are static constants in Avocet (`StaticConst`), safe to reference without heap drop.
        MirOperand::ConstStr(_) => true,
        MirOperand::Place(place) => match exact_key(place) {
            Some(k) => match var_types.get(&k) {
                Some(ty) if !needs_rc(ty) => true,
                Some(_) => !escaped.contains(&k),
                None => false,
            },
            // Field/index read: safe only if the root variable is not RC-managed or is stack-promoted
            None => root_key(place).is_some_and(|k| {
                var_types.get(&k).is_some_and(|ty| !needs_rc(ty)) || !escaped.contains(&k)
            }),
        },
    }
}

fn exact_key(place: &MirPlace) -> Option<VarKey> {
    match place {
        MirPlace::Local { id, .. } => Some(VarKey::Local(id.0)),
        MirPlace::Temp(t) => Some(VarKey::Temp(t.0)),
        _ => None,
    }
}

fn root_key(place: &MirPlace) -> Option<VarKey> {
    match place {
        MirPlace::Local { id, .. } => Some(VarKey::Local(id.0)),
        MirPlace::Temp(t) => Some(VarKey::Temp(t.0)),
        MirPlace::Field { base, .. } | MirPlace::Index { base, .. } => root_key(base),
        MirPlace::ReturnSlot => None,
    }
}

fn mark_operand_var(op: &MirOperand, set: &mut HashSet<VarKey>) -> bool {
    if let MirOperand::Place(p) = op
        && let Some(k) = root_key(p)
    {
        return set.insert(k);
    }
    false
}

fn mark_rvalue_vars(rvalue: &MirRvalue, set: &mut HashSet<VarKey>) {
    match rvalue {
        MirRvalue::Use(op)
        | MirRvalue::Unary { operand: op, .. }
        | MirRvalue::NumericConvert { operand: op, .. }
        | MirRvalue::FloatUnary { operand: op, .. }
        | MirRvalue::UnwrapTry(op)
        | MirRvalue::PropagateTry(op)
        | MirRvalue::IterNext(op)
        | MirRvalue::VariantTag(op)
        | MirRvalue::VariantField { operand: op, .. } => {
            mark_operand_var(op, set);
        }
        MirRvalue::Binary { left, right, .. }
        | MirRvalue::FloatMinMax { left, right, .. }
        | MirRvalue::Shift { left, right, .. }
        | MirRvalue::StrAppendOwned { left, right } => {
            mark_operand_var(left, set);
            mark_operand_var(right, set);
        }
        MirRvalue::StructInit { fields, .. }
        | MirRvalue::StackStructInit { fields, .. }
        | MirRvalue::AllocAt { fields, .. } => {
            for (_, op) in fields {
                mark_operand_var(op, set);
            }
        }
        MirRvalue::ListInit(ops)
        | MirRvalue::StackListInit(ops)
        | MirRvalue::TupleInit(ops)
        | MirRvalue::StringInterp { parts: ops, .. } => {
            for op in ops {
                mark_operand_var(op, set);
            }
        }
        MirRvalue::MapInit(entries) => {
            for (k, v) in entries {
                mark_operand_var(k, set);
                mark_operand_var(v, set);
            }
        }
        MirRvalue::Call { args, .. } => {
            for a in args {
                mark_operand_var(&a.operand, set);
            }
        }
        MirRvalue::DropReuse { place, .. } => {
            if let Some(k) = root_key(place) {
                set.insert(k);
            }
        }
        MirRvalue::Lambda { .. } | MirRvalue::OldSnapshot(_) | MirRvalue::AsyncSpawn(_) => {}
    }
}
