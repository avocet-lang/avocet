//! MVS copy-on-write for in-place updates.
//!
//! A binding holds a value: after `let b = a`, `a.x = 1` changes `a` and never `b`. Perceus lets
//! both bindings share one heap object and counts its references, so an update that writes into
//! the object is sound only while the object is unique. This pass puts a
//! [`MirInst::MakeUnique`] before every update of a field or an element, for each record, tuple
//! or list the update writes into, from the root binding inwards: `o.inner.items[0] = 9` first
//! makes `o` unique, then `o.inner`, then `o.inner.items`. Code generation replaces a shared
//! object with a copy that takes a reference to each child, stores the copy where the object
//! was, and releases the shared object; a unique object is updated in place, so FBIP reuse and
//! in-place loops keep their cost but for a header check.
//!
//! Because the copy goes to the binding that is updated, the other bindings keep the object they
//! saw, and an object never comes to hold a reference to itself: `a.next = Some(a)` copies `a`
//! before the store, so the new `a` points to the old one. Pointer cycles stay impossible.
//!
//! A stack-promoted binding needs no check: escape analysis keeps a value on the stack only when
//! no other binding can see what an update writes (`escape.rs`).

use std::collections::{HashMap, HashSet, VecDeque};

use avocet_hir::{HirStruct, LocalId, Ty};
use avocet_parser::BinaryOp;

use crate::cfg::{BlockId, MirCfgBody, MirInst, MirOperand, MirPlace, MirRvalue, TempId};
use crate::mir::MirProgram;

/// Inserts the [`MirInst::MakeUnique`] instructions of every function, method and test.
pub fn run_make_unique_pass(program: &mut MirProgram) {
    let mut structs = struct_fields(&program.structs);
    structs.extend(struct_fields(&program.imported_structs));
    for f in &mut program.functions {
        insert_make_unique(&mut f.cfg, &structs);
    }
    for imp in &mut program.impls {
        for m in &mut imp.methods {
            insert_make_unique(&mut m.cfg, &structs);
        }
    }
    for t in &mut program.tests {
        insert_make_unique(&mut t.cfg, &structs);
    }
    let mut bodies = Vec::new();
    bodies.extend(
        program
            .functions
            .iter_mut()
            .map(|function| &mut function.cfg),
    );
    for imp in &mut program.impls {
        bodies.extend(imp.methods.iter_mut().map(|method| &mut method.cfg));
    }
    let infos = function_infos(&bodies);
    elide_program_list_checks(&mut bodies, &infos);
    for test in &mut program.tests {
        elide_list_checks(&mut test.cfg, HashSet::new(), &infos);
    }
}

/// Field names and types of each record, with its generic parameter names.
pub(crate) type StructFields<'a> = HashMap<&'a str, (&'a [String], Vec<(&'a str, &'a Ty)>)>;

pub(crate) fn struct_fields(structs: &[HirStruct]) -> StructFields<'_> {
    structs
        .iter()
        .map(|s| {
            let fields = s.fields.iter().map(|f| (f.name.as_str(), &f.ty)).collect();
            (s.name.as_str(), (s.generic_params.as_slice(), fields))
        })
        .collect()
}

fn insert_make_unique(body: &mut MirCfgBody, structs: &StructFields<'_>) {
    let mut blocks = std::mem::take(&mut body.blocks);
    for bb in &mut blocks {
        let mut insts = Vec::with_capacity(bb.insts.len());
        for inst in std::mem::take(&mut bb.insts) {
            let target = match &inst {
                MirInst::Assign { place, .. }
                | MirInst::CompoundAssign { place, .. }
                | MirInst::ListMove { dst: place, .. } => Some(place),
                _ => None,
            };
            if let Some(place) = target
                && !stack_root(body, place)
            {
                for base in containers(place) {
                    let ty = place_ty(body, structs, base).unwrap_or(Ty::Error);
                    insts.push(MirInst::MakeUnique {
                        place: base.clone(),
                        ty,
                    });
                }
            }
            let rvalue = match &inst {
                MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } => Some(rvalue),
                _ => None,
            };
            if let Some(MirRvalue::Call { args, .. }) = rvalue {
                for arg in args.iter().filter(|arg| arg.pass_by_mut) {
                    let MirOperand::Place(place) = &arg.operand else {
                        continue;
                    };
                    // The callee writes into the object that holds a field or element.
                    let mut targets = containers(place).into_iter().cloned().collect::<Vec<_>>();
                    if matches!(place_ty(body, structs, place), Some(Ty::List(_))) {
                        targets.push(place.clone());
                    }
                    for target in targets {
                        if !stack_root(body, &target) {
                            insts.push(MirInst::MakeUnique {
                                ty: place_ty(body, structs, &target).unwrap_or(Ty::Error),
                                place: target,
                            });
                        }
                    }
                }
            }
            insts.push(inst);
        }
        bb.insts = insts;
    }
    body.blocks = blocks;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Binding {
    Local(LocalId),
    Temp(TempId),
}

