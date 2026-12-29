//! Perceus Reuse Analysis (FBIP: Functional But In-Place) & RC Elision MIR passes
//! (Week 19, RFC-0001 §2.3, §3.2–3.3, §4.4).
//!
//! 1. **FBIP Reuse Analysis (`run_fbip_reuse_pass`)**:
//!    Matches a `drop(old)` of struct type `T` with a same-type `StructInit(T)` in the same
//!    basic block and lowers the pair into:
//!    - `_tok = drop_reuse(old)`
//!    - `switch_reuse(_tok) -> [fast: fbip.fast, cow: fbip.cow]`
//!    - **`fbip.fast` (`rc == 1`, unpinned)**: `alloc_at(_tok, T { changed_fields /* preserved: ... */ })`
//!      — overwrites only mutated fields in-place with **0 `malloc`, 0 `free`, and elided `dup`/`drop`**
//!      for preserved child fields!
//!    - **`fbip.cow` (`rc > 1` or pinned)**: emits `dup(old.preserved_rc_field)` and fresh
//!      Copy-on-Write allocation `alloc_at(cow, T { all_fields })`.
//! 2. **RC Elision (`run_rc_elision_pass`)**:
//!    Eliminates redundant `dup(x)` ... `drop(x)` pairs within a basic block whenever no
//!    intervening instruction mutates, consumes, or frees `x` (or an alias of `x`).

use std::collections::{HashMap, HashSet};

use avocet_hir::Ty;
use avocet_parser::BinaryOp;

use crate::cfg::{
    BasicBlock, BlockId, MirCfgBody, MirInst, MirOperand, MirPlace, MirRvalue, MirTempInfo,
    MirTerminator, ParamOwnership, TempId,
};
use crate::mir::MirProgram;
use crate::perceus::CallOwnership;
use crate::uniqueness::{StructFields, place_ty, struct_fields};

pub(crate) fn run_string_append_pass(program: &mut MirProgram) {
    let functions = program.functions.iter_mut().map(|f| &mut f.cfg);
    let methods = program
        .impls
        .iter_mut()
        .flat_map(|imp| imp.methods.iter_mut().map(|m| &mut m.cfg));
    let tests = program.tests.iter_mut().map(|t| &mut t.cfg);
    for body in functions.chain(methods).chain(tests) {
        for block in &mut body.blocks {
            let mut insts = std::mem::take(&mut block.insts).into_iter().peekable();
            block.insts.reserve(insts.len());
            while let Some(mut inst) = insts.next() {
                if let MirInst::Assign { place, rvalue, .. } = &mut inst
                    && let MirRvalue::Binary {
                        op: BinaryOp::Add,
                        left: MirOperand::Place(left),
                        right,
                    } = rvalue
                    && let Some(MirInst::Drop {
                        place: dropped,
                        ty: Ty::Str,
                    }) = insts.peek()
                    && left == dropped
                    && matches!(place, MirPlace::Temp(_))
                    && place != left
                    && matches!(left, MirPlace::Local { .. } | MirPlace::Temp(_))
                {
                    *rvalue = MirRvalue::StrAppendOwned {
                        left: MirOperand::Place(left.clone()),
                        right: right.clone(),
                    };
                    insts.next();
                }
                block.insts.push(inst);
            }
        }
    }
}

/// Runs Perceus FBIP Reuse Analysis followed by RC Elision across all functions, impl methods,
/// and inline tests in `program`.
pub fn run_fbip_and_elision_pass(program: &mut MirProgram) {
    run_fbip_with_imports(program, &HashMap::new());
}

