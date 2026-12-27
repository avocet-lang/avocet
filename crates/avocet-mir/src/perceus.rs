//! Perceus Exact Liveness & Borrowing Inference MIR pass (Week 18, RFC-0001 짠2.1??.2).
//!
//! Operates directly on the CFG MIR (`MirCfgBody`) produced in Week 15:
//! 1. **Borrowing Inference**: All read-only RC-managed parameters default to
//!    [`ParamOwnership::Borrowed`], eliminating RC traffic across read-only function calls.
//! 2. **Exact Liveness**: Backward fixed-point liveness analysis over CFG basic blocks tracks
//!    every RC-managed local and temporary.
//! 3. **Minimal RC Insertion**:
//!    - Moves owned values into owning sinks (`return`, `let`, struct/list/tuple/map init,
//!      `Ok`/`Err`/`Some`) with **0 RC ops** when dead afterwards.
//!    - Inserts `dup(...)` ONLY when a `Borrowed`/`MutRef` parameter, RC struct field, or
//!      still-live owned local escapes into an owning sink.
//!    - Inserts `drop(...)` **immediately after the exact last use** of every owned RC local
//!      or temporary ??and at the entry of dead branches of `if`/`match`/`?`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

pub use avocet_hir::needs_rc;
use avocet_hir::{LocalId, Ty};

use crate::cfg::{
    BlockId, MirCfgArg, MirCfgBody, MirInst, MirOperand, MirPlace, MirRvalue, MirTerminator,
    ParamOwnership,
};
use crate::mir::MirProgram;
use crate::uniqueness::{StructFields, place_ty};

/// Parameter modes for calls from one CFG body. Local `.method` calls use the receiver's
/// concrete type and the inherent method's qualified CFG name. Trait dispatch borrows heap
/// arguments, including when the implementing body is not known in this module.
pub(crate) struct CallOwnership<'a> {
    pub body: &'a MirCfgBody,
    pub structs: &'a StructFields<'a>,
    pub modes: &'a HashMap<String, Vec<ParamOwnership>>,
}

impl CallOwnership<'_> {
    pub fn get(&self, callee: &str, args: &[MirCfgArg]) -> Option<&[ParamOwnership]> {
        let modes = if callee.starts_with('.') {
            let MirOperand::Place(receiver) = &args.first()?.operand else {
                return None;
            };
            let ty = place_ty(self.body, self.structs, receiver)?;
            self.modes.get(&format!("{ty}{callee}"))
        } else {
            self.modes.get(callee)
        };
        modes.map(Vec::as_slice)
    }
}

/// Ordered key identifying an RC-tracked local or compiler temporary inside a [`MirCfgBody`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum VarKey {
    Local(usize),
    Temp(usize),
}

#[derive(Clone, Debug)]
struct VarMeta {
    place: MirPlace,
    ty: Ty,
    is_owned_var: bool,
    /// Binding a borrowed local is not an owning sink.
    is_borrowed_local: bool,
    /// Root that keeps an inlined argument's borrowed value alive.
    borrow_source: Option<VarKey>,
}

/// Runs Perceus Borrowing Inference and Exact Liveness RC insertion across every function,
/// impl method, and inline test in `program`.
pub fn run_perceus_pass(program: &mut MirProgram) {
    run_perceus_with_imports(program, &HashMap::new());
}

pub(crate) fn run_perceus_with_imports(
    program: &mut MirProgram,
    imported_modes: &HashMap<String, Vec<ParamOwnership>>,
) {
    // Build struct field type lookup so field projections (`node.next`) know whether the
    // projected field itself is RC-managed!
    let mut struct_fields = crate::uniqueness::struct_fields(&program.structs);
    struct_fields.extend(crate::uniqueness::struct_fields(&program.imported_structs));

    // Step 1: Collect callee parameter ownership table (all read-only params default to Borrowed).
    let mut callee_ownership = imported_modes.clone();
    // An `ensures` clause reads the arguments after the body returns, so a function with one
    // keeps borrowing them: reusing an argument in place would hand the check the result.
    let may_promote = |contracts: &[avocet_hir::HirContract]| {
        contracts
            .iter()
            .all(|c| c.kind == avocet_parser::ContractKind::Requires)
    };
    for f in &mut program.functions {
        initialize_param_ownership(
            &mut f.cfg,
            // Cross-module generic instances keep borrowing: callers lowered before the
            // instance existed assumed so (see `cross_module`).
            // An async function borrows too: a cancelled caller never starts its body, which
            // then could not release an owned argument.
            !f.sig.name.starts_with('$')
                && !f.sig.is_async
                && !crate::cross_module::is_cross_module_instance(&f.sig.name)
                && may_promote(&f.contracts),
        );
        callee_ownership.insert(
            f.cfg.name.clone(),
            f.cfg.params.iter().map(|p| p.ownership).collect(),
        );
    }
    for imp in &mut program.impls {
        for m in &mut imp.methods {
            initialize_param_ownership(
                &mut m.cfg,
                // Trait impl methods follow a uniform Borrowed calling convention: upstream
                // generic functions bounded on the trait lower before downstream impls exist.
                imp.trait_name.is_none()
                    && !m.sig.is_async
                    && !crate::cross_module::is_cross_module_instance(&m.sig.name)
                    && may_promote(&m.contracts),
            );
            callee_ownership.insert(
                m.cfg.name.clone(),
                m.cfg.params.iter().map(|p| p.ownership).collect(),
            );
        }
    }

    // Step 2: Run Exact Liveness + Minimal Dup/Drop insertion on every CFG body.
    for f in &mut program.functions {
        transform_body(&mut f.cfg, &callee_ownership, &struct_fields);
    }
    for imp in &mut program.impls {
        for m in &mut imp.methods {
            transform_body(&mut m.cfg, &callee_ownership, &struct_fields);
        }
    }
    for t in &mut program.tests {
        transform_body(&mut t.cfg, &callee_ownership, &struct_fields);
    }
}

