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
        let flow = list_uniqueness_flow(&test.cfg, HashSet::new(), &infos);
        remove_redundant_checks(&mut test.cfg, &flow);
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

#[derive(Clone)]
struct FunctionInfo {
    params: Vec<(Binding, bool)>,
    preserves_unique: Vec<bool>,
}

/// The functions and methods of a program, by the names a call can use.
struct FunctionInfos {
    by_name: HashMap<String, FunctionInfo>,
    /// The full name of the only function that ends in `::` and the key; `None` when several do.
    by_suffix: HashMap<String, Option<String>>,
}

impl FunctionInfos {
    fn new(by_name: HashMap<String, FunctionInfo>) -> Self {
        let mut by_suffix = HashMap::new();
        for name in by_name.keys() {
            for (at, _) in name.char_indices() {
                if let Some(suffix) = name[at..].strip_prefix("::") {
                    by_suffix
                        .entry(suffix.to_string())
                        .and_modify(|only| *only = None)
                        .or_insert_with(|| Some(name.clone()));
                }
            }
        }
        Self { by_name, by_suffix }
    }

    /// The function that `callee` names, in full or by an unambiguous last part.
    fn resolve(&self, callee: &str) -> Option<(&str, &FunctionInfo)> {
        let name = if self.by_name.contains_key(callee) {
            callee
        } else {
            self.by_suffix.get(callee)?.as_deref()?
        };
        let (name, info) = self.by_name.get_key_value(name)?;
        Some((name, info))
    }
}

fn function_infos(bodies: &[&mut MirCfgBody]) -> FunctionInfos {
    let by_name = bodies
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
    let mut infos = FunctionInfos::new(by_name);
    loop {
        let mut changed = false;
        for body in bodies {
            let Some(info) = infos.by_name.get(&body.name) else {
                continue;
            };
            let mut next = info.preserves_unique.clone();
            for (index, (binding, is_mut_list)) in info.params.iter().enumerate() {
                if *is_mut_list && !body_preserves_unique_param(body, *binding, &infos) {
                    next[index] = false;
                }
            }
            if next != info.preserves_unique {
                infos.by_name.get_mut(&body.name).unwrap().preserves_unique = next;
                changed = true;
            }
        }
        if !changed {
            return infos;
        }
    }
}

fn body_preserves_unique_param(body: &MirCfgBody, param: Binding, infos: &FunctionInfos) -> bool {
    for block in &body.blocks {
        for inst in &block.insts {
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
    infos: &FunctionInfos,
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
    if crate::contracts::shares_nothing(callee) {
        return true;
    }
    let Some((_, info)) = infos.resolve(callee) else {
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
fn elide_program_list_checks(bodies: &mut [&mut MirCfgBody], infos: &FunctionInfos) {
    let mut entry_unique: HashMap<String, HashSet<Binding>> = HashMap::new();
    let mut flows: Vec<ListFlow> = bodies
        .iter()
        .map(|body| list_uniqueness_flow(body, HashSet::new(), infos))
        .collect();
    loop {
        // Whether every call passes a unique list to the parameter.
        let mut incoming: HashMap<(&str, usize), bool> = HashMap::new();
        for (callee, index, unique) in flows.iter().flat_map(|flow| &flow.calls) {
            *incoming.entry((callee, *index)).or_insert(true) &= unique;
        }
        let mut next: HashMap<String, HashSet<Binding>> = HashMap::new();
        for ((callee, index), unique) in incoming {
            if unique && let Some((binding, true)) = infos.by_name[callee].params.get(index) {
                next.entry(callee.to_string()).or_default().insert(*binding);
            }
        }
        if next == entry_unique {
            break;
        }
        // A flow depends on its body and the bindings unique on entry, and the bodies do not
        // change here: only a body whose entry changed needs a new one.
        for (body, flow) in bodies.iter().zip(&mut flows) {
            let entry = next.get(&body.name);
            if entry != entry_unique.get(&body.name) {
                *flow = list_uniqueness_flow(body, entry.cloned().unwrap_or_default(), infos);
            }
        }
        entry_unique = next;
    }
    for (body, flow) in bodies.iter_mut().zip(&flows) {
        remove_redundant_checks(body, flow);
    }
}

fn remove_redundant_checks(body: &mut MirCfgBody, flow: &ListFlow) {
    for (block, redundant) in body.blocks.iter_mut().zip(&flow.redundant) {
        if redundant.is_empty() {
            continue;
        }
        let mut index = 0;
        block.insts.retain(|_| {
            let remove = redundant.contains(&index);
            index += 1;
            !remove
        });
    }
}

/// Where lists are known to be unique in one body, given the bindings unique on entry.
struct ListFlow {
    /// The instructions of each block that check a list already known to be unique.
    redundant: Vec<HashSet<usize>>,
    /// Each `mut` list argument of a call: the callee's full name, the parameter's position and
    /// whether the list is unique there.
    calls: Vec<(String, usize, bool)>,
}

fn list_uniqueness_flow(
    body: &MirCfgBody,
    initial: HashSet<Binding>,
    infos: &FunctionInfos,
) -> ListFlow {
    let mut redundant = vec![HashSet::new(); body.blocks.len()];
    let mut calls = Vec::new();
    if body.blocks.is_empty() {
        return ListFlow { redundant, calls };
    }
    let mut incoming = vec![None; body.blocks.len()];
    incoming[0] = Some(initial);
    let mut pending = VecDeque::from([BlockId(0)]);
    while let Some(id) = pending.pop_front() {
        let mut unique = incoming[id.0].clone().unwrap();
        for inst in &body.blocks[id.0].insts {
            update_list_uniqueness(inst, &mut unique, infos);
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
    for (block_index, (block, incoming)) in body.blocks.iter().zip(incoming).enumerate() {
        let Some(mut unique) = incoming else {
            continue;
        };
        for (inst_index, inst) in block.insts.iter().enumerate() {
            if let Some((callee, args)) = call_in_inst(inst)
                && args.iter().any(|arg| arg.pass_by_mut)
                && let Some((name, info)) = infos.resolve(callee)
            {
                for (arg_index, arg) in args.iter().enumerate() {
                    if arg.pass_by_mut && matches!(info.params.get(arg_index), Some((_, true))) {
                        let is_unique = matches!(
                            &arg.operand,
                            MirOperand::Place(place)
                                if binding(place).is_some_and(|b| unique.contains(&b))
                        );
                        calls.push((name.to_string(), arg_index, is_unique));
                    }
                }
            }
            if update_list_uniqueness(inst, &mut unique, infos) {
                redundant[block_index].insert(inst_index);
            }
        }
    }
    ListFlow { redundant, calls }
}

/// Returns true if the instruction is a check whose list is already known to be unique.
fn update_list_uniqueness(
    inst: &MirInst,
    unique: &mut HashSet<Binding>,
    infos: &FunctionInfos,
) -> bool {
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
    infos: &FunctionInfos,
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
    if crate::contracts::shares_nothing(callee) {
        return true;
    }
    let Some((_, info)) = infos.resolve(callee) else {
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
        MirPlace::Local { id, .. } => body.locals.by_id(*id).is_some_and(|l| l.stack_promoted),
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
        MirPlace::Local { id, .. } => body.locals.by_id(*id).map(|l| l.ty.clone()).or_else(|| {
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
        Ty::Mut(e) => Ty::Mut(Box::new(sub(e))),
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