pub(crate) fn run_fbip_with_imports(
    program: &mut MirProgram,
    imported_modes: &HashMap<String, Vec<ParamOwnership>>,
) {
    let mut callee_ownership = imported_modes.clone();
    for f in program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|imp| &imp.methods))
    {
        callee_ownership.insert(
            f.cfg.name.clone(),
            f.cfg.params.iter().map(|p| p.ownership).collect(),
        );
    }
    let mut structs = struct_fields(&program.structs);
    structs.extend(struct_fields(&program.imported_structs));

    for f in &mut program.functions {
        run_fbip_on_body(&mut f.cfg, &structs);
        run_rc_elision_on_body(&mut f.cfg, &callee_ownership, &structs);
    }
    for imp in &mut program.impls {
        for m in &mut imp.methods {
            run_fbip_on_body(&mut m.cfg, &structs);
            run_rc_elision_on_body(&mut m.cfg, &callee_ownership, &structs);
        }
    }
    for t in &mut program.tests {
        run_fbip_on_body(&mut t.cfg, &structs);
        run_rc_elision_on_body(&mut t.cfg, &callee_ownership, &structs);
    }
}

struct ReuseCandidate {
    struct_inst_idx: usize,
    drop_inst_idx: usize,
    old_place: MirPlace,
    struct_name: String,
    /// Indices of preceding `dup(old.field)` instructions for preserved RC fields that
    /// should be elided on `fbip.fast` and moved exclusively into `fbip.cow`.
    preserved_dup_indices: Vec<usize>,
    preserved_fields: Vec<String>,
}

fn run_fbip_on_body(body: &mut MirCfgBody, structs: &StructFields<'_>) {
    let borrowed: HashSet<_> = body
        .locals
        .iter()
        .filter(|local| local.inline_arg && local.borrowed)
        .map(|local| local.id)
        .collect();
    let mut aliases = Vec::new();
    if !borrowed.is_empty() {
        for inst in body.blocks.iter().flat_map(|block| &block.insts) {
            if let MirInst::Assign {
                place: dst @ MirPlace::Local { id, .. },
                rvalue: MirRvalue::Use(MirOperand::Place(src)),
                ..
            } = inst
                && borrowed.contains(id)
            {
                aliases.push((root_place(src).clone(), dst.clone()));
            }
        }
    }
    // Iterate until no more unmatched (StructInit, Drop) reuse pairs exist in any block.
    loop {
        let found = body.blocks.iter().enumerate().find_map(|(bb_idx, bb)| {
            find_reuse_candidate(bb, &aliases, &|place| place_ty(body, structs, place))
                .map(|cand| (bb_idx, cand))
        });
        let Some((bb_idx, cand)) = found else {
            break;
        };
        apply_fbip_rewrite(body, bb_idx, cand);
    }
}

fn find_reuse_candidate(
    bb: &BasicBlock,
    aliases: &[(MirPlace, MirPlace)],
    ty_of: &dyn Fn(&MirPlace) -> Option<Ty>,
) -> Option<ReuseCandidate> {
    let insts = &bb.insts;
    for (s_idx, inst) in insts.iter().enumerate() {
        let MirInst::Assign {
            place: dst_place,
            rvalue: MirRvalue::StructInit {
                type_name, fields, ..
            },
            ..
        } = inst
        else {
            continue;
        };
        // `Box<i64>` and `Box<bool>` have one name and two layouts.
        let same_layout = |old: &Ty| match old {
            Ty::Named { name, args } => {
                name == type_name && (args.is_empty() || ty_of(dst_place).as_ref() == Some(old))
            }
            _ => false,
        };

        // Case 1 (Post-init drop): `dst = StructInit(T { ... })` followed by `drop(old)` of type `T`.
        for (d_idx, after) in insts.iter().enumerate().skip(s_idx + 1) {
            if let MirInst::Drop {
                place: old_place,
                ty: old_ty,
            } = after
                && same_layout(old_ty)
                && old_place != dst_place
                && !place_written_or_dropped_between(insts, s_idx + 1, d_idx, old_place)
                && !place_read_between(insts, s_idx + 1, d_idx, old_place)
                && !reads_inline_borrow(&insts[s_idx..d_idx], old_place, aliases)
            {
                let (preserved_fields, preserved_dup_indices) =
                    find_preserved_fields_and_dups(insts, s_idx, old_place, fields);
                return Some(ReuseCandidate {
                    struct_inst_idx: s_idx,
                    drop_inst_idx: d_idx,
                    old_place: old_place.clone(),
                    struct_name: type_name.clone(),
                    preserved_dup_indices,
                    preserved_fields,
                });
            }
        }

        // Case 2 (Pre-init drop): `drop(old)` of type `T` preceding `dst = StructInit(T { ... })`
        // with no intervening uses of `old`.
        for d_idx in (0..s_idx).rev() {
            if let MirInst::Drop {
                place: old_place,
                ty: old_ty,
            } = &insts[d_idx]
                && same_layout(old_ty)
                && old_place != dst_place
                && !place_written_or_dropped_between(insts, d_idx + 1, s_idx, old_place)
                && !place_read_between(insts, d_idx + 1, s_idx, old_place)
                && !reads_inline_borrow(&insts[d_idx + 1..=s_idx], old_place, aliases)
            {
                let (preserved_fields, preserved_dup_indices) =
                    find_preserved_fields_and_dups(insts, s_idx, old_place, fields);
                return Some(ReuseCandidate {
                    struct_inst_idx: s_idx,
                    drop_inst_idx: d_idx,
                    old_place: old_place.clone(),
                    struct_name: type_name.clone(),
                    preserved_dup_indices,
                    preserved_fields,
                });
            }
        }
    }
    None
}