fn binding(place: &MirPlace) -> Option<Binding> {
    match place {
        MirPlace::Local { id, .. } => Some(Binding::Local(*id)),
        MirPlace::Temp(id) => Some(Binding::Temp(*id)),
        _ => None,
    }
}

/// Native contract lowering keeps a managed entry value alive through the body. A
/// projected value can share a list through an argument other than the one being updated.
fn snapshot_may_share(body: &MirCfgBody, inst: &MirInst) -> bool {
    matches!(
        inst,
        MirInst::Assign { place: MirPlace::Temp(temp), rvalue: MirRvalue::OldSnapshot(_), .. }
            if body.temps.get(temp.0).is_some_and(|temp| crate::needs_rc(&temp.ty))
    )
}

#[derive(Clone)]
struct FunctionInfo {
    params: Vec<(Binding, bool)>,
    preserves_unique: Vec<bool>,
}

fn function_infos(bodies: &[&mut MirCfgBody]) -> HashMap<String, FunctionInfo> {
    let mut infos: HashMap<_, _> = bodies
        .iter()
        .map(|body| {
            let params = body
                .params
                .iter()
                .map(|param| {
                    (
                        Binding::Local(param.local),
                        param.ownership == crate::cfg::ParamOwnership::MutRef
                            && matches!(param.ty, Ty::List(_)),
                    )
                })
                .collect::<Vec<_>>();
            (
                body.name.clone(),
                FunctionInfo {
                    preserves_unique: params.iter().map(|(_, is_mut_list)| *is_mut_list).collect(),
                    params,
                },
            )
        })
        .collect();
    loop {
        let mut changed = false;
        for body in bodies {
            let Some(info) = infos.get(&body.name) else {
                continue;
            };
            let mut next = info.preserves_unique.clone();
            for (index, (binding, is_mut_list)) in info.params.iter().enumerate() {
                if *is_mut_list && !body_preserves_unique_param(body, *binding, &infos) {
                    next[index] = false;
                }
            }
            if next != info.preserves_unique {
                infos.get_mut(&body.name).unwrap().preserves_unique = next;
                changed = true;
            }
        }
        if !changed {
            return infos;
        }
    }
}

fn body_preserves_unique_param(
    body: &MirCfgBody,
    param: Binding,
    infos: &HashMap<String, FunctionInfo>,
) -> bool {
    for block in &body.blocks {
        for inst in &block.insts {
            if snapshot_may_share(body, inst) {
                return false;
            }
            match inst {
                MirInst::Dup { place, .. } | MirInst::Drop { place, .. }
                    if binding(place) == Some(param) =>
                {
                    return false;
                }
                MirInst::Assign { place, rvalue, .. } => {
                    if binding(place) == Some(param)
                        && !matches!(rvalue, MirRvalue::Use(MirOperand::Place(src)) if binding(src) == Some(param))
                    {
                        return false;
                    }
                    if matches!(rvalue, MirRvalue::Use(MirOperand::Place(src)) if binding(src) == Some(param) && binding(place) != Some(param))
                        || rvalue_contains_owned_param(rvalue, param)
                    {
                        return false;
                    }
                    if let MirRvalue::Call { callee, args } = rvalue
                        && !call_preserves_param(callee, args, param, infos)
                    {
                        return false;
                    }
                }
                MirInst::Eval { rvalue, .. } => {
                    if rvalue_contains_owned_param(rvalue, param) {
                        return false;
                    }
                    if let MirRvalue::Call { callee, args } = rvalue
                        && !call_preserves_param(callee, args, param, infos)
                    {
                        return false;
                    }
                }
                MirInst::FfiPin { place, .. } | MirInst::FfiUnpin { place, .. }
                    if binding(place) == Some(param) =>
                {
                    return false;
                }
                _ => {}
            }
        }
        if matches!(
            &block.terminator,
            crate::cfg::MirTerminator::Return {
                value: Some(MirOperand::Place(place))
            } if binding(place) == Some(param)
        ) {
            return false;
        }
    }
    true
}