fn initialize_param_ownership(body: &mut MirCfgBody, may_promote: bool) {
    for p in &mut body.params {
        p.ownership = if p.is_mut {
            ParamOwnership::MutRef
        } else {
            ParamOwnership::Borrowed
        };
    }

    // Week 19 FBIP Candidate Promotion (RFC-0001 짠3.2):
    // Promote a read-only struct parameter `p: S` to `Owned` when the function reads
    // fields of `p` to construct a same-type `StructInit(S)` (functional update pattern
    // like `increment_head(node: Node) -> Node`) and never escapes the whole parameter `p`.
    for idx in 0..body.params.len() {
        if !may_promote || body.params[idx].ownership != ParamOwnership::Borrowed {
            continue;
        }
        let Ty::Named {
            name: ref struct_name,
            ..
        } = body.params[idx].ty
        else {
            continue;
        };
        let param_id = body.params[idx].local;
        if is_fbip_struct_update_param(body, param_id, struct_name) {
            body.params[idx].ownership = ParamOwnership::Owned;
        }
    }
}

fn is_fbip_struct_update_param(body: &MirCfgBody, param_id: LocalId, struct_name: &str) -> bool {
    let mut constructs_same_struct = false;
    let mut reads_param_field = false;
    let mut escapes_whole_param = false;

    for bb in &body.blocks {
        for inst in &bb.insts {
            if let MirInst::Assign { rvalue, .. } = inst {
                match rvalue {
                    MirRvalue::StructInit {
                        type_name, fields, ..
                    } => {
                        if type_name == struct_name {
                            constructs_same_struct = true;
                        }
                        for (_, op) in fields {
                            if operand_reads_field_of(op, param_id) {
                                reads_param_field = true;
                            }
                            if operand_is_whole_local(op, param_id) {
                                escapes_whole_param = true;
                            }
                        }
                    }
                    MirRvalue::Use(op) | MirRvalue::UnwrapTry(op) | MirRvalue::PropagateTry(op) => {
                        if operand_is_whole_local(op, param_id) {
                            escapes_whole_param = true;
                        }
                        if operand_reads_field_of(op, param_id) {
                            reads_param_field = true;
                        }
                    }
                    MirRvalue::Binary { left, right, .. } => {
                        if operand_reads_field_of(left, param_id)
                            || operand_reads_field_of(right, param_id)
                        {
                            reads_param_field = true;
                        }
                    }
                    MirRvalue::Unary { operand, .. }
                    | MirRvalue::NumericConvert { operand, .. } => {
                        if operand_reads_field_of(operand, param_id) {
                            reads_param_field = true;
                        }
                    }
                    MirRvalue::ListInit(ops) | MirRvalue::TupleInit(ops) => {
                        for op in ops {
                            if operand_is_whole_local(op, param_id) {
                                escapes_whole_param = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    constructs_same_struct && reads_param_field && !escapes_whole_param
}

fn operand_is_whole_local(op: &MirOperand, id: LocalId) -> bool {
    matches!(op, MirOperand::Place(MirPlace::Local { id: lid, .. }) if *lid == id)
}

fn operand_reads_field_of(op: &MirOperand, id: LocalId) -> bool {
    match op {
        MirOperand::Place(MirPlace::Field { base, .. }) => place_root_is_local(base, id),
        _ => false,
    }
}

pub(crate) fn place_root_is_local(place: &MirPlace, id: LocalId) -> bool {
    match place {
        MirPlace::Local { id: lid, .. } => *lid == id,
        MirPlace::Field { base, .. } | MirPlace::Index { base, .. } => {
            place_root_is_local(base, id)
        }
        _ => false,
    }
}

fn transform_body(
    body: &mut MirCfgBody,
    callee_ownership: &HashMap<String, Vec<ParamOwnership>>,
    struct_fields: &crate::uniqueness::StructFields<'_>,
) {
    // Collect metadata for all RC-managed locals and temps in this body.
    let mut vars: BTreeMap<VarKey, VarMeta> = BTreeMap::new();
    for p in &body.params {
        if needs_rc(&p.ty) {
            vars.insert(
                VarKey::Local(p.local.0),
                VarMeta {
                    place: MirPlace::Local {
                        id: p.local,
                        name: p.name.clone(),
                    },
                    ty: p.ty.clone(),
                    is_owned_var: p.ownership == ParamOwnership::Owned,
                    is_borrowed_local: false,
                    borrow_source: None,
                },
            );
        }
    }
    for l in &body.locals {
        if !l.is_param && needs_rc(&l.ty) {
            vars.insert(
                VarKey::Local(l.id.0),
                VarMeta {
                    place: MirPlace::Local {
                        id: l.id,
                        name: l.name.clone(),
                    },
                    ty: l.ty.clone(),
                    // A borrowed local is a read-only borrow like a `Borrowed` parameter.
                    is_owned_var: !l.borrowed,
                    is_borrowed_local: l.borrowed,
                    borrow_source: None,
                },
            );
        }
    }
    for t in &body.temps {
        if needs_rc(&t.ty) {
            vars.insert(
                VarKey::Temp(t.id.0),
                VarMeta {
                    place: MirPlace::Temp(t.id),
                    ty: t.ty.clone(),
                    is_owned_var: true,
                    is_borrowed_local: false,
                    borrow_source: None,
                },
            );
        }
    }

    if vars.is_empty() {
        return;
    }

    // Build predecessor map for branch-entry dead drops.
    let n = body.blocks.len();
    let mut preds: Vec<Vec<BlockId>> = vec![Vec::new(); n];
    for bb in &body.blocks {
        for succ in bb.terminator.successors() {
            if succ.0 < n {
                preds[succ.0].push(bb.id);
            }
        }
    }

    // Keep the old slot reference live until the overwrite, unless the immediately preceding
    // call takes that reference and supplies the replacement (`x = update(x)`).
    let calls = CallOwnership {
        body,
        structs: struct_fields,
        modes: callee_ownership,
    };
    let overwrites: Vec<Vec<_>> = body
        .blocks
        .iter()
        .map(|bb| {
            let mut storage_live = None;
            bb.insts
                .iter()
                .enumerate()
                .map(|(index, inst)| {
                    let previous = storage_live.take();
                    match inst {
                        MirInst::StorageLive { local, .. } => {
                            storage_live = Some(*local);
                            None
                        }
                        MirInst::Assign {
                            place: MirPlace::Local { id, .. },
                            rvalue,
                            ..
                        } if previous != Some(*id) => {
                            let key = VarKey::Local(id.0);
                            let consumed = index.checked_sub(1).is_some_and(|prev| {
                                call_consumes_replaced_local(&bb.insts[prev], rvalue, key, &calls)
                            });
                            (vars.get(&key).is_some_and(|v| v.is_owned_var) && !consumed)
                                .then_some(key)
                        }
                        _ => None,
                    }
                })
                .collect()
        })
        .collect();

    infer_inline_borrows(
        body,
        callee_ownership,
        struct_fields,
        &overwrites,
        &mut vars,
    );

    // Backward fixed-point liveness analysis (`live_in[bb]`, `live_out[bb]`).
    let (live_in, live_out) = compute_liveness(body, &vars, &overwrites);

    // A branch that leaves a value unused drops it on entering the target: an owned RC var live
    // at the end of the predecessor (or read by its terminator) that is not live in the target.
    // A target with several predecessors (the exit of a `for` over a range) does so for what
    // every edge into it leaves unused; a plain `goto` edge leaves nothing unused.
    let mut branch_entry_drops: Vec<Vec<VarKey>> = vec![Vec::new(); n];
    for bb_idx in 0..n {
        let mut edges = preds[bb_idx].iter().map(|pred_id| {
            let terminator = &body.blocks[pred_id.0].terminator;
            let mut unused = BTreeSet::new();
            if terminator.successors().len() > 1 {
                unused.clone_from(&live_out[pred_id.0]);
                collect_terminator_uses(terminator, &vars, &mut unused);
                unused.retain(|v| {
                    vars.get(v).is_some_and(|m| m.is_owned_var) && !live_in[bb_idx].contains(v)
                });
            }
            unused
        });
        let Some(first) = edges.next() else {
            continue;
        };
        let drops = edges.fold(first.clone(), |drops, edge| {
            // Structured control flow leaves a loop with the same live values on every edge. An
            // edge of its own would need a block to drop the rest in.
            debug_assert_eq!(first, edge, "edges into bb{bb_idx} of '{}'", body.name);
            &drops & &edge
        });
        branch_entry_drops[bb_idx] = drops.into_iter().collect();
    }

    // Rewrite each basic block with exact `dup(...)` and `drop(...)` insertions.
    for bb_idx in 0..n {
        let calls = CallOwnership {
            body,
            structs: struct_fields,
            modes: callee_ownership,
        };
        let bb = &body.blocks[bb_idx];
        let inst_count = bb.insts.len();

        // Compute `live_after[i]` for every instruction `i` in `bb`.
        let mut live_after: Vec<BTreeSet<VarKey>> = vec![BTreeSet::new(); inst_count];
        let mut cur_live = live_out[bb_idx].clone();
        collect_terminator_uses(&bb.terminator, &vars, &mut cur_live);
        for i in (0..inst_count).rev() {
            live_after[i] = cur_live.clone();
            apply_inst_liveness(&bb.insts[i], overwrites[bb_idx][i], &vars, &mut cur_live);
        }

        let mut new_insts = Vec::with_capacity(inst_count + 4);

        // Emit branch-entry exact drops first (for owned RC vars dead along this branch).
        for v in &branch_entry_drops[bb_idx] {
            if let Some(meta) = vars.get(v) {
                new_insts.push(MirInst::Drop {
                    place: meta.place.clone(),
                    ty: meta.ty.clone(),
                });
            }
        }

        for (i, inst) in bb.insts.iter().enumerate() {
            // Collect owning-sink transfers (values whose ownership is taken by this instruction).
            let owning_sources = collect_owning_sources(inst, &calls, &vars);

            // Count how many times each root owned variable is consumed in this single instruction
            // (e.g. `Pair { a: x, b: x }` consumes `x` twice -> first must `dup(x)`!).
            let mut remaining_owned_uses: HashMap<VarKey, usize> = HashMap::new();
            for (src_place, _) in &owning_sources {
                if let Some(key) = exact_var_key(src_place)
                    && vars.get(&key).is_some_and(|m| m.is_owned_var)
                {
                    *remaining_owned_uses.entry(key).or_insert(0) += 1;
                }
            }

            let mut consumed_owned_vars: BTreeSet<VarKey> = BTreeSet::new();
            let mut pre_dups: Vec<MirInst> = Vec::new();

            for (src_place, src_ty) in &owning_sources {
                if let Some(key) = exact_var_key(src_place) {
                    if let Some(meta) = vars.get(&key) {
                        if meta.is_owned_var {
                            let rem = remaining_owned_uses.get_mut(&key).unwrap();
                            *rem -= 1;
                            let still_needed_here = *rem > 0;
                            // After an overwrite, the live value is the new one: `s = s` moves the
                            // old reference into it.
                            let still_live_after =
                                live_after[i].contains(&key) && overwrites[bb_idx][i] != Some(key);
                            if still_needed_here || still_live_after {
                                pre_dups.push(MirInst::Dup {
                                    place: src_place.clone(),
                                    ty: src_ty.clone(),
                                });
                            } else {
                                // Last use of owned RC variable: zero-cost move!
                                consumed_owned_vars.insert(key);
                            }
                        } else {
                            // Borrowed or MutRef parameter escaping into an owning sink -> must dup!
                            pre_dups.push(MirInst::Dup {
                                place: src_place.clone(),
                                ty: src_ty.clone(),
                            });
                        }
                    }
                } else {
                    // Field or index projection of an RC child (e.g. `node.next`) escaping into
                    // an owning sink -> must dup the child field!
                    pre_dups.push(MirInst::Dup {
                        place: src_place.clone(),
                        ty: src_ty.clone(),
                    });
                }
            }

            // Collect all RC variables read by this instruction (for exact last-use drops).
            let mut read_vars: BTreeSet<VarKey> = BTreeSet::new();
            collect_inst_uses(inst, &vars, &mut read_vars);

            new_insts.extend(pre_dups);
            if let Some(key) = overwrites[bb_idx][i]
                && !consumed_owned_vars.contains(&key)
            {
                // The old value is released before the store, so the store may not read it.
                // Lowering reads a part of the old value into a temporary first.
                let reads_old_value = read_vars.contains(&key);
                debug_assert!(
                    !reads_old_value,
                    "'{}' reads the value it replaces: {inst}",
                    body.name
                );
                // A leak is the safe result if another pass ever creates such a store.
                if !reads_old_value {
                    let meta = &vars[&key];
                    new_insts.push(MirInst::Drop {
                        place: meta.place.clone(),
                        ty: meta.ty.clone(),
                    });
                }
            }
            new_insts.push(inst.clone());
            // A pattern binding borrows a payload out of its box; the destination owns a copy,
            // unless it is a borrowed local, which takes no reference.
            if let MirInst::Assign {
                place,
                rvalue: MirRvalue::VariantField { .. },
                ..
            } = inst
                && !exact_var_key(place)
                    .and_then(|key| vars.get(&key))
                    .is_some_and(|m| m.is_borrowed_local)
                && let Some(ty) = resolve_place_ty(place, &vars, struct_fields)
                && needs_rc(&ty)
            {
                new_insts.push(MirInst::Dup {
                    place: place.clone(),
                    ty,
                });
            }

            // Exact Liveness Rule: drop every owned RC variable read by this instruction
            // that was NOT moved/consumed and is dead immediately after this instruction!
            let mut post_drops: BTreeSet<VarKey> = BTreeSet::new();
            for v in &read_vars {
                if vars.get(v).is_some_and(|m| m.is_owned_var)
                    && !consumed_owned_vars.contains(v)
                    && !live_after[i].contains(v)
                {
                    post_drops.insert(*v);
                }
            }

            // Also drop an owned RC variable that was defined right here and is immediately dead
            // (e.g. `let _unused = Node { ... }` or a discarded RC temp!).
            if let Some(def_key) = direct_def_var(inst)
                && vars.get(&def_key).is_some_and(|m| m.is_owned_var)
                && !live_after[i].contains(&def_key)
            {
                post_drops.insert(def_key);
            }

            for v in post_drops {
                if let Some(meta) = vars.get(&v) {
                    new_insts.push(MirInst::Drop {
                        place: meta.place.clone(),
                        ty: meta.ty.clone(),
                    });
                }
            }
        }

        // Handle terminator last-use drops for single-successor or Return terminators
        // (multi-successor branch dead drops are already emitted at target block entries!).
        let succs = body.blocks[bb_idx].terminator.successors();
        if succs.len() <= 1 {
            let mut term_uses = BTreeSet::new();
            collect_terminator_uses(&body.blocks[bb_idx].terminator, &vars, &mut term_uses);
            for v in term_uses {
                if vars.get(&v).is_some_and(|m| m.is_owned_var)
                    && !live_out[bb_idx].contains(&v)
                    && let Some(meta) = vars.get(&v)
                {
                    new_insts.push(MirInst::Drop {
                        place: meta.place.clone(),
                        ty: meta.ty.clone(),
                    });
                }
            }
        }

        body.blocks[bb_idx].insts = new_insts;
    }
}

/// Prove that an inline argument needs no snapshot. Test the proposed owner lifetimes
/// before inserting RC, so the proof also works across branches and early exits.
fn infer_inline_borrows(
    body: &mut MirCfgBody,
    modes: &HashMap<String, Vec<ParamOwnership>>,
    structs: &StructFields<'_>,
    overwrites: &[Vec<Option<VarKey>>],
    vars: &mut BTreeMap<VarKey, VarMeta>,
) {
    let mut candidates: BTreeMap<_, _> = body
        .locals
        .iter()
        .filter(|l| l.inline_arg && needs_rc(&l.ty))
        .map(|l| (VarKey::Local(l.id.0), None))
        .collect();
    if candidates.is_empty() {
        return;
    }

    let mut rejected = BTreeSet::new();
    for block in &body.blocks {
        let mut previous: Option<&MirInst> = None;
        for inst in &block.insts {
            let prev = previous.replace(inst);
            if let MirInst::Assign { place, rvalue, .. } = inst
                && let Some(key) = exact_var_key(place)
                && let Some(candidate) = candidates.get_mut(&key)
            {
                let source = match (prev, rvalue) {
                    (
                        Some(MirInst::StorageLive { local, .. }),
                        MirRvalue::Use(MirOperand::Place(src)),
                    ) if key == VarKey::Local(local.0) && !matches!(src, MirPlace::Temp(_)) => {
                        root_var_key(src).filter(|root| *root != key && vars.contains_key(root))
                    }
                    _ => None,
                };
                // Defer cleanup can lower the same binding on several paths. They must
                // all read the same root for its liveness dependency to be unambiguous.
                match source {
                    Some(source) if candidate.is_none_or(|old| old == source) => {
                        *candidate = Some(source);
                    }
                    _ => {
                        rejected.insert(key);
                    }
                }
            }
        }
    }
    candidates.retain(|key, source| source.is_some() && !rejected.contains(key));
    if candidates.is_empty() {
        return;
    }
    for (&key, &source) in &candidates {
        vars.get_mut(&key).unwrap().borrow_source = source;
    }

    let (_, live_out) = compute_liveness(body, vars, overwrites);
    let calls = CallOwnership {
        body,
        structs,
        modes,
    };
    for (block, mut live) in body.blocks.iter().zip(live_out) {
        collect_terminator_uses(&block.terminator, vars, &mut live);
        if let MirTerminator::Return {
            value: Some(MirOperand::Place(place)),
        } = &block.terminator
        {
            rejected.extend(root_var_key(place));
        }
        for (inst, &overwrite) in block.insts.iter().zip(&overwrites[block.id.0]).rev() {
            apply_inst_liveness(inst, overwrite, vars, &mut live);
            let (mut changed, barrier) = borrow_invalidations(inst, vars);
            for (place, _) in collect_owning_sources(inst, &calls, vars) {
                let root = root_var_key(&place);
                rejected.extend(root);
                // An owned call argument can be released or reused inside the call.
                if matches!(
                    inst,
                    MirInst::Assign {
                        rvalue: MirRvalue::Call { .. },
                        ..
                    } | MirInst::Eval {
                        rvalue: MirRvalue::Call { .. },
                        ..
                    }
                ) {
                    changed.extend(root);
                }
            }
            if barrier || !changed.is_empty() {
                for (&key, source) in &candidates {
                    if live.contains(&key)
                        && (barrier
                            || changed.contains(&key)
                            || source.is_some_and(|root| changed.contains(&root)))
                    {
                        rejected.insert(key);
                    }
                }
            }
        }
    }

    for local in &mut body.locals {
        let key = VarKey::Local(local.id.0);
        if !candidates.contains_key(&key) {
            continue;
        }
        let meta = vars.get_mut(&key).unwrap();
        if rejected.contains(&key) {
            meta.borrow_source = None;
        } else {
            local.borrowed = true;
            meta.is_borrowed_local = true;
            meta.is_owned_var = false;
        }
    }
}

fn borrow_invalidations(
    inst: &MirInst,
    vars: &BTreeMap<VarKey, VarMeta>,
) -> (BTreeSet<VarKey>, bool) {
    let mut changed = BTreeSet::new();
    let rvalue = match inst {
        MirInst::StorageLive { local, .. } | MirInst::StorageDead { local, .. } => {
            changed.insert(VarKey::Local(local.0));
            None
        }
        MirInst::Assign { place, rvalue, .. } => {
            changed.extend(root_var_key(place));
            Some(rvalue)
        }
        MirInst::Eval { rvalue, .. } => Some(rvalue),
        MirInst::CompoundAssign { place, .. }
        | MirInst::MakeUnique { place, .. }
        | MirInst::Drop { place, .. }
        | MirInst::FfiPin { place, .. }
        | MirInst::FfiUnpin { place, .. } => {
            changed.extend(root_var_key(place));
            None
        }
        MirInst::ListMove { dst, src, .. } => {
            changed.extend(root_var_key(dst));
            changed.extend(root_var_key(src));
            None
        }
        _ => None,
    };
    if let Some(MirRvalue::Call { callee, args }) = rvalue {
        let is_update = callee
            .rsplit_once('.')
            .is_some_and(|(_, method)| crate::mir::MUTATING_METHODS.contains(&method));
        for (index, arg) in args.iter().enumerate() {
            if (arg.pass_by_mut || (index == 0 && is_update && callee.starts_with('.')))
                && let MirOperand::Place(place) = &arg.operand
            {
                changed.extend(root_var_key(place));
            }
        }
        if is_update {
            changed.extend(callee_receiver(callee, vars));
        }
        let barrier = inst.is_suspension_point() || avocet_ffi::is_foreign_callee(callee);
        return (changed, barrier);
    }
    (changed, false)
}

fn call_consumes_replaced_local(
    previous: &MirInst,
    replacement: &MirRvalue,
    local: VarKey,
    calls: &CallOwnership<'_>,
) -> bool {
    let MirInst::Assign {
        place: MirPlace::Temp(result),
        rvalue: MirRvalue::Call { callee, args },
        ..
    } = previous
    else {
        return false;
    };
    if !matches!(replacement, MirRvalue::Use(MirOperand::Place(MirPlace::Temp(t))) if t == result) {
        return false;
    }
    let Some(modes) = calls.get(callee, args) else {
        return false;
    };
    let mut uses = args.iter().enumerate().filter_map(|(index, arg)| {
        let MirOperand::Place(place) = &arg.operand else {
            return None;
        };
        (root_var_key(place) == Some(local)).then_some((index, place))
    });
    matches!(uses.next(), Some((index, place))
        if exact_var_key(place) == Some(local) && modes.get(index) == Some(&ParamOwnership::Owned))
        && uses.next().is_none()
}

fn compute_liveness(
    body: &MirCfgBody,
    vars: &BTreeMap<VarKey, VarMeta>,
    overwrites: &[Vec<Option<VarKey>>],
) -> (Vec<BTreeSet<VarKey>>, Vec<BTreeSet<VarKey>>) {
    let n = body.blocks.len();
    let mut live_in: Vec<BTreeSet<VarKey>> = vec![BTreeSet::new(); n];
    let mut live_out: Vec<BTreeSet<VarKey>> = vec![BTreeSet::new(); n];

    let mut changed = true;
    while changed {
        changed = false;
        for bb_idx in (0..n).rev() {
            let bb = &body.blocks[bb_idx];
            let mut out = BTreeSet::new();
            for succ in bb.terminator.successors() {
                if succ.0 < n {
                    for v in &live_in[succ.0] {
                        out.insert(*v);
                    }
                }
            }

            let mut cur = out.clone();
            collect_terminator_uses(&bb.terminator, vars, &mut cur);
            for (inst, &overwrite) in bb.insts.iter().zip(&overwrites[bb_idx]).rev() {
                apply_inst_liveness(inst, overwrite, vars, &mut cur);
            }

            if out != live_out[bb_idx] || cur != live_in[bb_idx] {
                live_out[bb_idx] = out;
                live_in[bb_idx] = cur;
                changed = true;
            }
        }
    }

    (live_in, live_out)
}

fn apply_inst_liveness(
    inst: &MirInst,
    overwrite: Option<VarKey>,
    vars: &BTreeMap<VarKey, VarMeta>,
    live: &mut BTreeSet<VarKey>,
) {
    if let Some(def) = direct_def_var(inst) {
        live.remove(&def);
    }
    collect_inst_uses(inst, vars, live);
    live.extend(overwrite);
}

fn direct_def_var(inst: &MirInst) -> Option<VarKey> {
    match inst {
        MirInst::Assign { place, .. } => exact_var_key(place),
        _ => None,
    }
}

fn exact_var_key(place: &MirPlace) -> Option<VarKey> {
    match place {
        MirPlace::Local { id, .. } => Some(VarKey::Local(id.0)),
        MirPlace::Temp(t) => Some(VarKey::Temp(t.0)),
        _ => None,
    }
}

fn root_var_key(place: &MirPlace) -> Option<VarKey> {
    match place {
        MirPlace::Local { id, .. } => Some(VarKey::Local(id.0)),
        MirPlace::Temp(t) => Some(VarKey::Temp(t.0)),
        MirPlace::Field { base, .. } | MirPlace::Index { base, .. } => root_var_key(base),
        MirPlace::ReturnSlot => None,
    }
}

fn collect_place_uses(
    place: &MirPlace,
    vars: &BTreeMap<VarKey, VarMeta>,
    out: &mut BTreeSet<VarKey>,
) {
    match place {
        MirPlace::Local { id, .. } => add_var_use(VarKey::Local(id.0), vars, out),
        MirPlace::Temp(t) => add_var_use(VarKey::Temp(t.0), vars, out),
        MirPlace::Field { base, .. } => collect_place_uses(base, vars, out),
        MirPlace::Index { base, index, .. } => {
            collect_place_uses(base, vars, out);
            collect_operand_uses(index, vars, out);
        }
        MirPlace::ReturnSlot => {}
    }
}

fn add_var_use(key: VarKey, vars: &BTreeMap<VarKey, VarMeta>, out: &mut BTreeSet<VarKey>) {
    let mut next = Some(key);
    while let Some(key) = next
        && let Some(meta) = vars.get(&key)
        && out.insert(key)
    {
        next = meta.borrow_source;
    }
}

fn collect_operand_uses(
    op: &MirOperand,
    vars: &BTreeMap<VarKey, VarMeta>,
    out: &mut BTreeSet<VarKey>,
) {
    if let MirOperand::Place(p) = op {
        collect_place_uses(p, vars, out);
    }
}

/// Built-in methods (`s.contains(x)`, `xs.len()`) reach CFG MIR as a dynamic callee whose
/// receiver is spelled inside the callee string (`"s.contains"`), not as an argument. The
/// call still reads the receiver, so its root variable must stay live until the call;
/// otherwise its `drop` lands before the call and frees the value the call reads.
/// A CFG name identifies one binding, so a shadowed binding is not kept live with it.
fn collect_callee_receiver_uses(
    callee: &str,
    vars: &BTreeMap<VarKey, VarMeta>,
    out: &mut BTreeSet<VarKey>,
) {
    if let Some(key) = callee_receiver(callee, vars) {
        add_var_use(key, vars, out);
    }
}

fn callee_receiver(callee: &str, vars: &BTreeMap<VarKey, VarMeta>) -> Option<VarKey> {
    let root = callee.split(['.', '[']).next().unwrap_or("");
    if root.is_empty() {
        return None;
    }
    vars.iter().find_map(|(&key, meta)| {
        let named = match &meta.place {
            MirPlace::Local { name, .. } => name.as_str() == root,
            MirPlace::Temp(_) => meta.place.to_string() == root,
            _ => false,
        };
        named.then_some(key)
    })
}

fn collect_rvalue_uses(
    rv: &MirRvalue,
    vars: &BTreeMap<VarKey, VarMeta>,
    out: &mut BTreeSet<VarKey>,
) {
    match rv {
        MirRvalue::Use(op)
        | MirRvalue::Unary { operand: op, .. }
        | MirRvalue::NumericConvert { operand: op, .. }
        | MirRvalue::FloatUnary { operand: op, .. }
        | MirRvalue::UnwrapTry(op)
        | MirRvalue::PropagateTry(op)
        | MirRvalue::IterNext(op)
        | MirRvalue::VariantTag(op)
        | MirRvalue::VariantField { operand: op, .. } => collect_operand_uses(op, vars, out),
        MirRvalue::Binary { left, right, .. }
        | MirRvalue::FloatMinMax { left, right, .. }
        | MirRvalue::Shift { left, right, .. }
        | MirRvalue::StrAppendOwned { left, right } => {
            collect_operand_uses(left, vars, out);
            collect_operand_uses(right, vars, out);
        }
        MirRvalue::Call { callee, args } => {
            collect_callee_receiver_uses(callee, vars, out);
            for a in args {
                collect_operand_uses(&a.operand, vars, out);
            }
        }
        MirRvalue::StructInit { fields, .. } | MirRvalue::StackStructInit { fields, .. } => {
            for (_, op) in fields {
                collect_operand_uses(op, vars, out);
            }
        }
        MirRvalue::DropReuse { place, .. } => collect_place_uses(place, vars, out),
        MirRvalue::AllocAt { token, fields, .. } => {
            if let Some(tok) = token {
                collect_operand_uses(tok, vars, out);
            }
            for (_, op) in fields {
                collect_operand_uses(op, vars, out);
            }
        }
        MirRvalue::ListInit(ops)
        | MirRvalue::StackListInit(ops)
        | MirRvalue::TupleInit(ops)
        | MirRvalue::StringInterp { parts: ops, .. } => {
            for op in ops {
                collect_operand_uses(op, vars, out);
            }
        }
        MirRvalue::MapInit(entries) => {
            for (k, v) in entries {
                collect_operand_uses(k, vars, out);
                collect_operand_uses(v, vars, out);
            }
        }
        MirRvalue::Lambda { .. } | MirRvalue::OldSnapshot(_) | MirRvalue::AsyncSpawn(_) => {}
    }
}

fn collect_inst_uses(inst: &MirInst, vars: &BTreeMap<VarKey, VarMeta>, out: &mut BTreeSet<VarKey>) {
    match inst {
        MirInst::Assign { place, rvalue, .. } => {
            // If assigning to a field/index (`p.x = v`), `p` itself is used as a base!
            match place {
                MirPlace::Field { base, .. } => collect_place_uses(base, vars, out),
                MirPlace::Index { base, index, .. } => {
                    collect_place_uses(base, vars, out);
                    collect_operand_uses(index, vars, out);
                }
                _ => {}
            }
            collect_rvalue_uses(rvalue, vars, out);
        }
        MirInst::CompoundAssign { place, operand, .. } => {
            collect_place_uses(place, vars, out);
            collect_operand_uses(operand, vars, out);
        }
        MirInst::ListMove {
            dst,
            dst_index,
            src,
            src_index,
            ..
        } => {
            collect_place_uses(dst, vars, out);
            collect_operand_uses(dst_index, vars, out);
            collect_place_uses(src, vars, out);
            collect_operand_uses(src_index, vars, out);
        }
        MirInst::Eval { rvalue, .. } => collect_rvalue_uses(rvalue, vars, out),
        // `ffi_pin` / `ffi_unpin` keep the pinned buffer live across the foreign call, so the
        // Perceus `drop` (and any FBIP `drop_reuse`) lands after `ffi_unpin` (RFC-0004 rule 1).
        MirInst::PromoteAtomic { place, .. }
        | MirInst::MakeUnique { place, .. }
        | MirInst::FfiPin { place, .. }
        | MirInst::FfiUnpin { place, .. } => collect_place_uses(place, vars, out),
        MirInst::ContractCheck {
            kind:
                crate::ContractCheckKind::Invariant {
                    phase: crate::InvariantPhase::Construct | crate::InvariantPhase::FieldAssign,
                    ..
                },
            operand: Some(operand),
            ..
        } => collect_operand_uses(operand, vars, out),
        MirInst::StorageLive { .. }
        | MirInst::StorageDead { .. }
        | MirInst::ContractCheck { .. }
        | MirInst::DeferCleanup { .. }
        | MirInst::Dup { .. }
        | MirInst::Drop { .. } => {}
    }
}

fn collect_terminator_uses(
    term: &MirTerminator,
    vars: &BTreeMap<VarKey, VarMeta>,
    out: &mut BTreeSet<VarKey>,
) {
    match term {
        MirTerminator::SwitchBool { cond, .. } => collect_operand_uses(cond, vars, out),
        MirTerminator::SwitchTry { scrutinee, .. }
        | MirTerminator::SwitchMatch { scrutinee, .. } => {
            collect_operand_uses(scrutinee, vars, out);
        }
        MirTerminator::SwitchReuse { token, .. } => collect_operand_uses(token, vars, out),
        MirTerminator::Return { value: Some(v) } => collect_operand_uses(v, vars, out),
        MirTerminator::Goto { .. }
        | MirTerminator::Return { value: None }
        | MirTerminator::Unreachable => {}
    }
}

/// Resolves the type of a [`MirPlace`] using local/temp metadata and struct field types.
fn resolve_place_ty(
    place: &MirPlace,
    vars: &BTreeMap<VarKey, VarMeta>,
    struct_fields: &crate::uniqueness::StructFields<'_>,
) -> Option<Ty> {
    match place {
        MirPlace::Local { id, .. } => vars.get(&VarKey::Local(id.0)).map(|m| m.ty.clone()),
        MirPlace::Temp(t) => vars.get(&VarKey::Temp(t.0)).map(|m| m.ty.clone()),
        MirPlace::Field { base, field } => {
            let base_ty = resolve_place_ty(base, vars, struct_fields)?;
            crate::uniqueness::field_ty(&base_ty, field, struct_fields)
        }
        MirPlace::Index { base, .. } => {
            let base_ty = resolve_place_ty(base, vars, struct_fields)?;
            match base_ty {
                Ty::List(elem) => Some(*elem),
                Ty::Map { value, .. } => Some(*value),
                _ => None,
            }
        }
        MirPlace::ReturnSlot => None,
    }
}

fn push_if_rc_place(
    op: &MirOperand,
    vars: &BTreeMap<VarKey, VarMeta>,
    struct_fields: &crate::uniqueness::StructFields<'_>,
    out: &mut Vec<(MirPlace, Ty)>,
) {
    if let MirOperand::Place(place) = op {
        // Only consider places rooted at an RC-tracked variable (or field/index whose own type needs RC)
        if let Some(ty) = resolve_place_ty(place, vars, struct_fields)
            && needs_rc(&ty)
            && root_var_key(place).is_some()
        {
            out.push((place.clone(), ty));
        }
    }
}

/// Collects all RC-managed source places flowing into **owning sinks** in `inst`.
///
/// Crucially, passing a value to a `ParamOwnership::Borrowed` (or `MutRef`) function parameter
/// is **NOT** an owning sink and produces **0** entries here!
fn collect_owning_sources(
    inst: &MirInst,
    calls: &CallOwnership<'_>,
    vars: &BTreeMap<VarKey, VarMeta>,
) -> Vec<(MirPlace, Ty)> {
    let struct_fields = calls.structs;
    let mut out = Vec::new();
    let (dest_place, rvalue) = match inst {
        MirInst::Assign { place, rvalue, .. } => (Some(place), rvalue),
        MirInst::Eval { rvalue, .. } => (None, rvalue),
        _ => return out,
    };

    // Binding a borrowed local to its element takes no reference.
    if dest_place
        .and_then(exact_var_key)
        .and_then(|key| vars.get(&key))
        .is_some_and(|m| m.is_borrowed_local)
    {
        return out;
    }

    let dest_needs_rc = dest_place.is_none_or(|p| match p {
        MirPlace::ReturnSlot => needs_rc(&calls.body.return_type),
        other => resolve_place_ty(other, vars, struct_fields).is_some_and(|t| needs_rc(&t)),
    });

    match rvalue {
        // A variable of a type without reference counts, such as the `ffi.Ptr<T>` references of
        // a generated equality function (DESIGN-FE-003), owns nothing.
        MirRvalue::Use(_)
            if dest_place
                .and_then(exact_var_key)
                .is_some_and(|key| !vars.contains_key(&key)) => {}
        MirRvalue::Use(op) => {
            push_if_rc_place(op, vars, struct_fields, &mut out);
        }
        MirRvalue::UnwrapTry(op) | MirRvalue::PropagateTry(op) => {
            if dest_needs_rc {
                push_if_rc_place(op, vars, struct_fields, &mut out);
            }
        }
        MirRvalue::StructInit { fields, .. } => {
            for (_, op) in fields {
                push_if_rc_place(op, vars, struct_fields, &mut out);
            }
        }
        MirRvalue::ListInit(ops) | MirRvalue::TupleInit(ops) => {
            for op in ops {
                push_if_rc_place(op, vars, struct_fields, &mut out);
            }
        }
        MirRvalue::MapInit(entries) => {
            for (k, v) in entries {
                push_if_rc_place(k, vars, struct_fields, &mut out);
                push_if_rc_place(v, vars, struct_fields, &mut out);
            }
        }
        MirRvalue::Call { callee, args } => {
            // Builtin owning constructors (`Ok`, `Err`, `Some`) store their argument into an owned value!
            if matches!(callee.as_str(), "Ok" | "Err" | "Some") {
                for a in args {
                    push_if_rc_place(&a.operand, vars, struct_fields, &mut out);
                }
            } else if let Some(modes) = calls.get(callee, args) {
                for (i, a) in args.iter().enumerate() {
                    if modes.get(i).copied() == Some(ParamOwnership::Owned) {
                        push_if_rc_place(&a.operand, vars, struct_fields, &mut out);
                    }
                }
            }
        }
        _ => {}
    }

    out
}