fn find_preserved_fields_and_dups(
    insts: &[MirInst],
    s_idx: usize,
    old_place: &MirPlace,
    fields: &[(String, MirOperand)],
) -> (Vec<String>, Vec<usize>) {
    let mut preserved_fields = Vec::new();
    for (fname, op) in fields {
        if let MirOperand::Place(MirPlace::Field { base, field }) = op
            && base.as_ref() == old_place
            && field == fname
        {
            preserved_fields.push(fname.clone());
        }
    }

    let mut preserved_dup_indices = Vec::new();
    if !preserved_fields.is_empty() {
        // Scan backwards before `s_idx` for `dup(old.<preserved_field>)`, skipping pure
        // non-mutating scalar/field computations (e.g. `_t = old.val + delta`) so tree
        // updates like `Node { val: n.val + 1, left: n.left, right: n.right }` achieve
        // 100% preserved-field RC elision on the FBIP fast path!
        let mut cursor = s_idx;
        while cursor > 0 {
            cursor -= 1;
            match &insts[cursor] {
                MirInst::Dup {
                    place: MirPlace::Field { base, field },
                    ..
                } if base.as_ref() == old_place
                    && preserved_fields.iter().any(|pf| pf == field) =>
                {
                    preserved_dup_indices.push(cursor);
                }
                MirInst::Assign { place, rvalue, .. }
                    if !places_overlap(place, old_place)
                        && !matches!(
                            rvalue,
                            MirRvalue::Call { .. }
                                | MirRvalue::NumericConvert { .. }
                                | MirRvalue::DropReuse { .. }
                                | MirRvalue::AllocAt { .. }
                        ) =>
                {
                    continue;
                }
                _ => break,
            }
        }
        preserved_dup_indices.reverse();
    }

    (preserved_fields, preserved_dup_indices)
}