fn call_preserves_param(
    callee: &str,
    args: &[crate::cfg::MirCfgArg],
    param: Binding,
    infos: &HashMap<String, FunctionInfo>,
) -> bool {
    if [
        ".push",
        ".insert",
        ".remove",
        ".clear",
        ".__pop",
        ".__remove",
    ]
    .iter()
    .any(|suffix| callee.ends_with(suffix))
    {
        return args.first().is_some_and(|arg| {
            arg.pass_by_mut
                && matches!(&arg.operand, MirOperand::Place(place) if binding(place) == Some(param))
        });
    }
    let Some(info) = resolve_function_info(callee, infos) else {
        return false;
    };
    args.iter().enumerate().all(|(index, arg)| {
        !matches!(&arg.operand, MirOperand::Place(place) if binding(place) == Some(param))
            || (arg.pass_by_mut && info.preserves_unique.get(index).copied().unwrap_or(false))
    })
}

fn rvalue_contains_owned_param(rvalue: &MirRvalue, param: Binding) -> bool {
    let contains = |operand: &MirOperand| matches!(operand, MirOperand::Place(place) if binding(place) == Some(param));
    match rvalue {
        MirRvalue::StructInit { fields, .. } | MirRvalue::StackStructInit { fields, .. } => {
            fields.iter().any(|(_, operand)| contains(operand))
        }
        MirRvalue::ListInit(values)
        | MirRvalue::StackListInit(values)
        | MirRvalue::TupleInit(values) => values.iter().any(contains),
        MirRvalue::MapInit(entries) => entries
            .iter()
            .any(|(key, value)| contains(key) || contains(value)),
        MirRvalue::AllocAt { fields, .. } => fields.iter().any(|(_, operand)| contains(operand)),
        _ => false,
    }
}

fn resolve_function_info<'a>(
    callee: &str,
    infos: &'a HashMap<String, FunctionInfo>,
) -> Option<&'a FunctionInfo> {
    infos.get(callee).or_else(|| {
        let suffix = format!("::{callee}");
        let mut matches = infos.iter().filter(|(name, _)| name.ends_with(&suffix));
        let (_, info) = matches.next()?;
        matches.next().is_none().then_some(info)
    })
}

fn resolve_named_info<'a>(
    callee: &str,
    infos: &'a HashMap<String, FunctionInfo>,
) -> Option<(&'a str, &'a FunctionInfo)> {
    if let Some((name, info)) = infos.get_key_value(callee) {
        return Some((name.as_str(), info));
    }
    let suffix = format!("::{callee}");
    let mut matches = infos.iter().filter(|(name, _)| name.ends_with(&suffix));
    let (name, info) = matches.next()?;
    matches.next().is_none().then_some((name.as_str(), info))
}

fn call_in_inst(inst: &MirInst) -> Option<(&str, &[crate::cfg::MirCfgArg])> {
    let rvalue = match inst {
        MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } => rvalue,
        _ => return None,
    };
    match rvalue {
        MirRvalue::Call { callee, args } => Some((callee, args)),
        _ => None,
    }
}