fn apply_fbip_rewrite(body: &mut MirCfgBody, bb_idx: usize, cand: ReuseCandidate) {
    let orig_insts = std::mem::take(&mut body.blocks[bb_idx].insts);
    let orig_term = std::mem::replace(
        &mut body.blocks[bb_idx].terminator,
        MirTerminator::Unreachable,
    );

    let MirInst::Assign {
        place: dst_place,
        rvalue:
            MirRvalue::StructInit {
                struct_id,
                type_name,
                fields,
            },
        span,
    } = orig_insts[cand.struct_inst_idx].clone()
    else {
        unreachable!("validated ReuseCandidate must point to StructInit");
    };

    // Allocate reuse token temp `_tR: u64` (non-RC scalar pointer token).
    let tok_temp = TempId(body.temps.len());
    body.temps.push(MirTempInfo {
        id: tok_temp,
        ty: Ty::U64,
        stack_promoted: false,
    });
    let tok_place = MirPlace::Temp(tok_temp);
    let tok_op = MirOperand::Place(tok_place.clone());

    let dup_idx_set: HashSet<usize> = cand.preserved_dup_indices.iter().copied().collect();
    let cow_dups: Vec<MirInst> = cand
        .preserved_dup_indices
        .iter()
        .map(|&i| orig_insts[i].clone())
        .collect();
    // Each preserved RC field dup elided from the fast path counts as an FBIP RC elision!
    body.elided_rc_pairs += cow_dups.len();

    let preserved_set: HashSet<&str> = cand.preserved_fields.iter().map(String::as_str).collect();
    let fast_fields: Vec<(String, MirOperand)> = fields
        .iter()
        .filter(|(fname, _)| !preserved_set.contains(fname.as_str()))
        .cloned()
        .collect();

    // Prefix instructions (before `struct_inst_idx`, skipping hoisted preserved-field dups and any pre-drop)
    let mut prefix_insts = Vec::new();
    for (idx, inst) in orig_insts.iter().enumerate() {
        if idx >= cand.struct_inst_idx {
            break;
        }
        if idx == cand.drop_inst_idx || dup_idx_set.contains(&idx) {
            continue;
        }
        prefix_insts.push(inst.clone());
    }
    // Emit `_tok = drop_reuse(old)` right at the end of the prefix block.
    prefix_insts.push(MirInst::Assign {
        place: tok_place,
        rvalue: MirRvalue::DropReuse {
            place: cand.old_place,
            type_name: cand.struct_name,
        },
        span,
    });

    // Suffix instructions (after `struct_inst_idx`, removing the matched `drop(old)`).
    let mut suffix_insts = Vec::new();
    for (idx, inst) in orig_insts.iter().enumerate().skip(cand.struct_inst_idx + 1) {
        if idx == cand.drop_inst_idx {
            continue;
        }
        suffix_insts.push(inst.clone());
    }

    // Create 3 new CFG blocks: `fbip.fast`, `fbip.cow`, `fbip.merge`.
    let fast_id = BlockId(body.blocks.len());
    let cow_id = BlockId(body.blocks.len() + 1);
    let merge_id = BlockId(body.blocks.len() + 2);

    body.blocks[bb_idx].insts = prefix_insts;
    body.blocks[bb_idx].terminator = MirTerminator::SwitchReuse {
        token: tok_op.clone(),
        reuse_bb: fast_id,
        cow_bb: cow_id,
    };

    // Fast Path (`rc == 1`, unpinned): in-place overwrite of changed fields only, 0 malloc/free!
    let fast_bb = BasicBlock {
        id: fast_id,
        label: "fbip.fast".to_string(),
        insts: vec![MirInst::Assign {
            place: dst_place.clone(),
            rvalue: MirRvalue::AllocAt {
                token: Some(tok_op),
                struct_id,
                type_name: type_name.clone(),
                fields: fast_fields,
                preserved_fields: cand.preserved_fields,
            },
            span,
        }],
        terminator: MirTerminator::Goto { target: merge_id },
    };

    // Slow Path (`rc > 1` or pinned): dup preserved RC fields + fresh CoW allocation!
    let mut cow_insts = cow_dups;
    cow_insts.push(MirInst::Assign {
        place: dst_place,
        rvalue: MirRvalue::AllocAt {
            token: None,
            struct_id,
            type_name,
            fields,
            preserved_fields: Vec::new(),
        },
        span,
    });
    let cow_bb = BasicBlock {
        id: cow_id,
        label: "fbip.cow".to_string(),
        insts: cow_insts,
        terminator: MirTerminator::Goto { target: merge_id },
    };

    let merge_bb = BasicBlock {
        id: merge_id,
        label: "fbip.merge".to_string(),
        insts: suffix_insts,
        terminator: orig_term,
    };

    body.blocks.push(fast_bb);
    body.blocks.push(cow_bb);
    body.blocks.push(merge_bb);
}