/// Carries proof of uniqueness across CFG edges and direct, ownership-preserving calls.
fn elide_program_list_checks(
    bodies: &mut [&mut MirCfgBody],
    infos: &HashMap<String, FunctionInfo>,
) {
    let mut entry_unique: HashMap<String, HashSet<Binding>> = HashMap::new();
    loop {
        let mut incoming: HashMap<(String, usize), Vec<bool>> = HashMap::new();
        for body in bodies.iter() {
            let initial = entry_unique.get(&body.name).cloned().unwrap_or_default();
            let (_, facts) = list_uniqueness_flow(body, initial, infos, false);
            for (callee, index, unique) in facts {
                incoming.entry((callee, index)).or_default().push(unique);
            }
        }
        let mut next = HashMap::new();
        for ((callee, index), facts) in incoming {
            if !facts.is_empty()
                && facts.iter().all(|fact| *fact)
                && let Some((name, info)) = resolve_named_info(&callee, infos)
                && info
                    .params
                    .get(index)
                    .is_some_and(|(_, is_mut_list)| *is_mut_list)
            {
                next.entry(name.to_string())
                    .or_insert_with(HashSet::new)
                    .insert(info.params[index].0);
            }
        }
        if next == entry_unique {
            break;
        }
        entry_unique = next;
    }
    for body in bodies {
        let initial = entry_unique.get(&body.name).cloned().unwrap_or_default();
        elide_list_checks(body, initial, infos);
    }
}

fn elide_list_checks(
    body: &mut MirCfgBody,
    initial: HashSet<Binding>,
    infos: &HashMap<String, FunctionInfo>,
) {
    let (redundant, _) = list_uniqueness_flow(body, initial, infos, true);
    for (block, redundant) in body.blocks.iter_mut().zip(redundant) {
        let mut index = 0;
        block.insts.retain(|_| {
            let remove = redundant.contains(&index);
            index += 1;
            !remove
        });
    }
}

type RedundantListChecks = Vec<HashSet<usize>>;
type ListCallUniquenessFacts = Vec<(String, usize, bool)>;

fn list_uniqueness_flow(
    body: &MirCfgBody,
    initial: HashSet<Binding>,
    infos: &HashMap<String, FunctionInfo>,
    collect_redundant: bool,
) -> (RedundantListChecks, ListCallUniquenessFacts) {
    if body.blocks.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut incoming = vec![None; body.blocks.len()];
    incoming[0] = Some(initial);
    let mut pending = VecDeque::from([BlockId(0)]);
    while let Some(id) = pending.pop_front() {
        let mut unique = incoming[id.0].clone().unwrap();
        for inst in &body.blocks[id.0].insts {
            update_list_uniqueness(body, inst, &mut unique, infos);
        }
        for successor in body.blocks[id.0].terminator.successors() {
            match &mut incoming[successor.0] {
                Some(previous) => {
                    let len = previous.len();
                    previous.retain(|b| unique.contains(b));
                    if previous.len() != len {
                        pending.push_back(successor);
                    }
                }
                unseen @ None => {
                    *unseen = Some(unique.clone());
                    pending.push_back(successor);
                }
            }
        }
    }
    let mut redundant = vec![HashSet::new(); body.blocks.len()];
    let mut calls = Vec::new();
    for (block_index, (block, incoming)) in body.blocks.iter().zip(incoming).enumerate() {
        if let Some(mut unique) = incoming {
            for (inst_index, inst) in block.insts.iter().enumerate() {
                if !collect_redundant
                    && let Some((callee, args)) = call_in_inst(inst)
                    && let Some((name, info)) = resolve_named_info(callee, infos)
                {
                    for (arg_index, arg) in args.iter().enumerate() {
                        if arg.pass_by_mut
                            && info
                                .params
                                .get(arg_index)
                                .is_some_and(|(_, is_list)| *is_list)
                        {
                            let is_unique = matches!(
                                &arg.operand,
                                MirOperand::Place(place)
                                    if binding(place).is_some_and(|b| unique.contains(&b))
                            );
                            calls.push((name.to_string(), arg_index, is_unique));
                        }
                    }
                }
                if update_list_uniqueness(body, inst, &mut unique, infos) && collect_redundant {
                    redundant[block_index].insert(inst_index);
                }
            }
        }
    }
    (redundant, calls)
}