fn place_written_or_dropped_between(
    insts: &[MirInst],
    start: usize,
    end: usize,
    target: &MirPlace,
) -> bool {
    for inst in &insts[start..end] {
        match inst {
            MirInst::Assign { place, .. }
            | MirInst::CompoundAssign { place, .. }
            | MirInst::Drop { place, .. }
                if places_overlap(place, target) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn place_read_between(insts: &[MirInst], start: usize, end: usize, target: &MirPlace) -> bool {
    for inst in &insts[start..end] {
        if inst_reads_place(inst, target) {
            return true;
        }
    }
    false
}

/// Reusing `target` would also destroy the value observed by every non-owning copy.
fn reads_inline_borrow(
    insts: &[MirInst],
    target: &MirPlace,
    aliases: &[(MirPlace, MirPlace)],
) -> bool {
    if aliases.is_empty() {
        return false;
    }
    let mut seen = vec![root_place(target)];
    let mut index = 0;
    while let Some(source) = seen.get(index).copied() {
        for (_, alias) in aliases.iter().filter(|(root, _)| root == source) {
            if insts.iter().any(|inst| inst_reads_place(inst, alias)) {
                return true;
            }
            if !seen.contains(&alias) {
                seen.push(alias);
            }
        }
        index += 1;
    }
    false
}

/// Eliminates cancelling `dup(p)` ... `drop(p)` pairs within each basic block when no
/// intervening instruction mutates, frees, or transfers ownership of `p` (or an alias of `p`).
fn run_rc_elision_on_body(
    body: &mut MirCfgBody,
    callee_ownership: &HashMap<String, Vec<ParamOwnership>>,
    structs: &StructFields<'_>,
) {
    for block in 0..body.blocks.len() {
        while let Some((dup_idx, drop_idx)) = find_elidable_rc_pair(
            &body.blocks[block].insts,
            &CallOwnership {
                body,
                structs,
                modes: callee_ownership,
            },
        ) {
            // Remove higher index first so `dup_idx` stays valid.
            body.blocks[block].insts.remove(drop_idx);
            body.blocks[block].insts.remove(dup_idx);
            body.elided_rc_pairs += 1;
        }
    }
}

fn find_elidable_rc_pair(insts: &[MirInst], calls: &CallOwnership<'_>) -> Option<(usize, usize)> {
    for (dup_idx, inst) in insts.iter().enumerate() {
        let MirInst::Dup {
            place: dup_place, ..
        } = inst
        else {
            continue;
        };

        // Track aliases created by `y = dup_place` (e.g. `dup(a); b = a; read(a); drop(a)`).
        // As long as neither `dup_place` nor any alias `y` is mutated, dropped, or consumed
        // before `drop(dup_place)`, the +1/-1 refcount pair nets to 0 and can be elided!
        let mut aliases: Vec<MirPlace> = Vec::new();
        let mut blocked = false;
        // A binding loaded out of another value (`xs = variant_field(h, 0)`, `n = m.next`)
        // borrows transitively from every ancestor in that extraction chain: even if an
        // intermediate temp's RC pair was already elided, dropping or mutating an outer
        // ancestor would free the loaded value, so the pair must stay.
        let sources = collect_borrow_sources(&insts[..dup_idx], dup_place);

        for (j, cur) in insts.iter().enumerate().skip(dup_idx + 1) {
            if !sources.is_empty() && inst_invalidates_borrow_source(cur, &sources) {
                blocked = true;
                break;
            }
            if let MirInst::Drop {
                place: drop_place, ..
            } = cur
                && drop_place == dup_place
            {
                return Some((dup_idx, j));
            }

            // Check if `cur` is a pure alias copy `y = dup_place` (only when `aliases` is empty,
            // i.e., single alias transfer like `dup(a); b = a; ...; drop(a)`).
            if let MirInst::Assign {
                place: lhs,
                rvalue: MirRvalue::Use(MirOperand::Place(rhs)),
                ..
            } = cur
                && rhs == dup_place
                && matches!(lhs, MirPlace::Local { .. } | MirPlace::Temp(_))
                && aliases.is_empty()
            {
                aliases.push(lhs.clone());
                continue;
            }

            if !inst_is_safe_for_rc_elision(cur, dup_place, &aliases, calls) {
                blocked = true;
                break;
            }
        }

        if blocked {
            continue;
        }
    }
    None
}

fn collect_borrow_sources(insts: &[MirInst], target: &MirPlace) -> Vec<MirPlace> {
    let target_root = root_place(target);
    let mut sources: Vec<MirPlace> = Vec::new();
    let mut frontier: Vec<MirPlace> = vec![target_root.clone()];
    for prev in insts.iter().rev() {
        let MirInst::Assign { place, rvalue, .. } = prev else {
            continue;
        };
        let Some(pos) = frontier.iter().position(|f| f == place) else {
            continue;
        };
        frontier.swap_remove(pos);
        let src = match rvalue {
            MirRvalue::VariantField {
                operand: MirOperand::Place(src),
                ..
            }
            | MirRvalue::UnwrapTry(MirOperand::Place(src))
            | MirRvalue::Use(MirOperand::Place(src)) => Some(root_place(src).clone()),
            _ => None,
        };
        if let Some(src) = src
            && src != *target_root
            && !sources.contains(&src)
        {
            sources.push(src.clone());
            frontier.push(src);
        }
        if frontier.is_empty() {
            break;
        }
    }
    sources
}

fn inst_invalidates_borrow_source(inst: &MirInst, sources: &[MirPlace]) -> bool {
    let overlaps_source = |p: &MirPlace| sources.iter().any(|s| places_overlap(p, s));
    match inst {
        MirInst::Drop { place, .. }
        | MirInst::MakeUnique { place, .. }
        | MirInst::CompoundAssign { place, .. } => overlaps_source(place),
        MirInst::ListMove { dst, src, .. } => overlaps_source(dst) || overlaps_source(src),
        MirInst::Assign { place, rvalue, .. } => {
            overlaps_source(place) || rvalue_invalidates_borrow_source(rvalue, sources)
        }
        MirInst::Eval { rvalue, .. } => rvalue_invalidates_borrow_source(rvalue, sources),
        _ => false,
    }
}

fn rvalue_invalidates_borrow_source(rvalue: &MirRvalue, sources: &[MirPlace]) -> bool {
    match rvalue {
        MirRvalue::DropReuse { place, .. } => sources.iter().any(|s| places_overlap(place, s)),
        MirRvalue::Call { callee, args } => {
            if let Some((receiver, method)) = callee.rsplit_once('.')
                && matches!(
                    method,
                    "push" | "pop" | "insert" | "set" | "remove" | "clear"
                )
            {
                if receiver.is_empty() {
                    if args.first().is_some_and(|a| {
                        matches!(&a.operand, MirOperand::Place(p)
                            if sources.iter().any(|s| places_overlap(p, s)))
                    }) {
                        return true;
                    }
                } else if sources.iter().any(|s| callee_names_place(callee, s)) {
                    return true;
                }
            }
            args.iter().any(|a| {
                a.pass_by_mut
                    && matches!(&a.operand, MirOperand::Place(p)
                        if sources.iter().any(|s| places_overlap(p, s)))
            })
        }
        _ => false,
    }
}

fn inst_is_safe_for_rc_elision(
    inst: &MirInst,
    target: &MirPlace,
    aliases: &[MirPlace],
    calls: &CallOwnership<'_>,
) -> bool {
    let touches_tracked =
        |p: &MirPlace| places_overlap(p, target) || aliases.iter().any(|a| places_overlap(p, a));

    match inst {
        MirInst::StorageLive { .. }
        | MirInst::StorageDead { .. }
        | MirInst::ContractCheck { .. }
        | MirInst::DeferCleanup { .. } => true,
        // A pinned buffer is observed by foreign code: never elide RC pairs across the pin.
        MirInst::Dup { place, .. }
        | MirInst::Drop { place, .. }
        | MirInst::MakeUnique { place, .. }
        | MirInst::PromoteAtomic { place, .. }
        | MirInst::FfiPin { place, .. }
        | MirInst::FfiUnpin { place, .. } => !touches_tracked(place),
        MirInst::CompoundAssign { place, .. } => !touches_tracked(place),
        MirInst::ListMove { dst, src, .. } => !touches_tracked(dst) && !touches_tracked(src),
        MirInst::Assign { place, rvalue, .. } => {
            if touches_tracked(place) {
                return false;
            }
            rvalue_is_safe_for_rc_elision(rvalue, target, aliases, calls)
        }
        MirInst::Eval { rvalue, .. } => {
            rvalue_is_safe_for_rc_elision(rvalue, target, aliases, calls)
        }
    }
}

fn rvalue_is_safe_for_rc_elision(
    rvalue: &MirRvalue,
    target: &MirPlace,
    aliases: &[MirPlace],
    calls: &CallOwnership<'_>,
) -> bool {
    let op_touches = |op: &MirOperand| match op {
        MirOperand::Place(p) => {
            places_overlap(p, target) || aliases.iter().any(|a| places_overlap(p, a))
        }
        _ => false,
    };

    match rvalue {
        // Pure scalar/field reads are safe.
        MirRvalue::Unary { .. }
        | MirRvalue::NumericConvert { .. }
        | MirRvalue::FloatUnary { .. }
        | MirRvalue::Binary { .. }
        | MirRvalue::FloatMinMax { .. }
        | MirRvalue::Shift { .. }
        | MirRvalue::StringInterp { .. }
        | MirRvalue::Lambda { .. }
        | MirRvalue::AsyncSpawn(_)
        | MirRvalue::IterNext(_)
        | MirRvalue::VariantTag(_)
        | MirRvalue::VariantField { .. } => true,

        // Storing into a return slot, struct, list, tuple, map, or another variable consumes
        // ownership — block elision if it directly moves a tracked place!
        MirRvalue::Use(op) | MirRvalue::UnwrapTry(op) | MirRvalue::PropagateTry(op) => {
            !op_touches(op)
        }
        MirRvalue::StrAppendOwned { left, .. } => !op_touches(left),
        MirRvalue::StructInit { fields, .. }
        | MirRvalue::StackStructInit { fields, .. }
        | MirRvalue::AllocAt { fields, .. } => fields.iter().all(|(_, op)| !op_touches(op)),
        MirRvalue::ListInit(ops) | MirRvalue::StackListInit(ops) | MirRvalue::TupleInit(ops) => {
            ops.iter().all(|op| !op_touches(op))
        }
        MirRvalue::MapInit(entries) => entries
            .iter()
            .all(|(k, v)| !op_touches(k) && !op_touches(v)),
        MirRvalue::DropReuse { place, .. } => {
            !places_overlap(place, target) && !aliases.iter().any(|a| places_overlap(place, a))
        }

        // Calls are safe ONLY if every tracked place passed is passed to a `Borrowed` (non-mut, non-owned) param!
        MirRvalue::Call { callee, args } => {
            let is_owning_ctor = matches!(callee.as_str(), "Ok" | "Err" | "Some");
            // A builtin method that updates its receiver in place (list `push`, pool `insert`,
            // `set`, `remove`, `clear`) takes no `mut` argument, but its copy-on-write must see
            // the receiver shared while the pair's reference is held. The receiver is the first
            // argument (`.push`) or the binding the callee names (`ys.push`, `o.items.push`).
            if let Some((receiver, method)) = callee.rsplit_once('.')
                && matches!(method, "push" | "insert" | "set" | "remove" | "clear")
            {
                let updates_tracked = if receiver.is_empty() {
                    args.first().is_some_and(|a| op_touches(&a.operand))
                } else {
                    std::iter::once(target)
                        .chain(aliases)
                        .any(|p| callee_names_place(callee, p))
                };
                if updates_tracked {
                    return false;
                }
            }
            let modes = calls.get(callee, args);
            for (i, a) in args.iter().enumerate() {
                if op_touches(&a.operand) {
                    if a.pass_by_mut || is_owning_ctor {
                        return false;
                    }
                    if let Some(m) = modes
                        && m.get(i).copied() != Some(ParamOwnership::Borrowed)
                    {
                        return false;
                    }
                }
            }
            true
        }
    }
}

/// The name a callee spells a binding by: its source name, or `_tN` for a temporary.
fn binding_name(place: &MirPlace) -> Option<String> {
    match place {
        MirPlace::Local { name, .. } => Some(name.clone()),
        MirPlace::Temp(id) => Some(format!("_t{}", id.0)),
        _ => None,
    }
}

/// Whether a builtin method callee spells `place`'s root binding as its receiver
/// (`"c.name.len"` reads `c`), the way [`crate::perceus`] keeps such receivers live.
fn callee_names_place(callee: &str, place: &MirPlace) -> bool {
    let root = callee.split(['.', '[']).next().unwrap_or("");
    !root.is_empty() && binding_name(root_place(place)).is_some_and(|n| n == root)
}

fn places_overlap(a: &MirPlace, b: &MirPlace) -> bool {
    root_place(a) == root_place(b)
}

fn root_place(p: &MirPlace) -> &MirPlace {
    match p {
        MirPlace::Field { base, .. } | MirPlace::Index { base, .. } => root_place(base),
        other => other,
    }
}

/// Whether evaluating `place` reads `target` through an index operand, such as `key` in
/// `values[key.value]`. The root of `place` is not included.
fn index_reads_place(place: &MirPlace, target: &MirPlace) -> bool {
    match place {
        MirPlace::Field { base, .. } => index_reads_place(base, target),
        MirPlace::Index { base, index, .. } => {
            index_reads_place(base, target)
                || matches!(index.as_ref(), MirOperand::Place(p)
                    if places_overlap(p, target) || index_reads_place(p, target))
        }
        _ => false,
    }
}

fn inst_reads_place(inst: &MirInst, target: &MirPlace) -> bool {
    let op_reads = |op: &MirOperand| match op {
        MirOperand::Place(p) => places_overlap(p, target) || index_reads_place(p, target),
        _ => false,
    };
    let rv_reads = |rv: &MirRvalue| match rv {
        MirRvalue::Use(op)
        | MirRvalue::Unary { operand: op, .. }
        | MirRvalue::NumericConvert { operand: op, .. }
        | MirRvalue::FloatUnary { operand: op, .. }
        | MirRvalue::UnwrapTry(op)
        | MirRvalue::PropagateTry(op)
        | MirRvalue::IterNext(op)
        | MirRvalue::VariantTag(op)
        | MirRvalue::VariantField { operand: op, .. } => op_reads(op),
        MirRvalue::Binary { left, right, .. }
        | MirRvalue::FloatMinMax { left, right, .. }
        | MirRvalue::Shift { left, right, .. }
        | MirRvalue::StrAppendOwned { left, right } => op_reads(left) || op_reads(right),
        // A builtin method spells its receiver in the callee (`c.name.len()`), not in `args`.
        MirRvalue::Call { callee, args } => {
            callee_names_place(callee, target) || args.iter().any(|a| op_reads(&a.operand))
        }
        MirRvalue::StructInit { fields, .. } | MirRvalue::StackStructInit { fields, .. } => {
            fields.iter().any(|(_, op)| op_reads(op))
        }
        MirRvalue::AllocAt { token, fields, .. } => {
            token.as_ref().is_some_and(op_reads) || fields.iter().any(|(_, op)| op_reads(op))
        }
        MirRvalue::DropReuse { place, .. } => places_overlap(place, target),
        MirRvalue::ListInit(ops)
        | MirRvalue::StackListInit(ops)
        | MirRvalue::TupleInit(ops)
        | MirRvalue::StringInterp { parts: ops, .. } => ops.iter().any(op_reads),
        MirRvalue::MapInit(entries) => entries.iter().any(|(k, v)| op_reads(k) || op_reads(v)),
        MirRvalue::Lambda { .. } | MirRvalue::AsyncSpawn(_) => false,
    };

    match inst {
        // A destination such as `values[key.value] = v` reads its index operands.
        MirInst::Assign { place, rvalue, .. } => {
            index_reads_place(place, target) || rv_reads(rvalue)
        }
        MirInst::Eval { rvalue, .. } => rv_reads(rvalue),
        MirInst::CompoundAssign { place, operand, .. } => {
            places_overlap(place, target) || index_reads_place(place, target) || op_reads(operand)
        }
        MirInst::Dup { place, .. } => places_overlap(place, target),
        MirInst::ContractCheck {
            operand: Some(operand),
            ..
        } => op_reads(operand),
        _ => false,
    }
}