/// Returns true if the instruction is a check whose list is already known to be unique.
fn update_list_uniqueness(
    body: &MirCfgBody,
    inst: &MirInst,
    unique: &mut HashSet<Binding>,
    infos: &HashMap<String, FunctionInfo>,
) -> bool {
    if snapshot_may_share(body, inst) {
        unique.clear();
    }
    match inst {
        MirInst::MakeUnique {
            place,
            ty: Ty::List(_),
        } => {
            return binding(place).is_some_and(|b| !unique.insert(b));
        }
        MirInst::Dup { place, .. } | MirInst::Drop { place, .. } => {
            if let Some(b) = binding(place) {
                unique.remove(&b);
            }
        }
        MirInst::StorageLive { local, .. } | MirInst::StorageDead { local, .. } => {
            unique.remove(&Binding::Local(*local));
        }
        MirInst::Assign { place, rvalue, .. } => {
            let fresh = match rvalue {
                MirRvalue::ListInit(_) => true,
                MirRvalue::Use(MirOperand::Place(src)) => {
                    binding(src).is_some_and(|b| unique.remove(&b))
                }
                // Calls may share, replace or pin a list. Aggregate construction can store it.
                MirRvalue::Call { callee, .. } if callee.ends_with(".__slice") => {
                    // List slicing copies the selected range into a fresh list. Keep existing
                    // ownership facts and mark the result unique so loops can elide COW checks
                    // on buffers made by `sort_by`.
                    true
                }
                MirRvalue::Call { callee, args } => {
                    if !update_call_uniqueness(callee, args, unique, infos) {
                        unique.clear();
                    }
                    false
                }
                MirRvalue::Binary {
                    op: BinaryOp::Coalesce,
                    ..
                }
                | MirRvalue::AllocAt { .. }
                | MirRvalue::DropReuse { .. }
                | MirRvalue::StructInit { .. }
                | MirRvalue::StackStructInit { .. }
                | MirRvalue::StackListInit(_)
                | MirRvalue::TupleInit(_)
                | MirRvalue::MapInit(_) => {
                    unique.clear();
                    false
                }
                _ => false,
            };
            if let Some(b) = binding(place) {
                unique.remove(&b);
                if fresh {
                    unique.insert(b);
                }
            }
        }
        MirInst::ListMove { dst, .. } => {
            if let Some(b) = binding(dst)
                && !unique.contains(&b)
            {
                unique.clear();
            }
        }
        MirInst::Eval { rvalue, .. } => match rvalue {
            MirRvalue::Call { callee, args } => {
                if !update_call_uniqueness(callee, args, unique, infos) {
                    unique.clear();
                }
            }
            MirRvalue::StructInit { .. }
            | MirRvalue::StackStructInit { .. }
            | MirRvalue::ListInit(_)
            | MirRvalue::StackListInit(_)
            | MirRvalue::TupleInit(_)
            | MirRvalue::MapInit(_) => unique.clear(),
            _ => {}
        },
        MirInst::FfiPin { .. } | MirInst::FfiUnpin { .. } | MirInst::PromoteAtomic { .. } => {
            unique.clear();
        }
        _ => {}
    }
    false
}

/// A built-in list mutation performs COW on its receiver and stores the resulting unique list
/// back to it.
/// Direct user calls keep uniqueness only for mutable parameters whose bodies preserve it.
fn update_call_uniqueness(
    callee: &str,
    args: &[crate::cfg::MirCfgArg],
    unique: &mut HashSet<Binding>,
    infos: &HashMap<String, FunctionInfo>,
) -> bool {
    if [
        ".push",
        ".insert",
        ".remove",
        ".clear",
        ".__pop",
        ".__remove",
    ]
    .iter()
    .any(|suffix| callee.ends_with(suffix))
        && let Some(arg) = args.first()
        && arg.pass_by_mut
        && let MirOperand::Place(receiver) = &arg.operand
        && let Some(binding) = binding(receiver)
    {
        unique.insert(binding);
        return true;
    }
    let Some(info) = resolve_function_info(callee, infos) else {
        return false;
    };
    unique.retain(|known| {
        args.iter().enumerate().all(|(index, arg)| {
            !matches!(&arg.operand, MirOperand::Place(place) if binding(place) == Some(*known))
                || (arg.pass_by_mut && info.preserves_unique.get(index).copied().unwrap_or(false))
        })
    });
    true
}

/// The records, tuples and lists an update of `place` writes into, root first: the bases of its
/// field and index steps. Empty for a plain binding.
fn containers(place: &MirPlace) -> Vec<&MirPlace> {
    let mut out = Vec::new();
    let mut cur = place;
    while let MirPlace::Field { base, .. } | MirPlace::Index { base, .. } = cur {
        out.push(base.as_ref());
        cur = base;
    }
    out.reverse();
    out
}

/// Whether `place` starts at a stack-promoted binding.
fn stack_root(body: &MirCfgBody, place: &MirPlace) -> bool {
    match place {
        MirPlace::Local { id, .. } => body.locals.iter().any(|l| l.id == *id && l.stack_promoted),
        MirPlace::Temp(id) => body.temps.get(id.0).is_some_and(|t| t.stack_promoted),
        MirPlace::Field { base, .. } | MirPlace::Index { base, .. } => stack_root(body, base),
        MirPlace::ReturnSlot => false,
    }
}

/// The type of the value in `place`, if the body's bindings and the records say.
pub(crate) fn place_ty(
    body: &MirCfgBody,
    structs: &StructFields<'_>,
    place: &MirPlace,
) -> Option<Ty> {
    match place {
        MirPlace::Local { id, .. } => body
            .locals
            .iter()
            .find(|l| l.id == *id)
            .map(|l| l.ty.clone())
            .or_else(|| {
                body.params
                    .iter()
                    .find(|p| p.local == *id)
                    .map(|p| p.ty.clone())
            }),
        MirPlace::Temp(id) => body.temps.get(id.0).map(|t| t.ty.clone()),
        MirPlace::ReturnSlot => Some(body.return_type.clone()),
        MirPlace::Index { base, .. } => match place_ty(body, structs, base)? {
            Ty::List(elem) => Some(*elem),
            Ty::Map { value, .. } => Some(*value),
            _ => None,
        },
        MirPlace::Field { base, field } => {
            field_ty(&place_ty(body, structs, base)?, field, structs)
        }
    }
}

pub(crate) fn field_ty(base: &Ty, field: &str, structs: &StructFields<'_>) -> Option<Ty> {
    match base {
        Ty::Tuple(elems) => elems.get(field.parse::<usize>().ok()?).cloned(),
        Ty::Named { name, args } => {
            let (generics, fields) = structs.get(name.as_str())?;
            let (_, ty) = fields.iter().find(|(n, _)| *n == field)?;
            Some(substitute(ty, generics, args))
        }
        _ => None,
    }
}

/// `ty` with each generic parameter of a record replaced by the record's type argument.
fn substitute(ty: &Ty, generics: &[String], args: &[Ty]) -> Ty {
    if generics.is_empty() {
        return ty.clone();
    }
    let sub = |t: &Ty| substitute(t, generics, args);
    match ty {
        Ty::Named { name, args: inner } if inner.is_empty() => generics
            .iter()
            .position(|g| g == name)
            .and_then(|i| args.get(i).cloned())
            .unwrap_or_else(|| ty.clone()),
        Ty::Named { name, args: inner } => Ty::Named {
            name: name.clone(),
            args: inner.iter().map(sub).collect(),
        },
        Ty::List(e) => Ty::List(Box::new(sub(e))),
        Ty::Optional(e) => Ty::Optional(Box::new(sub(e))),
        Ty::Tuple(es) => Ty::Tuple(es.iter().map(sub).collect()),
        Ty::Map { key, value } => Ty::Map {
            key: Box::new(sub(key)),
            value: Box::new(sub(value)),
        },
        Ty::Result { ok, err } => Ty::Result {
            ok: Box::new(sub(ok)),
            err: Box::new(sub(err)),
        },
        Ty::Fn { params, ret } => Ty::Fn {
            params: params.iter().map(sub).collect(),
            ret: Box::new(sub(ret)),
        },
        other => other.clone(),
    }
}
