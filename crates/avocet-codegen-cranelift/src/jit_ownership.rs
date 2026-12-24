use super::{
    AbiParam, AssignOp, BinaryOp, FuncId, FunctionBuilder, FunctionBuilderContext, HirStruct,
    InstBuilder, MemFlags, MirFn, MirInst, MirOperand, MirPlace, MirRvalue, MirTerminator, Module,
    ProgramMeta, RtFuncs, StackSlotData, StackSlotKind, Ty, Type, Value, target_type_name, types,
};
use avocet_diag::ByteSpan;
use avocet_mir::{ContractCheckKind, InvariantPhase, ParamOwnership};
use cranelift_codegen::ir::condcodes::IntCC;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Selects the functions emitted from ownership-annotated CFG MIR.
///
/// The tree-MIR translator emits no reference-count operations, so a heap value must never
/// cross between the two paths in a way that lets one side free what the other still uses.
/// Native CFG functions therefore borrow heap parameters, and call only other native CFG
/// functions or FBIP CFG functions. This is the greatest fixed point: mutually recursive
/// candidates stay selected unless one of them calls an unsupported function.
pub(super) fn owned_cfg_functions(
    candidates: &[(String, FuncId, &MirFn)],
    meta: &ProgramMeta<'_>,
) -> (HashSet<FuncId>, HashMap<String, (FuncId, Ty)>) {
    // An FBIP body is emitted natively, so it may call only imports that follow the native
    // calling convention.
    let fbip: HashSet<usize> = (0..candidates.len())
        .filter(|&idx| {
            (super::use_fbip_cfg_path(candidates[idx].2)
                || super::contracted_fbip_general(candidates[idx].2).is_some())
                && imports_native(&candidates[idx].2.cfg, meta)
        })
        .collect();
    let mut selected: HashSet<usize> = (0..candidates.len())
        .filter(|idx| !fbip.contains(idx))
        .collect();
    let callable =
        |selected: &HashSet<usize>, idx: usize| selected.contains(&idx) || fbip.contains(&idx);
    // Functions of modules compiled earlier that follow the native calling convention.
    let imported: Vec<(String, FuncId, Ty)> = meta
        .imported_native
        .iter()
        .filter(|(name, _)| meta.can_call_native_import(name))
        .filter_map(|(spelling, export)| {
            let ty = &export.return_type;
            // A method of another module's type, by its `method_key`.
            if let Some((type_name, method)) = spelling.split_once("::") {
                let (id, ..) = meta
                    .methods
                    .get(&(type_name.to_string(), method.to_string()))?;
                return Some((spelling.clone(), *id, ty.clone()));
            }
            let (module, name) = spelling.rsplit_once('.')?;
            let id = meta
                .imported_fns
                .get(&(module.to_string(), name.to_string()))?;
            Some((spelling.clone(), *id, ty.clone()))
        })
        .collect();
    loop {
        let callees: HashMap<String, Ty> = (0..candidates.len())
            .filter(|&idx| callable(&selected, idx))
            .map(|idx| {
                (
                    candidates[idx].0.clone(),
                    candidates[idx].2.cfg.return_type.clone(),
                )
            })
            .chain(
                imported
                    .iter()
                    .map(|(name, _, ty)| (name.clone(), ty.clone())),
            )
            .collect();
        let before = selected.len();
        selected.retain(|&idx| use_owned_cfg_path(candidates[idx].2, meta, &callees));
        if selected.len() == before {
            break;
        }
    }
    let callees = (0..candidates.len())
        .filter(|&idx| callable(&selected, idx))
        .map(|idx| {
            let (name, id, f) = &candidates[idx];
            (name.clone(), (*id, f.cfg.return_type.clone()))
        })
        .chain(imported.into_iter().map(|(name, id, ty)| (name, (id, ty))))
        .collect();
    let selected = selected.into_iter().map(|idx| candidates[idx].1).collect();
    (selected, callees)
}

/// Whether every call in `cfg` to a function of another module names one that follows the
/// native calling convention (`ProgramMeta::imported_native`).
fn imports_native(cfg: &avocet_mir::MirCfgBody, meta: &ProgramMeta<'_>) -> bool {
    cfg.blocks.iter().flat_map(|bb| &bb.insts).all(|inst| {
        let (MirInst::Assign {
            rvalue: MirRvalue::Call { callee, .. },
            ..
        }
        | MirInst::Eval {
            rvalue: MirRvalue::Call { callee, .. },
            ..
        }) = inst
        else {
            return true;
        };
        let imported = callee.rsplit_once('.').is_some_and(|(module, name)| {
            meta.imported_fns
                .contains_key(&(module.to_string(), name.to_string()))
        });
        !imported || meta.can_call_native_import(callee)
    })
}

/// Whether every `invariant` of `def` is a condition the native emitter evaluates (see
/// `emit_invariant_condition`): field reads, literals, `-`, `not`, `and`, `or`, `+`, `-`, `*`,
/// comparisons of numbers and `bool`, `==`/`!=` on `str`, and `.len()` of a `str` field.
pub(super) fn native_invariants(def: &HirStruct) -> bool {
    fn supported(expr: &avocet_hir::HirExpr, def: &HirStruct) -> bool {
        use avocet_hir::HirExprKind as K;
        let number = |ty: &Ty| matches!(ty, Ty::I64 | Ty::U64 | Ty::F64);
        let comparable = |ty: &Ty| number(ty) || narrow_int(ty);
        match &expr.kind {
            K::Local(id) => def
                .fields
                .get(id.0)
                .is_some_and(|f| comparable(&f.ty) || matches!(f.ty, Ty::Bool | Ty::Str)),
            K::IntLit(_) | K::BoolLit(_) | K::StringLit(_) => true,
            K::FloatLit(_) => expr.ty == Ty::F64,
            K::Unary { op, operand } => {
                supported(operand, def)
                    && match op {
                        avocet_parser::UnaryOp::Neg => number(&operand.ty),
                        avocet_parser::UnaryOp::Not => operand.ty == Ty::Bool,
                        avocet_parser::UnaryOp::BitNot => operand.ty.is_int(),
                        avocet_parser::UnaryOp::Await => false,
                    }
            }
            K::Binary { op, left, right } => {
                use avocet_parser::BinaryOp as B;
                supported(left, def)
                    && supported(right, def)
                    && left.ty == right.ty
                    && match op {
                        B::And | B::Or => left.ty == Ty::Bool,
                        B::Add | B::Sub | B::Mul => number(&left.ty),
                        B::Eq | B::Ne => {
                            comparable(&left.ty) || matches!(left.ty, Ty::Bool | Ty::Str)
                        }
                        B::Lt | B::Le | B::Gt | B::Ge => comparable(&left.ty),
                        B::BitAnd | B::BitXor | B::BitOr | B::Shl | B::Shr => left.ty.is_int(),
                        B::Div | B::Mod | B::Coalesce => false,
                    }
            }
            K::Field { base, field, .. } => {
                field == "len" && base.ty == Ty::Str && supported(base, def)
            }
            _ => false,
        }
    }
    def.invariants
        .iter()
        .all(|inv| supported(&inv.condition, def))
}

/// The callee name a native body uses for method `method` of type `type_name`. No callee
/// string in CFG MIR contains `::`, so these names never collide with functions.
pub(super) fn method_key(type_name: &str, method: &str) -> String {
    format!("{type_name}::{method}")
}

/// The [`method_key`] of a user method call `.m(recv, ...)` whose receiver is a local or
/// temporary of a non-generic named type, when `known` accepts it.
pub(super) fn user_method_key(
    cfg: &avocet_mir::MirCfgBody,
    callee: &str,
    args: &[avocet_mir::MirCfgArg],
    known: impl Fn(&str) -> bool,
) -> Option<String> {
    let method = callee.strip_prefix('.')?;
    let ty = match &args.first()?.operand {
        MirOperand::Place(MirPlace::Local { id, .. }) => {
            &cfg.locals.iter().find(|l| l.id == *id)?.ty
        }
        MirOperand::Place(MirPlace::Temp(id)) => &cfg.temps.get(id.0)?.ty,
        _ => return None,
    };
    let Ty::Named { name, args } = ty else {
        return None;
    };
    let key = method_key(name, method);
    (args.is_empty() && known(&key)).then_some(key)
}

/// The type a CFG binding holding a value of type `ty` has: every integer of another width
/// is a word, and an empty tuple is `()` (see [`widen_int_types`]).
fn widen(ty: &mut Ty) {
    match ty {
        // `u64` keeps its own formatting and ordering (`__fmt`, `__sorted_u64`).
        Ty::I8 | Ty::I16 | Ty::I32 | Ty::U8 | Ty::U16 | Ty::U32 => *ty = Ty::I64,
        // A narrow scalar list element keeps its type: lists store it at its natural
        // stride, and the element access sign- or zero-extends it into a word.
        Ty::List(elem) if narrow_int(elem) => {}
        Ty::List(elem) | Ty::Optional(elem) => widen_part(elem),
        // An empty tuple is `()`. Narrow scalar elements keep their natural width so
        // Cranelift and LLVM share `ValueLayouts::record_layout` (DESIGN-MEM-006).
        Ty::Tuple(elems) if elems.is_empty() => *ty = Ty::Unit,
        Ty::Tuple(elems) => elems.iter_mut().for_each(|elem| {
            if !narrow_int(elem) {
                widen_part(elem);
            }
        }),
        Ty::Result { ok, err } => {
            widen_part(ok);
            widen_part(err);
        }
        _ => {}
    }
}

/// `ty` as a CFG binding holds it (see [`widen`]).
pub(super) fn widened(ty: &Ty) -> Ty {
    let mut ty = ty.clone();
    widen(&mut ty);
    ty
}

/// A component nothing in the body gives a type (the error side of `let r = Ok(1)`, the
/// element of `none`) never holds a value: type checking refines the binding whenever one
/// reaches it. It is laid out as `()`.
fn widen_part(ty: &mut Ty) {
    if ty.is_error() {
        *ty = Ty::Unit;
    } else {
        widen(ty);
    }
}

/// A synchronous function whose parameters, return value, locals and temporaries are all
/// `i64`, `bool` or `()`. Constants it passes on are literals, which callees only borrow.
/// A `mut` parameter takes the caller's slot address on both paths (`spill_mut_args`).
/// Types the CFG bindings of `cfg` as `i64` wherever they hold an integer of another width,
/// and as `()` wherever they hold an empty tuple (see `prepare_program`).
pub(super) fn widen_int_types(cfg: &mut avocet_mir::MirCfgBody) {
    check_narrow_results(cfg);
    // Preserve narrow C field widths on `ffi.read_field` before widening bindings to `i64`.
    let mut read_field_widths: Vec<(usize, usize, String)> = Vec::new();
    for (b, bb) in cfg.blocks.iter().enumerate() {
        for (i, inst) in bb.insts.iter().enumerate() {
            if let MirInst::Assign {
                place,
                rvalue: MirRvalue::Call { callee, .. },
                ..
            } = inst
                && callee == "ffi.read_field"
                && let Some(ty) = cfg_binding_ty(cfg, place)
                && (narrow_int(&ty) || ty == Ty::Bool)
            {
                read_field_widths.push((b, i, format!("ffi.read_field${ty}")));
            }
        }
    }
    for (b, i, tagged) in read_field_widths {
        if let MirInst::Assign {
            rvalue: MirRvalue::Call { callee, .. },
            ..
        } = &mut cfg.blocks[b].insts[i]
        {
            *callee = tagged;
        }
    }
    widen(&mut cfg.return_type);
    cfg.params.iter_mut().for_each(|p| widen(&mut p.ty));
    cfg.locals.iter_mut().for_each(|l| widen(&mut l.ty));
    cfg.temps.iter_mut().for_each(|t| widen(&mut t.ty));
    // Ownership instructions carry the type of their place; `drop` of a `Result<i32, E>` must
    // release the same box layout that `Ok(...)` allocated for the widened binding.
    for inst in cfg.blocks.iter_mut().flat_map(|bb| bb.insts.iter_mut()) {
        if let MirInst::Dup { ty, .. }
        | MirInst::Drop { ty, .. }
        | MirInst::MakeUnique { ty, .. }
        | MirInst::PromoteAtomic { ty, .. }
        | MirInst::FfiPin { ty, .. }
        | MirInst::FfiUnpin { ty, .. } = inst
        {
            widen(ty);
        }
    }
    // `()` written as an empty tuple literal is the unit constant.
    for inst in cfg.blocks.iter_mut().flat_map(|bb| bb.insts.iter_mut()) {
        if let MirInst::Assign { rvalue, .. } = inst
            && matches!(rvalue, MirRvalue::TupleInit(items) if items.is_empty())
        {
            *rvalue = MirRvalue::Use(MirOperand::ConstUnit);
        }
    }
}

/// Follows each arithmetic result of a sized integer narrower than 64 bits (`+ - * /`, a
/// negation, or a compound assignment) with a conversion of the result to its own type, so
/// that a value outside the type's range raises `E3021` once `widen_int_types` has made every
/// width a 64-bit word. A struct field keeps its declared type in the program metadata and
/// the native translator checks a compound assignment to it there.
fn check_narrow_results(cfg: &mut avocet_mir::MirCfgBody) {
    fn declared_ty(cfg: &avocet_mir::MirCfgBody, place: &MirPlace) -> Option<Ty> {
        match place {
            MirPlace::Field { base, field } => match declared_ty(cfg, base)? {
                Ty::Tuple(elems) => elems.get(field.parse::<usize>().ok()?).cloned(),
                _ => None,
            },
            MirPlace::Index { base, .. } => match declared_ty(cfg, base)? {
                Ty::List(elem) => Some(*elem),
                _ => None,
            },
            _ => cfg_binding_ty(cfg, place),
        }
    }
    let mut checks = Vec::new();
    for (b, bb) in cfg.blocks.iter().enumerate() {
        for (i, inst) in bb.insts.iter().enumerate() {
            let (place, span) = match inst {
                MirInst::Assign {
                    place,
                    rvalue:
                        MirRvalue::Binary {
                            op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div,
                            ..
                        }
                        | MirRvalue::Unary {
                            op: avocet_parser::UnaryOp::Neg,
                            ..
                        },
                    span,
                }
                | MirInst::CompoundAssign {
                    place,
                    op:
                        AssignOp::AddAssign
                        | AssignOp::SubAssign
                        | AssignOp::MulAssign
                        | AssignOp::DivAssign
                        | AssignOp::ModAssign,
                    span,
                    ..
                } => (place, *span),
                _ => continue,
            };
            if let Some(ty) = declared_ty(cfg, place)
                && ty.narrow_int_range().is_some()
            {
                checks.push((b, i, place.clone(), ty, span));
            }
        }
    }
    for (b, i, place, ty, span) in checks.into_iter().rev() {
        let rvalue = MirRvalue::Call {
            callee: ty.to_string(),
            args: vec![avocet_mir::MirCfgArg {
                operand: MirOperand::Place(place.clone()),
                pass_by_mut: false,
            }],
        };
        let check_inst = if matches!(place, MirPlace::Field { .. } | MirPlace::Index { .. }) {
            MirInst::Eval { rvalue, span }
        } else {
            MirInst::Assign {
                place,
                rvalue,
                span,
            }
        };
        cfg.blocks[b].insts.insert(i + 1, check_inst);
    }
}

/// The result type of a numeric conversion call (`f64(n)`, `i32(x)`) on the native path. Every
/// integer width is a 64-bit word there (see `widen_int_types`). Keep `u64` distinct for formatting.
pub(super) fn numeric_cast(callee: &str) -> Option<Ty> {
    match callee {
        "f64" => Some(Ty::F64),
        "f32" => Some(Ty::F32),
        "u64" => Some(Ty::U64),
        "i64" | "i32" | "i16" | "i8" | "u32" | "u16" | "u8" => Some(Ty::I64),
        _ => None,
    }
}

/// Calls `f` on every operand of an instruction or terminator of `cfg` (not on the index
/// operands inside places).
pub(super) fn for_each_operand_mut(
    cfg: &mut avocet_mir::MirCfgBody,
    f: &mut dyn FnMut(&mut MirOperand),
) {
    fn rvalue(rv: &mut MirRvalue, f: &mut dyn FnMut(&mut MirOperand)) {
        match rv {
            MirRvalue::Use(op)
            | MirRvalue::Unary { operand: op, .. }
            | MirRvalue::FloatAbs { operand: op }
            | MirRvalue::UnwrapTry(op)
            | MirRvalue::PropagateTry(op)
            | MirRvalue::VariantTag(op)
            | MirRvalue::VariantField { operand: op, .. }
            | MirRvalue::IterNext(op) => f(op),
            MirRvalue::Binary { left, right, .. }
            | MirRvalue::FloatMinMax { left, right, .. }
            | MirRvalue::Shift { left, right, .. }
            | MirRvalue::StrAppendOwned { left, right } => {
                f(left);
                f(right);
            }
            MirRvalue::Call { args, .. } => args.iter_mut().for_each(|a| f(&mut a.operand)),
            MirRvalue::StructInit { fields, .. } | MirRvalue::StackStructInit { fields, .. } => {
                fields.iter_mut().for_each(|(_, op)| f(op));
            }
            MirRvalue::AllocAt { token, fields, .. } => {
                token.iter_mut().for_each(&mut *f);
                fields.iter_mut().for_each(|(_, op)| f(op));
            }
            MirRvalue::ListInit(ops)
            | MirRvalue::StackListInit(ops)
            | MirRvalue::TupleInit(ops)
            | MirRvalue::StringInterp { parts: ops, .. } => ops.iter_mut().for_each(f),
            MirRvalue::MapInit(entries) => entries.iter_mut().for_each(|(k, v)| {
                f(k);
                f(v);
            }),
            MirRvalue::Lambda { .. }
            | MirRvalue::OldSnapshot(_)
            | MirRvalue::AsyncSpawn(_)
            | MirRvalue::DropReuse { .. } => {}
        }
    }
    for bb in &mut cfg.blocks {
        for inst in &mut bb.insts {
            match inst {
                MirInst::Assign { rvalue: rv, .. } | MirInst::Eval { rvalue: rv, .. } => {
                    rvalue(rv, f);
                }
                MirInst::CompoundAssign { operand, .. } => f(operand),
                MirInst::ContractCheck {
                    operand: Some(op), ..
                } => f(op),
                _ => {}
            }
        }
        match &mut bb.terminator {
            MirTerminator::SwitchBool { cond: op, .. }
            | MirTerminator::SwitchTry { scrutinee: op, .. }
            | MirTerminator::SwitchReuse { token: op, .. }
            | MirTerminator::SwitchMatch { scrutinee: op, .. }
            | MirTerminator::Return { value: Some(op) } => f(op),
            _ => {}
        }
    }
}

/// Gives each concrete generic record in CFG MIR its own layout and scanner key.
/// Tree MIR and public signatures retain the source types.
pub(super) fn specialize_cfg_records(program: &mut avocet_mir::MirProgram) {
    fn specialize(
        ty: &mut Ty,
        templates: &HashMap<String, HirStruct>,
        instances: &mut HashMap<String, HirStruct>,
        depth: usize,
    ) {
        if depth == 8 {
            return;
        }
        let mut visit = |ty: &mut Ty| specialize(ty, templates, instances, depth + 1);
        match ty {
            Ty::List(elem) | Ty::Optional(elem) => visit(elem),
            Ty::Tuple(elems) => elems.iter_mut().for_each(visit),
            Ty::Result { ok, err } => {
                visit(ok);
                visit(err);
            }
            Ty::Map { key, value } => {
                visit(key);
                visit(value);
            }
            Ty::Fn { params, ret } => {
                params.iter_mut().for_each(&mut visit);
                visit(ret);
            }
            Ty::Named { name, args } => {
                let Some(template) = templates.get(name) else {
                    args.iter_mut().for_each(visit);
                    return;
                };
                if args.len() != template.generic_params.len() {
                    return;
                }
                let substitutions = template
                    .generic_params
                    .iter()
                    .cloned()
                    .zip(args.iter().cloned())
                    .collect();
                let instance = ty.to_string();
                if !instances.contains_key(&instance) {
                    let mut def = template.clone();
                    def.generic_params.clear();
                    def.name.clone_from(&instance);
                    // Register recursive references before specializing the fields.
                    instances.insert(instance.clone(), def.clone());
                    for field in &mut def.fields {
                        field.ty = field.ty.substitute(&substitutions);
                        specialize(&mut field.ty, templates, instances, depth + 1);
                    }
                    for invariant in &mut def.invariants {
                        avocet_mir::monomorph::subst_hir_expr(
                            &mut invariant.condition,
                            &substitutions,
                        );
                    }
                    instances.insert(instance.clone(), def);
                }
                *ty = Ty::Named {
                    name: instance,
                    args: Vec::new(),
                };
            }
            _ => {}
        }
    }

    // Another module's generic records (`m.Bag<str>`) are specialized here too: their
    // imported definitions already spell field types the way this module does.
    let templates: HashMap<_, _> = program
        .structs
        .iter()
        .chain(&program.imported_structs)
        .filter(|s| !s.generic_params.is_empty())
        .map(|s| (s.name.clone(), s.clone()))
        .collect();
    if templates.is_empty() {
        return;
    }
    let mut instances = HashMap::new();
    let bodies = program
        .functions
        .iter_mut()
        .chain(program.impls.iter_mut().flat_map(|imp| &mut imp.methods))
        .filter(|f| f.sig.generic_params.is_empty())
        .map(|f| &mut f.cfg)
        .chain(program.tests.iter_mut().map(|t| &mut t.cfg));
    for cfg in bodies {
        let mut visit = |ty: &mut Ty| specialize(ty, &templates, &mut instances, 0);
        visit(&mut cfg.return_type);
        cfg.params.iter_mut().for_each(|p| visit(&mut p.ty));
        cfg.locals.iter_mut().for_each(|l| visit(&mut l.ty));
        cfg.temps.iter_mut().for_each(|t| visit(&mut t.ty));
        let mut blocks = std::mem::take(&mut cfg.blocks);
        for inst in blocks.iter_mut().flat_map(|bb| &mut bb.insts) {
            match inst {
                MirInst::Dup { ty, .. }
                | MirInst::Drop { ty, .. }
                | MirInst::MakeUnique { ty, .. } => {
                    visit(ty);
                }
                MirInst::ContractCheck {
                    kind: ContractCheckKind::Invariant { struct_name, .. },
                    operand: Some(MirOperand::Place(record)),
                    ..
                } if templates.contains_key(struct_name) => {
                    if let Some(Ty::Named { name, args }) = cfg_binding_ty(cfg, record)
                        && args.is_empty()
                    {
                        *struct_name = name;
                    }
                }
                MirInst::Assign { place, rvalue, .. } => {
                    let (record, type_name) = match rvalue {
                        MirRvalue::StructInit { type_name, .. }
                        | MirRvalue::StackStructInit { type_name, .. }
                        | MirRvalue::AllocAt { type_name, .. } => (place, type_name),
                        MirRvalue::DropReuse { place, type_name } => (place, type_name),
                        _ => continue,
                    };
                    if templates.contains_key(type_name)
                        && let Some(Ty::Named { name, args }) = cfg_binding_ty(cfg, record)
                        && args.is_empty()
                    {
                        *type_name = name;
                    }
                }
                _ => {}
            }
        }
        cfg.blocks = blocks;
    }
    let mut instances: Vec<_> = instances.into_values().collect();
    instances.sort_by(|a, b| a.name.cmp(&b.name));
    for mut def in instances {
        def.id = avocet_hir::StructId(program.structs.len());
        program.structs.push(def);
    }
}

fn use_owned_cfg_path(f: &MirFn, meta: &ProgramMeta<'_>, callees: &HashMap<String, Ty>) -> bool {
    (!f.sig.is_async || avocet_mir::codegen_support::native_async_frame_supported(f))
        && cfg_body_supported(&f.cfg, meta, callees, f.sig.is_async)
}

/// Whether an inline `test` body can be emitted natively: it may call every function
/// [`owned_cfg_functions`] selected, and reports a failed `assert` through the trap state.
pub(super) fn use_owned_cfg_test(cfg: &avocet_mir::MirCfgBody, meta: &ProgramMeta<'_>) -> bool {
    let callees: HashMap<String, Ty> = meta
        .cfg_callees
        .iter()
        .map(|(name, (_, ty))| (name.clone(), ty.clone()))
        .collect();
    cfg_body_supported(cfg, meta, &callees, false)
}

/// Restricts general CFG emission to operations with complete native and ownership semantics.
/// The analysed CFG still contains placeholders for pattern bindings and contracts.
/// `callees` maps each function this body may call to its return type.
fn cfg_body_supported(
    cfg: &avocet_mir::MirCfgBody,
    meta: &ProgramMeta<'_>,
    callees: &HashMap<String, Ty>,
    is_async: bool,
) -> bool {
    REJECTIONS.with(|r| r.borrow_mut().remove(&(cfg as *const _ as usize)));
    fn scalar(ty: &Ty) -> bool {
        matches!(ty, Ty::I64 | Ty::U64 | Ty::Bool | Ty::Unit)
    }
    /// A machine word without a heap part: the scalars, `std.time` values and arena handles.
    fn word(ty: &Ty) -> bool {
        scalar(ty) || plain_word(ty)
    }
    /// A plain value without a heap part: the words and `f64`.
    fn value(ty: &Ty) -> bool {
        word(ty) || matches!(ty, Ty::F64 | Ty::F32)
    }
    fn simple_place(place: &MirPlace) -> bool {
        matches!(
            place,
            MirPlace::Local { .. } | MirPlace::Temp(_) | MirPlace::ReturnSlot
        )
    }
    fn place_supported(place: &MirPlace) -> bool {
        match place {
            // A path of fields from a binding or a list element, such as `r.size.x` or
            // `xs[i].name`.
            MirPlace::Field { base, .. } => match base.as_ref() {
                MirPlace::Field { .. } | MirPlace::Index { .. } => place_supported(base),
                other => simple_place(other),
            },
            // `xs[i]`, an element of a list field such as `r.items[i]`, or of an inner list
            // (`xss[i][j]`). Each read checks the selected list before loading.
            MirPlace::Index { base, index, .. } => {
                (simple_place(base)
                    || matches!(**base, MirPlace::Field { .. } | MirPlace::Index { .. })
                        && place_supported(base))
                    && matches!(
                        **index,
                        MirOperand::ConstInt(_)
                            | MirOperand::ConstStr(_)
                            | MirOperand::ConstBool(_)
                            | MirOperand::Place(MirPlace::Local { .. } | MirPlace::Temp(_))
                    )
            }
            _ => simple_place(place),
        }
    }
    fn op_supported(op: &MirOperand) -> bool {
        match op {
            MirOperand::Place(place) => place_supported(place),
            MirOperand::ConstInt(_)
            | MirOperand::ConstU64(_)
            | MirOperand::ConstFloat(_)
            | MirOperand::ConstFloat32(_)
            | MirOperand::ConstBool(_)
            | MirOperand::ConstStr(_)
            | MirOperand::ConstNone
            | MirOperand::ConstUnit => true,
            _ => false,
        }
    }

    let binding_ty = |place: &MirPlace| match place {
        MirPlace::Local { id, .. } => cfg
            .locals
            .iter()
            .find(|l| l.id == *id)
            .map(|l| l.ty.clone()),
        MirPlace::Temp(id) => cfg.temps.get(id.0).map(|t| t.ty.clone()),
        MirPlace::ReturnSlot => Some(cfg.return_type.clone()),
        _ => None,
    };
    // The type of a binding or of a field path from one.
    let path_ty = |place: &MirPlace| {
        let mut path = Vec::new();
        let mut root = place;
        while let MirPlace::Field { base, field } = root {
            path.push(field);
            root = base;
        }
        let mut ty = match root {
            // `p.pts[1].x`: the list may itself be a field path.
            MirPlace::Index { base, .. } => match cfg_place_ty(cfg, meta, base)? {
                Ty::List(elem) => *elem,
                Ty::Map { value, .. } => *value,
                _ => return None,
            },
            _ => binding_ty(root)?,
        };
        for step in path.into_iter().rev() {
            ty = match &ty {
                Ty::Tuple(elems) => elems.get(step.parse::<usize>().ok()?)?.clone(),
                _ => meta.record_slot(&ty, step).map(|(_, fty)| widened(&fty))?,
            };
        }
        Some(ty)
    };
    let operand_ty = |op: &MirOperand| match op {
        MirOperand::Place(MirPlace::Field { base, field }) => {
            let base_ty = path_ty(base)?;
            if arena_id(&base_ty) {
                // `id.index` / `id.generation` unpack the handle's two 32-bit halves.
                matches!(field.as_str(), "index" | "generation").then_some(Ty::I64)
            } else if field == "len" && matches!(base_ty, Ty::Str | Ty::List(_) | Ty::Map { .. }) {
                Some(Ty::I64)
            } else if let Ty::Tuple(elems) = &base_ty {
                elems
                    .get(field.parse::<usize>().ok()?)
                    .map(|ty| if narrow_int(ty) { Ty::I64 } else { ty.clone() })
            } else {
                // A field is read into a binding of the widened type: a narrow integer into a
                // word, as a narrow list element is, and `u8?` into the `i64?` its box holds.
                meta.record_slot(&base_ty, field)
                    .map(|(_, ty)| widened(&ty))
            }
        }
        MirOperand::Place(MirPlace::Index { base, .. }) => match path_ty(base)? {
            // A narrow element is read into a word (`widen_int_types`).
            Ty::List(elem) if narrow_int(&elem) => Some(Ty::I64),
            Ty::List(elem) => Some(*elem),
            Ty::Map { value, .. } => Some(*value),
            _ => None,
        },
        MirOperand::Place(place) => binding_ty(place),
        MirOperand::ConstInt(_) => Some(Ty::I64),
        MirOperand::ConstU64(_) => Some(Ty::U64),
        MirOperand::ConstFloat(_) => Some(Ty::F64),
        MirOperand::ConstFloat32(_) => Some(Ty::F32),
        MirOperand::ConstBool(_) => Some(Ty::Bool),
        MirOperand::ConstStr(_) => Some(Ty::Str),
        MirOperand::ConstUnit => Some(Ty::Unit),
        MirOperand::EnumVariant { name, .. } => Some(Ty::Named {
            name: name.rsplit_once('.')?.0.to_string(),
            args: Vec::new(),
        }),
        _ => None,
    };
    // List elements that are heap boxes released by `avocet_list_drop_boxed`: tuples and
    // records of values and strings, and the 16-byte boxes of optionals and results; and leaf
    // enum boxes, whose sizes differ by variant (`avocet_list_drop_sized`).
    let boxed_elem = |ty: &Ty| {
        native_tuple(meta, ty)
            || matches!(ty, Ty::Named { .. })
                && meta.struct_def(ty).is_none()
                && tagged_variants(meta, ty).is_some()
            || matches!(ty, Ty::Optional(_) | Ty::Result { .. })
                && !super::jit_ffi::is_niche_optional(ty)
                && tagged_variants(meta, ty).is_some()
            || optional_record(meta, ty).is_some()
            || matches!(ty, Ty::Named { args, .. } if args.is_empty())
                && meta
                    .struct_def(ty)
                    .is_some_and(|s| native_record(meta, s, 0))
    };
    // Values a native `Pool<T>` stores and releases (see `pool_release`). Arena slots are
    // one word wide; Id and its niche Optional representation are two words and must not reach
    // `avocet_arena_insert` until the layout-aware storage work is implemented.
    let storable = |ty: &Ty| {
        !arena_id(ty)
            && !matches!(ty, Ty::Optional(inner) if arena_id(inner))
            && (value(ty) || *ty == Ty::Str || boxed_elem(ty))
    };
    let supported_ty = |ty: &Ty| {
        if let Ty::Map { key, value } = ty {
            return map_value_rejection(meta, key, value).is_none();
        }
        pool_elem(ty).is_some_and(|elem| storable(&elem))
            || super::jit_values::drop_symbol(ty).is_some()
            || value(ty)
            || *ty == Ty::Str
            || matches!(ty, Ty::List(elem) if value(elem) || narrow_int(elem) || **elem == Ty::Str || boxed_elem(elem)
                // `[[i64]]`, `[[str]]`: released by `avocet_list_drop_lists`.
                || list_field(elem).is_some())
            || meta
                .struct_def(optional_inner(ty))
                .is_some_and(|s| native_record(meta, s, 0))
            || tagged_variants(meta, ty).is_some()
            || native_tuple(meta, ty)
    };
    // The payload type a `?` or `??` reads out of an optional or `Result` operand.
    let unwrapped_ty = |op: &MirOperand| {
        let ty = operand_ty(op).filter(supported_ty)?;
        match ty {
            Ty::Optional(inner) => Some(*inner),
            Ty::Result { ok, .. } => Some(*ok),
            _ => None,
        }
    };
    // `(tag, arity, payload types)` of an enum constructor callee such as `"Error.Code"`.
    let enum_ctor = |callee: &str| {
        let (enum_name, variant) = callee.rsplit_once('.')?;
        let def = leaf_enum(meta, enum_name)?;
        let (tag, v) = def
            .variants
            .iter()
            .enumerate()
            .find(|(_, v)| v.name == variant)?;
        match &v.kind {
            avocet_hir::HirEnumVariantKind::Unit => Some((tag, Vec::<Option<Ty>>::new())),
            // `None` stands for a type parameter, which any scalar or `str` instantiates, or a
            // payload built from one (`Node<A>`), which the instance's binding type checks.
            avocet_hir::HirEnumVariantKind::Tuple(tys) => Some((
                tag,
                tys.iter()
                    .map(|t| {
                        (!enum_type_param(def, t)
                            && !self_list(def, t)
                            && !generic_enum_payload(meta, def, t)
                            && !mentions_type_param(def, t))
                        .then(|| t.clone())
                    })
                    .collect::<Vec<_>>(),
            )),
            avocet_hir::HirEnumVariantKind::Struct(_) => None,
        }
    };
    // FBIP reuse tokens (`u64`), defined only by `drop_reuse`.
    let reuse_tokens: HashSet<usize> = cfg
        .blocks
        .iter()
        .flat_map(|bb| &bb.insts)
        .filter_map(|inst| match inst {
            MirInst::Assign {
                place: MirPlace::Temp(id),
                rvalue: MirRvalue::DropReuse { .. },
                ..
            } => Some(id.0),
            _ => None,
        })
        .collect();
    // Reuse keeps the old record's memory; the emitter releases its string, list and
    // optional self-record fields (`next: Node?`, through the optional record scanner) when
    // the record is reused. A stack record has a static header, for which
    // `avocet_drop_reuse` returns no token, so its fields are never released.
    let reusable = |type_name: &str| {
        meta.struct_by_name
            .get(type_name)
            .is_some_and(|&id| native_record(meta, &meta.structs[id], 0))
    };
    let token = |op: &MirOperand| matches!(op, MirOperand::Place(MirPlace::Temp(id)) if reuse_tokens.contains(&id.0));
    // Inline `std.par` kernel lambdas (`std.par.map`/`zip_map`/`reduce`): lowered directly into
    // SIMD fast paths, GPU dispatch, or inline loops by `jit_par` without allocating closures.
    let par_lambda_temps: HashSet<usize> = cfg
        .blocks
        .iter()
        .flat_map(|bb| &bb.insts)
        .filter_map(|inst| match inst {
            MirInst::Assign {
                rvalue: MirRvalue::Call { callee, args },
                ..
            }
            | MirInst::Eval {
                rvalue: MirRvalue::Call { callee, args },
                ..
            } if matches!(
                callee.as_str(),
                "std.par.map" | "std.par.zip_map" | "std.par.reduce"
            ) =>
            {
                let kernel_idx = if callee == "std.par.map" { 1 } else { 2 };
                match args.get(kernel_idx).map(|a| &a.operand) {
                    Some(MirOperand::Place(MirPlace::Temp(id))) => Some(id.0),
                    _ => None,
                }
            }
            _ => None,
        })
        .collect();
    let special_temps: HashSet<usize> = reuse_tokens.union(&par_lambda_temps).copied().collect();
    // Heap parameters are borrowed, or `owned` when Perceus promoted an FBIP update: the body
    // then consumes the argument, and callers pass a reference of their own
    // (`ProgramMeta::owned_params`). `requires`/`ensures` run in a native contract wrapper
    // (`jit_contracts::compile_contract_wrapper`); Perceus keeps the arguments of an `ensures`
    // borrowed.
    if !supported_ty(&cfg.return_type)
        || cfg.params.iter().any(|p| !supported_ty(&p.ty))
        || cfg.params.iter().any(|p| {
            !value(&p.ty)
                && if p.is_mut {
                    p.ownership != ParamOwnership::MutRef
                } else {
                    !matches!(
                        p.ownership,
                        ParamOwnership::Borrowed | ParamOwnership::Owned
                    )
                }
        })
        || cfg.locals.iter().any(|l| !supported_ty(&l.ty))
        || cfg
            .temps
            .iter()
            .any(|t| !supported_ty(&t.ty) && !special_temps.contains(&t.id.0))
    {
        if let Some((what, span)) = unsupported_binding(cfg, meta, &supported_ty, &special_temps) {
            record_rejection(cfg, what, span);
        }
        return false;
    }
    // Bindings that may hold a stack-promoted list: its definition, and every binding a
    // stack list moves into.
    let stack_lists = {
        let mut set: HashSet<String> = HashSet::new();
        loop {
            let before = set.len();
            for inst in cfg.blocks.iter().flat_map(|bb| &bb.insts) {
                if let MirInst::Assign { place, rvalue, .. } = inst {
                    let holds = match rvalue {
                        MirRvalue::StackListInit(_) => true,
                        MirRvalue::Use(MirOperand::Place(src)) => set.contains(&format!("{src:?}")),
                        _ => false,
                    };
                    if holds {
                        set.insert(format!("{place:?}"));
                    }
                }
            }
            if set.len() == before {
                break set;
            }
        }
    };
    // Bindings that may hold a stack-promoted record, which releases none of its fields.
    let stack_records: HashSet<String> = cfg
        .blocks
        .iter()
        .flat_map(|bb| &bb.insts)
        .filter_map(|inst| match inst {
            MirInst::Assign {
                place,
                rvalue: MirRvalue::StackStructInit { .. },
                ..
            } => Some(place),
            _ => None,
        })
        .flat_map(|place| {
            let mut set = vec![format!("{place:?}")];
            // Every binding a stack record moves into.
            let mut changed = true;
            while changed {
                changed = false;
                for inst in cfg.blocks.iter().flat_map(|bb| &bb.insts) {
                    if let MirInst::Assign {
                        place: dst,
                        rvalue: MirRvalue::Use(MirOperand::Place(src)),
                        ..
                    } = inst
                    {
                        let (src, dst) = (format!("{src:?}"), format!("{dst:?}"));
                        if set.contains(&src) && !set.contains(&dst) {
                            set.push(dst);
                            changed = true;
                        }
                    }
                }
            }
            set
        })
        .collect();
    // CFG MIR evaluates both operands of `and`/`or` before combining them. That matches the
    // source only when evaluating the right operand early cannot be observed: no output, no
    // user call (which may trap on a contract) and no in-place list mutation.
    let eager_logic_ok = !cfg.blocks.iter().flat_map(|bb| &bb.insts).any(|inst| {
        matches!(
            inst,
            MirInst::Assign { rvalue: MirRvalue::Call { callee, .. }, .. }
                | MirInst::Eval { rvalue: MirRvalue::Call { callee, .. }, .. }
                if matches!(callee.as_str(), "$print" | "$println") || callees.contains_key(callee) || callee.ends_with(".push")
        )
    });
    // A `mut` argument is a local the emitter passes by address (`spill_mut_args`).
    let arg_supported = |arg: &avocet_mir::MirCfgArg| {
        if arg.pass_by_mut {
            matches!(arg.operand, MirOperand::Place(MirPlace::Local { .. }))
        } else {
            op_supported(&arg.operand)
        }
    };
    let call_supported = |callee: &str, args: &[avocet_mir::MirCfgArg], discarded: bool| {
        if let Some(ty) = callee
            .strip_prefix("$numeric_clamp:")
            .and_then(Ty::from_primitive_name)
        {
            return !discarded
                && matches!(args, [x, lo, hi]
                    if [x, lo, hi].iter().all(|arg| op_supported(&arg.operand)
                        && operand_ty(&arg.operand).is_some_and(|actual| actual == ty || actual == widened(&ty))));
        }
        let ffi_args: Vec<Option<Ty>> = args
            .iter()
            .map(|a| {
                (!matches!(a.operand, MirOperand::ConstNone))
                    .then(|| operand_ty(&a.operand))
                    .flatten()
                    .or_else(|| (!matches!(a.operand, MirOperand::ConstNone)).then_some(Ty::Error))
            })
            .collect();
        if let Some(ok) = super::jit_ffi::native_ffi_call(&meta.foreign_fns, callee, &ffi_args) {
            if callee == "ffi.addr_of" {
                return ok
                    && matches!(args, [arg]
                        if matches!(arg.operand, MirOperand::Place(MirPlace::Local { .. }))
                            && operand_ty(&arg.operand).is_some_and(|ty| value(&ty)));
            }
            if callee == "ffi.read_field" || callee.starts_with("ffi.read_field$") {
                return ok
                    && matches!(args, [base, offset]
                        if !base.pass_by_mut
                            && op_supported(&base.operand)
                            && matches!(offset.operand, MirOperand::ConstInt(_)));
            }
            // A `mut` argument is a list local that C writes in place (D4).
            return ok
                && args.iter().all(|a| {
                    if a.pass_by_mut {
                        matches!(a.operand, MirOperand::Place(MirPlace::Local { .. }))
                            && matches!(operand_ty(&a.operand), Some(Ty::List(_)))
                    } else {
                        matches!(a.operand, MirOperand::ConstNone) || op_supported(&a.operand)
                    }
                });
        }
        if super::jit_py::module_call(callee).is_some() {
            return args.iter().all(|arg| {
                arg_supported(arg)
                    && operand_ty(&arg.operand)
                        .is_some_and(|ty| super::jit_py::argument_supported(&ty))
            });
        }
        if matches!(callee, "py.available" | "py.free_threaded" | "py.version") {
            return args.is_empty();
        }
        if matches!(callee, "py.as_buffer" | "py.as_writable_buffer") {
            return matches!(args, [arg, kind] if arg_supported(arg) && arg_supported(kind));
        }
        if matches!(
            callee,
            "py.to_dlpack" | "py.from_dlpack" | "py.dlpack_to_list"
        ) {
            return matches!(args, [arg] if arg_supported(arg));
        }
        if let Some(receiver) = args.first().and_then(|arg| operand_ty(&arg.operand))
            && super::jit_py::method(&receiver, callee).is_some()
        {
            return args.iter().all(arg_supported);
        }
        if matches!(callee, "std.par.map" | "std.par.zip_map" | "std.par.reduce") {
            let expected = if callee == "std.par.map" { 2 } else { 3 };
            return !discarded
                && args.len() == expected
                && args[..expected - 1]
                    .iter()
                    .all(|a| !a.pass_by_mut && op_supported(&a.operand))
                && matches!(
                    args[expected - 1].operand,
                    MirOperand::Place(MirPlace::Temp(id)) if par_lambda_temps.contains(&id.0)
                );
        }
        if let Some(target) = super::jit_values::closure_target(callee) {
            return callees.contains_key(target)
                && args.iter().all(|arg| {
                    !arg.pass_by_mut
                        && operand_ty(&arg.operand).is_some_and(|ty| {
                            super::jit_values::value_kind(&ty).is_some()
                                || released_capture(meta, &ty)
                        })
                });
        }
        if callee == "value.__map_get" {
            return matches!(args, [map, key] if args.iter().all(arg_supported)
                && matches!(operand_ty(&map.operand), Some(Ty::Map { key: k, .. }) if operand_ty(&key.operand).as_ref() == Some(k.as_ref())));
        }
        if callee == "value.__invoke" {
            return matches!(args, [value, rest @ ..] if args.iter().all(|arg| !arg.pass_by_mut && arg_supported(arg))
                && matches!(operand_ty(&value.operand), Some(Ty::Fn { params, .. }) if params.len() == rest.len()));
        }
        if let Some((kind, target)) = super::jit_task::closure_call(callee) {
            return callees.get(target).is_some_and(|ret| {
                kind != "timeout" || super::jit_task::timeout_variant(meta, ret).is_some()
            }) && args.iter().all(arg_supported)
                && (kind == "scope"
                    || args.iter().skip(1).all(|arg| {
                        operand_ty(&arg.operand).is_some_and(|ty| {
                            super::jit_task::promotable(meta, &ty, 0)
                                && !matches!(ty, Ty::F32 | Ty::F64)
                        })
                    }));
        }
        if matches!(callee, "task.__await" | "task.__cancel") {
            return matches!(args, [arg] if arg_supported(arg));
        }
        if is_async && callee == "task.sleep_ms" {
            return discarded
                && matches!(args, [arg] if arg_supported(arg)
                    && operand_ty(&arg.operand) == Some(Ty::I64));
        }
        if is_async && callee == "task.is_cancelled" {
            return args.is_empty();
        }
        if matches!(callee, "$print" | "$println") {
            return matches!(args, [arg]
                if op_supported(&arg.operand)
                    && matches!(operand_ty(&arg.operand), Some(Ty::Str | Ty::I64 | Ty::F64 | Ty::F32 | Ty::Bool)));
        }
        // `Pool.new<T>()` / `Pool.with_capacity<T>(n)` allocate a pool that owns its values.
        if pool_ctor(callee).is_some() {
            return !discarded
                && args.iter().all(|arg| {
                    !arg.pass_by_mut
                        && op_supported(&arg.operand)
                        && operand_ty(&arg.operand) == Some(Ty::I64)
                });
        }
        if super::jit_json::runtime_symbol(callee).is_some() {
            return matches!(args, [arg] if !arg.pass_by_mut && op_supported(&arg.operand));
        }
        if super::jit_values::is_native_handle_call(callee) {
            return native_sys_call(callee).is_some()
                && args
                    .iter()
                    .all(|arg| !arg.pass_by_mut && op_supported(&arg.operand));
        }
        // The runtime borrows its arguments and returns a fresh box or string.
        if native_sys_call(callee).is_some() {
            return args.iter().all(|arg| {
                !arg.pass_by_mut
                    && op_supported(&arg.operand)
                    && operand_ty(&arg.operand).is_some_and(|ty| value(&ty) || ty == Ty::Str)
            });
        }
        if numeric_cast(callee).is_some() {
            return matches!(args, [arg]
                    if !arg.pass_by_mut
                        && op_supported(&arg.operand)
                        && matches!(operand_ty(&arg.operand), Some(Ty::I64 | Ty::U64 | Ty::F64 | Ty::F32)));
        }
        if let Some((_, payloads)) = enum_ctor(callee) {
            // Perceus treats the arguments as borrowed; the emitter duplicates heap payloads.
            return !discarded
                && args.len() == payloads.len()
                && args.iter().zip(&payloads).all(|(arg, ty)| {
                    !arg.pass_by_mut
                        && op_supported(&arg.operand)
                        && match (operand_ty(&arg.operand), ty) {
                            (Some(actual), Some(ty)) => actual == *ty || actual == Ty::I64 && narrow_int(ty),
                            (Some(actual), None) => {
                                boxed_payload(meta, &actual)
                                    || matches!(&actual, Ty::List(elem) if tagged_variants(meta, elem).is_some())
                            }
                            (None, Some(ty)) => {
                                matches!(arg.operand, MirOperand::ConstNone)
                                    && matches!(ty, Ty::Optional(_))
                            }
                            (None, None) => false,
                        }
                });
        }
        if let Some(key) = user_method_key(cfg, callee, args, |k| callees.contains_key(k)) {
            return callees
                .get(&key)
                .is_some_and(|ret| !discarded || value(ret))
                && args.iter().all(arg_supported);
        }
        if !callees.contains_key(callee) {
            let Some((method, receiver, rest)) = method_call(cfg, meta, callee, args) else {
                return false;
            };
            let Some(recv_ty) = operand_ty(&receiver.operand) else {
                return false;
            };
            let Some((kind, params, ret)) = native_method(&recv_ty, method) else {
                return false;
            };
            // `push` grows the list in place, which a stack-promoted list cannot do.
            // `push` grows the list object in place, so a list in a record field may grow too.
            // A pool also changes in place: its `mut` receiver passes the pool itself.
            let receiver_ok = match kind {
                NativeMethod::ListPush => match &receiver.operand {
                    MirOperand::Place(place @ MirPlace::Local { .. }) => {
                        !stack_lists.contains(&format!("{place:?}"))
                    }
                    // A list in a record field or list element (`o[0].items`, `xss[0]`), which
                    // copy-on-write made unique first.
                    MirOperand::Place(
                        place @ (MirPlace::Field { .. } | MirPlace::Index { .. }),
                    ) => {
                        let root = cow_root(place);
                        place_supported(place)
                            && matches!(root, MirPlace::Local { .. })
                            && (matches!(place, MirPlace::Field { .. }) && place_root_local(place)
                                || !stack_records.contains(&format!("{root:?}"))
                                    && !stack_lists.contains(&format!("{root:?}")))
                    }
                    _ => false,
                },
                NativeMethod::ListInsert => match &receiver.operand {
                    MirOperand::Place(place @ MirPlace::Local { .. }) => {
                        !stack_lists.contains(&format!("{place:?}"))
                    }
                    MirOperand::Place(
                        place @ (MirPlace::Field { .. } | MirPlace::Index { .. }),
                    ) => {
                        let root = cow_root(place);
                        place_supported(place)
                            && matches!(root, MirPlace::Local { .. })
                            && (matches!(place, MirPlace::Field { .. }) && place_root_local(place)
                                || !stack_records.contains(&format!("{root:?}"))
                                    && !stack_lists.contains(&format!("{root:?}")))
                    }
                    _ => false,
                },
                NativeMethod::ListPop | NativeMethod::ListRemove | NativeMethod::ListClear => {
                    op_supported(&receiver.operand)
                }
                NativeMethod::Arena(_) => {
                    matches!(&receiver.operand, MirOperand::Place(place) if simple_place(place))
                }
                NativeMethod::MapRemove => {
                    matches!(&receiver.operand, MirOperand::Place(place) if simple_place(place))
                }
                _ => !receiver.pass_by_mut && op_supported(&receiver.operand),
            };
            let elem = match &recv_ty {
                // A narrow element is passed as a word (`widen_int_types`).
                Ty::List(elem) if narrow_int(elem) => Some(Ty::I64),
                Ty::List(elem) => Some(elem.as_ref().clone()),
                _ => pool_elem(&recv_ty),
            };
            // `d.div(n)` traps on a zero divisor, which the native path does not lower.
            let divisor_ok = kind != NativeMethod::Sys(SysOp::DivBy)
                || matches!(rest, [arg] if matches!(&arg.operand,
                    MirOperand::ConstInt(raw) if super::parse_int_literal(raw)
                        .is_ok_and(|d| d != 0 && d != -1)));
            return receiver_ok
                && divisor_ok
                && (!discarded || value(&ret))
                && rest.len() == params.len()
                && rest.iter().zip(params).all(|(arg, param)| {
                    let expected = match param {
                        MethodArg::Str => Some(Ty::Str),
                        MethodArg::Int => Some(Ty::I64),
                        MethodArg::MapKey => match &recv_ty {
                            Ty::Map { key, .. } => Some(key.as_ref().clone()),
                            _ => None,
                        },
                        MethodArg::Element => elem.clone(),
                        MethodArg::Same => Some(recv_ty.clone()),
                        MethodArg::Duration => Some(time_ty(DURATION)),
                        MethodArg::Id => elem.clone().map(|t| Ty::Named {
                            name: super::jit_core::ARENA_ID.to_string(),
                            args: vec![t],
                        }),
                    };
                    // `none` is the null element of an optional list.
                    let none_elem = matches!(arg.operand, MirOperand::ConstNone)
                        && matches!(expected, Some(Ty::Optional(_)));
                    !arg.pass_by_mut
                        && op_supported(&arg.operand)
                        && (operand_ty(&arg.operand) == expected || none_elem)
                });
        }
        // A discarded heap result would have no owner to release it.
        callees
            .get(callee)
            .is_some_and(|ret| !discarded || value(ret))
            && args.iter().all(arg_supported)
    };

    // A stack site owns one frame slot, which a loop overwrites on every iteration.
    let allow_stack = cfg.blocks.len() == 1 || stack_values_stay_in_block(cfg);
    let mut owned_definitions = HashSet::new();
    // Reassignments such as `cur = m.next` in a loop over an optional chain: Perceus dups the
    // field earlier in the block (and drops the old value), so the binding owns what it takes.
    let duped_field_moves: HashSet<*const MirInst> = cfg
        .blocks
        .iter()
        .flat_map(|bb| {
            bb.insts.iter().enumerate().filter_map(|(i, inst)| match inst {
                MirInst::Assign {
                    place: MirPlace::Local { .. },
                    rvalue: MirRvalue::Use(MirOperand::Place(src @ MirPlace::Field { .. })),
                    ..
                } if bb.insts[..i].iter().any(|prev| {
                    matches!(prev, MirInst::Dup { place, .. } if format!("{place:?}") == format!("{src:?}"))
                }) =>
                {
                    Some(inst as *const MirInst)
                }
                _ => None,
            })
        })
        .collect();
    let struct_supported = |name: &str, fields: &[(String, MirOperand)]| {
        // A struct variant (`Shape.Rect { w: 1, h: 2 }`) builds a tagged box that owns the
        // field values, as a record does.
        if let Some((_, def, slots)) = struct_variant(meta, name) {
            return fields.len() == slots.len()
                && fields.iter().all(|(field, op)| {
                    op_supported(op)
                        && slots.iter().find(|s| s.name == *field).is_some_and(|slot| {
                            match operand_ty(op) {
                                Some(actual) if enum_type_param(def, &slot.ty) => {
                                    leaf_payload(&actual)
                                }
                                Some(actual) => actual == slot.ty,
                                None => {
                                    matches!(op, MirOperand::ConstNone)
                                        && matches!(slot.ty, Ty::Optional(_))
                                }
                            }
                        })
                });
        }
        meta.struct_by_name.get(name).is_some_and(|&id| {
            native_invariants(&meta.structs[id])
                && fields.len() == meta.structs[id].fields.len()
                && fields.iter().all(|(_, op)| op_supported(op))
        })
    };
    cfg.blocks.iter().all(|bb| {
        bb.insts.iter().all(|inst| {
        let ok__ = match inst {
            MirInst::ListMove { dst, src, dst_index, src_index, .. } => {
                matches!(dst, MirPlace::Local { .. } | MirPlace::Temp(_))
                    && matches!(src, MirPlace::Local { .. } | MirPlace::Temp(_))
                    && matches!(binding_ty(dst), Some(Ty::List(elem)) if avocet_mir::needs_rc(&elem))
                    && binding_ty(dst) == binding_ty(src)
                    && matches!(operand_ty(dst_index), Some(Ty::I64))
                    && matches!(operand_ty(src_index), Some(Ty::I64))
                    && op_supported(dst_index)
                    && op_supported(src_index)
            }
            MirInst::StorageLive { .. }
            | MirInst::StorageDead { .. }
            | MirInst::ContractCheck {
                kind: ContractCheckKind::Requires | ContractCheckKind::Ensures,
                ..
            } => true,
            MirInst::ContractCheck {
                kind: ContractCheckKind::Assert,
                operand: Some(condition),
                ..
            } => op_supported(condition) && operand_ty(condition) == Some(Ty::Bool),
            // The tree translator checks `invariant` where a value is built or a field is
            // assigned; it does not check parameters on entry or values on exit.
            MirInst::ContractCheck {
                kind:
                    ContractCheckKind::Invariant {
                        phase: InvariantPhase::Entry | InvariantPhase::Exit,
                        ..
                    },
                ..
            } => true,
            MirInst::ContractCheck {
                kind:
                    ContractCheckKind::Invariant {
                        struct_name,
                        phase: InvariantPhase::Construct,
                    },
                target: Some(target),
                ..
            } => {
                target.starts_with("_t")
                    && meta
                        .struct_by_name
                        .get(struct_name)
                        .is_some_and(|&id| native_invariants(&meta.structs[id]))
            }
            // After a field assignment the changed record is checked in place, as the tree
            // translator does.
            MirInst::ContractCheck {
                kind:
                    ContractCheckKind::Invariant {
                        struct_name,
                        phase: InvariantPhase::FieldAssign,
                    },
                target: Some(_),
                operand: Some(MirOperand::Place(record)),
                site: Some(_),
                ..
            } => {
                place_supported(record) && path_ty(record)
                    .is_some_and(|ty| target_type_name(&ty) == *struct_name)
                    && meta
                        .struct_by_name
                        .get(struct_name)
                        .is_some_and(|&id| native_invariants(&meta.structs[id]))
            }
            MirInst::Drop { place, .. }
            | MirInst::Dup { place, .. }
            | MirInst::FfiPin { place, .. }
            | MirInst::FfiUnpin { place, .. } => place_supported(place),
            MirInst::PromoteAtomic { place, ty, .. } =>
                place_supported(place) && super::jit_task::promotable(meta, ty, 0),
            // MVS copy-on-write of a record, tuple, list or pool binding before an update writes
            // into it (`jit_cow`).
            MirInst::MakeUnique { place, .. } => match place {
                MirPlace::Local { .. } | MirPlace::Temp(_) => binding_ty(place)
                    .is_some_and(|ty| supported_ty(&ty) && super::jit_cow::copyable(meta, &ty)),
                // A record or list inside a heap record or list element, such as `o.inner` or
                // `xs[0]`: its copy is written back into the (already unique) container.
                MirPlace::Field { .. } | MirPlace::Index { .. } => {
                    let root = cow_root(place);
                    place_supported(place)
                        && matches!(root, MirPlace::Local { .. })
                        && !stack_records.contains(&format!("{root:?}"))
                        && !stack_lists.contains(&format!("{root:?}"))
                        && operand_ty(&MirOperand::Place(place.clone())).is_some_and(|ty| {
                            supported_ty(&ty) && super::jit_cow::copyable(meta, &ty)
                        })
                }
                MirPlace::ReturnSlot => false,
            },
            // CFG MIR lowers each `defer` body inline after this marker.
            MirInst::DeferCleanup { .. } => true,
            // Fields of a heap record change in place, as in the tree translator. A heap field
            // takes a value Perceus made owned (from a binding: string literals are shared
            // constants) and releases the one it displaces; escape analysis keeps a record that
            // takes one on the heap, whose release reaches it.
            MirInst::Assign {
                place: place @ MirPlace::Field { base, .. },
                rvalue: MirRvalue::Use(op),
                ..
            } => {
                let field_ty = operand_ty(&MirOperand::Place(place.clone()));
                // `a.x`, or a path into a heap container such as `o.inner.x` or `xs[0].x`,
                // which copy-on-write made unique first.
                let root = cow_root(base);
                let nested = !matches!(**base, MirPlace::Local { .. });
                let heap_root = !stack_records.contains(&format!("{root:?}"))
                    && !stack_lists.contains(&format!("{root:?}"));
                let is_none_opt = matches!(op, MirOperand::ConstNone)
                    && matches!(field_ty, Some(Ty::Optional(_)));
                matches!(root, MirPlace::Local { .. })
                    && (!nested || place_supported(place) && heap_root)
                    && operand_ty(&MirOperand::Place((**base).clone()))
                        .is_some_and(|ty| record_ty(meta, &ty))
                    && field_ty.as_ref().is_some_and(|ty| {
                        value(ty)
                            || supported_ty(ty)
                                // String literals are immortal constants (`StaticConst`); `none`
                                // is the null optional.
                                && (matches!(op, MirOperand::Place(_))
                                    || matches!(op, MirOperand::ConstStr(_)) && *ty == Ty::Str
                                    || is_none_opt)
                                && heap_root
                    })
                    && (operand_ty(op) == field_ty || is_none_opt)
                    && op_supported(op)
            }
            // Elements of a list change in place after the CFG bounds check. A heap element
            // takes a value Perceus made owned and releases the one it displaces
            // (`avocet_list_replace`); string literals are shared constants, so a heap element
            // comes from a binding.
            MirInst::Assign {
                place: place @ MirPlace::Index { base, .. },
                rvalue: MirRvalue::Use(op),
                ..
            } => {
                let root = cow_root(base);
                let elem_ty = operand_ty(&MirOperand::Place(place.clone()));
                let is_none_opt = matches!(op, MirOperand::ConstNone)
                    && matches!(elem_ty, Some(Ty::Optional(_)));
                // A Map key is evaluated by the general operand reader, so any readable key
                // (`m[r.k]`, `m[xs[i].k]`, `m[other[k]]`) is accepted.
                (place_supported(place)
                    || matches!(place, MirPlace::Index { index, .. }
                        if matches!(operand_ty(&MirOperand::Place((**base).clone())), Some(Ty::Map { .. }))
                            && op_supported(index)))
                    && matches!(root, MirPlace::Local { .. })
                    // A list field (`r.items[0]`) lives in a heap record made unique first.
                    && (matches!(**base, MirPlace::Local { .. })
                        || !stack_records.contains(&format!("{root:?}"))
                            && !stack_lists.contains(&format!("{root:?}")))
                    && match operand_ty(&MirOperand::Place((**base).clone())) {
                        Some(ty @ Ty::Map { .. }) =>
                            matches!(**base, MirPlace::Local { .. }) && supported_ty(&ty),
                        Some(Ty::List(elem)) if value(&elem) || narrow_int(&elem) => true,
                        // String literals are immortal constants (`StaticConst`); `none` is the
                        // null optional element.
                        Some(Ty::List(elem)) => {
                            supported_ty(&Ty::List(elem.clone()))
                                && (matches!(op, MirOperand::Place(_))
                                    || matches!(op, MirOperand::ConstStr(_)) && *elem == Ty::Str
                                    || is_none_opt)
                        }
                        _ => false,
                    }
                    && (operand_ty(op) == elem_ty
                        || is_none_opt
                        // A narrow Map value comes from a word (`widen_int_types`) and is
                        // stored at its `ValueLayouts` width, as a narrow list element is.
                        || elem_ty.as_ref().is_some_and(narrow_int)
                            && operand_ty(op) == Some(Ty::I64))
                    && op_supported(op)
            }
            MirInst::CompoundAssign {
                place: place @ MirPlace::Index { base, .. },
                op,
                operand,
                ..
            } => {
                place_supported(place)
                    && matches!(**base, MirPlace::Local { .. })
                    && matches!(binding_ty(base), Some(Ty::List(elem)) if matches!(*elem, Ty::I64 | Ty::U64 | Ty::F64 | Ty::F32))
                    && operand_ty(operand) == operand_ty(&MirOperand::Place(place.clone()))
                    && matches!(
                        op,
                        AssignOp::AddAssign | AssignOp::SubAssign | AssignOp::MulAssign | AssignOp::DivAssign
                    )
                    && op_supported(operand)
            }
            // Scalar fields of a heap record change in place, as in the tree translator.
            MirInst::CompoundAssign {
                place: place @ MirPlace::Field { base, .. },
                op,
                operand,
                ..
            } => {
                let root = cow_root(base);
                matches!(root, MirPlace::Local { .. })
                    && (matches!(**base, MirPlace::Local { .. }) || place_supported(place)
                        && !stack_records.contains(&format!("{root:?}"))
                        && !stack_lists.contains(&format!("{root:?}")))
                    && path_ty(base).is_some_and(|ty| record_ty(meta, &ty))
                    && matches!(
                        operand_ty(&MirOperand::Place(place.clone())),
                        Some(Ty::I64 | Ty::U64 | Ty::F64 | Ty::F32)
                    )
                    && operand_ty(operand) == operand_ty(&MirOperand::Place(place.clone()))
                    && matches!(
                        op,
                        AssignOp::AddAssign | AssignOp::SubAssign | AssignOp::MulAssign | AssignOp::DivAssign
                    )
                    && op_supported(operand)
            }
            MirInst::CompoundAssign {
                place, op, operand, ..
            } => {
                matches!(place, MirPlace::Local { .. })
                    && binding_ty(place).is_some_and(|ty| ty.is_numeric())
                    && (matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign)
                        && operand_ty(operand).is_some_and(|ty| ty.is_int())
                        || operand_ty(operand) == binding_ty(place))
                    && matches!(
                        op,
                        AssignOp::AddAssign | AssignOp::SubAssign | AssignOp::MulAssign | AssignOp::DivAssign
                            | AssignOp::ModAssign | AssignOp::BitAndAssign | AssignOp::BitXorAssign
                            | AssignOp::BitOrAssign | AssignOp::ShlAssign | AssignOp::ShrAssign
                    )
                    && op_supported(operand)
            }
            MirInst::Assign { place, rvalue, .. }
                if simple_place(place)
                    && binding_ty(place).is_some_and(|ty| {
                        // Perceus drops the previous value of a reassigned local, so a
                        // later definition may move another binding's value into it.
                        // Every `return` writes the return slot once, right before leaving, and
                        // each arm of an `if`/`match` expression writes its result temp once.
                        value(&ty)
                            || matches!(place, MirPlace::ReturnSlot)
                            || matches!(place, MirPlace::Temp(_))
                                && matches!(rvalue, MirRvalue::Use(_) | MirRvalue::AllocAt { .. })
                            || owned_definitions.insert(format!("{place:?}"))
                            || matches!(place, MirPlace::Local { .. })
                                && matches!(
                                    rvalue,
                                    MirRvalue::Use(
                                        MirOperand::Place(
                                            MirPlace::Temp(_) | MirPlace::Local { .. }
                                        ) | MirOperand::ConstNone
                                            | MirOperand::ConstStr(_)
                                    )
                                )
                            || duped_field_moves.contains(&(inst as *const MirInst))
                    }) =>
            {
                match rvalue {
                    // A unit enum variant allocates a fresh box that the destination owns.
                    MirRvalue::Use(MirOperand::EnumVariant { name, .. }) => {
                        enum_ctor(name).is_some_and(|(_, payloads)| payloads.is_empty())
                            && match (
                                binding_ty(place),
                                operand_ty(&MirOperand::EnumVariant {
                                    enum_id: avocet_hir::EnumId(0),
                                    name: name.clone(),
                                }),
                            ) {
                                // `Maybe.Nothing` into a `Maybe<i64>` binding: the variant
                                // names the enum without its instance.
                                (
                                    Some(dest @ Ty::Named { .. }),
                                    Some(Ty::Named { name: enum_name, .. }),
                                ) => {
                                    dest.named_type_name() == Some(enum_name.as_str())
                                        && tagged_variants(meta, &dest).is_some()
                                }
                                (dest, variant) => dest == variant,
                            }
                    }
                    MirRvalue::Use(op) => op_supported(op),
                    MirRvalue::Call { callee, args }
                        if matches!(callee.as_str(), "Some" | "Ok" | "Err") =>
                    {
                        let payload = match (callee.as_str(), binding_ty(place)) {
                            ("Some", Some(Ty::Optional(inner))) => Some(*inner),
                            ("Ok", Some(Ty::Result { ok, .. })) => Some(*ok),
                            ("Err", Some(Ty::Result { err, .. })) => Some(*err),
                            _ => None,
                        };
                        // A unit enum variant argument is a fresh box the constructor owns.
                        let unit_variant = |op: &MirOperand| {
                            matches!(op, MirOperand::EnumVariant { name, .. }
                                if enum_ctor(name).is_some_and(|(_, p)| p.is_empty()))
                        };
                        // `Ok(none)`, `Some(none)`: a literal `none` is the null word of the
                        // optional payload, which holds no reference.
                        let none_payload = |op: &MirOperand| {
                            matches!(op, MirOperand::ConstNone)
                                && matches!(payload, Some(Ty::Optional(_)))
                        };
                        matches!(args.as_slice(), [arg]
                            if (op_supported(&arg.operand) || unit_variant(&arg.operand))
                                && payload.is_some()
                                && (operand_ty(&arg.operand) == payload
                                    || none_payload(&arg.operand)))
                    }
                    // A heap payload consumes the box, which the emitter then releases through
                    // its tagged layout; an optional record has none.
                    MirRvalue::UnwrapTry(op) => {
                        op_supported(op)
                            && unwrapped_ty(op).is_some_and(|ty| {
                                supported_ty(&ty)
                                    && (!avocet_mir::needs_rc(&ty)
                                        || meta.struct_def(&ty).is_some()
                                        || operand_ty(op)
                                            .is_some_and(|t| tagged_variants(meta, &t).is_some()))
                            })
                    }
                    MirRvalue::Lambda { .. } => {
                        matches!(place, MirPlace::Temp(id) if par_lambda_temps.contains(&id.0))
                    }
                    // `jit_contracts::compile_contract_wrapper` evaluates `old(...)` snapshots.
                    MirRvalue::OldSnapshot(_) => true,
                    MirRvalue::DropReuse {
                        place: old,
                        type_name,
                    } => {
                        matches!(place, MirPlace::Temp(_))
                            && matches!(old, MirPlace::Local { .. } | MirPlace::Temp(_))
                            && reusable(type_name)
                    }
                    // `fbip.fast` stores the changed fields into the reused record and keeps the
                    // preserved ones; `fbip.cow` allocates and stores every field. The native
                    // emitter fills no field defaults, so the stored fields must be complete.
                    MirRvalue::AllocAt {
                        token: tok,
                        type_name,
                        fields,
                        preserved_fields,
                        ..
                    } => {
                        tok.as_ref().is_none_or(token)
                            && reusable(type_name)
                            && meta
                                .struct_by_name
                                .get(type_name.as_str())
                                .is_some_and(|&id| {
                                    native_invariants(&meta.structs[id])
                                        && fields.len() + preserved_fields.len()
                                            == meta.structs[id].fields.len()

                                        && fields.iter().all(|(_, op)| op_supported(op))
                                })
                    }
                    // Pattern tests read the tag of a non-null enum box.
                    MirRvalue::VariantTag(op) => {
                        op_supported(op)
                            && binding_ty(place) == Some(Ty::I64)
                            && operand_ty(op).is_some_and(|ty| {
                                matches!(ty, Ty::Named { .. })
                                    && tagged_variants(meta, &ty).is_some()
                            })
                    }
                    // Pattern bindings load a payload slot; Perceus duplicates heap payloads.
                    MirRvalue::VariantField { operand, index } => {
                        let dest = binding_ty(place);
                        op_supported(operand)
                            && dest.as_ref().is_some_and(supported_ty)
                            && match operand_ty(operand) {
                                Some(Ty::Optional(inner)) => {
                                    *index == 0 && dest.as_ref() == Some(inner.as_ref())
                                }
                                Some(Ty::Result { ok, err }) => {
                                    *index == 0
                                        && (dest.as_ref() == Some(ok.as_ref())
                                            || dest.as_ref() == Some(err.as_ref()))
                                }
                                Some(ty @ Ty::Named { .. }) => {
                                    tagged_variants(meta, &ty).is_some_and(|variants| {
                                        variants.iter().any(|(_, slots)| *index < slots.len())
                                    }) && dest
                                        .as_ref()
                                        .is_some_and(|ty| {
                                            value(ty)
                                                || boxed_payload(meta, ty)
                                                || matches!(ty, Ty::List(elem) if tagged_variants(meta, elem).is_some())
                                        })
                                }
                                _ => false,
                            }
                    }
                    MirRvalue::PropagateTry(op) => {
                        matches!(place, MirPlace::ReturnSlot)
                            && op_supported(op)
                            && unwrapped_ty(op).is_some()
                    }
                    MirRvalue::Binary {
                        op: BinaryOp::Coalesce,
                        left,
                        right,
                    } => {
                        op_supported(left)
                            && op_supported(right)
                            && unwrapped_ty(left).is_some_and(|ty| operand_ty(right) == Some(ty))
                    }
                    MirRvalue::Binary {
                        op: BinaryOp::And | BinaryOp::Or,
                        left,
                        right,
                    } => {
                        eager_logic_ok
                            && op_supported(left)
                            && op_supported(right)
                            && operand_ty(left) == Some(Ty::Bool)
                            && operand_ty(right) == Some(Ty::Bool)
                    }
                    MirRvalue::Call { callee, args } => call_supported(callee, args, false),
                    MirRvalue::Unary { op, operand } => {
                        op_supported(operand)
                            && match op {
                                avocet_parser::UnaryOp::Neg => {
                                    matches!(operand_ty(operand), Some(Ty::I64 | Ty::U64 | Ty::F64 | Ty::F32))
                                }
                                avocet_parser::UnaryOp::Not => {
                                    operand_ty(operand) == Some(Ty::Bool)
                                }
                                avocet_parser::UnaryOp::BitNot => {
                                    operand_ty(operand).is_some_and(|ty| ty.is_int())
                                }
                                avocet_parser::UnaryOp::Await => is_async,
                            }
                    }
                    MirRvalue::FloatAbs { operand } => {
                        op_supported(operand)
                            && matches!(operand_ty(operand), Some(Ty::F32 | Ty::F64))
                    }
                    MirRvalue::FloatMinMax { left, right, .. } => {
                        op_supported(left)
                            && op_supported(right)
                            && operand_ty(left) == operand_ty(right)
                            && matches!(operand_ty(left), Some(Ty::F32 | Ty::F64))
                    }
                    MirRvalue::Binary { op, left, right } => {
                        op_supported(left)
                            && op_supported(right)
                            && match (operand_ty(left), operand_ty(right)) {
                                // `x == none`, `none == x`, and `none == none` test for the null optional.
                                (Some(Ty::Optional(_)), _)
                                    if matches!(right, MirOperand::ConstNone) =>
                                {
                                    matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                                }
                                (_, Some(Ty::Optional(_)))
                                    if matches!(left, MirOperand::ConstNone) =>
                                {
                                    matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                                }
                                _ if matches!(
                                    (left, right),
                                    (MirOperand::ConstNone, MirOperand::ConstNone)
                                ) =>
                                {
                                    matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                                }
                                // DESIGN-FE-003: other structural comparisons are calls to
                                // generated equality functions; only the Map primitive inside
                                // a Map's own function stays a `Binary`.
                                (Some(lhs @ Ty::Map { .. }), Some(rhs)) if lhs == rhs => {
                                    let Ty::Map { value, .. } = &lhs else { unreachable!() };
                                    matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                                        && (avocet_hir::has_primitive_equality(value)
                                            || callees.contains_key(
                                                &avocet_mir::value_eq_glue::eq_function_name(value),
                                            ))
                                }
                                (Some(Ty::Str), Some(Ty::Str)) => {
                                    matches!(op, BinaryOp::Add | BinaryOp::Eq | BinaryOp::Ne)
                                }
                                // IEEE division needs no trap; `%` is not lowered for floats.
                                (Some(Ty::F64), Some(Ty::F64)) | (Some(Ty::F32), Some(Ty::F32)) => matches!(
                                    op,
                                    BinaryOp::Add
                                        | BinaryOp::Sub
                                        | BinaryOp::Mul
                                        | BinaryOp::Div
                                        | BinaryOp::Eq
                                        | BinaryOp::Ne
                                        | BinaryOp::Lt
                                        | BinaryOp::Le
                                        | BinaryOp::Gt
                                        | BinaryOp::Ge
                                ),
                                (Some(lhs), Some(rhs)) if word(&lhs) && word(&rhs) => {
                                    let polling_safe = !is_async || !matches!(op, BinaryOp::Div | BinaryOp::Mod)
                                        || matches!(right, MirOperand::ConstInt(raw) | MirOperand::ConstU64(raw)
                                            if super::parse_int_literal(raw).is_ok_and(|n| n != 0 && n != -1));
                                    polling_safe && matches!(
                                        op,
                                        BinaryOp::Add
                                            | BinaryOp::Sub
                                            | BinaryOp::Mul
                                            | BinaryOp::Div
                                            | BinaryOp::Mod
                                            | BinaryOp::BitAnd
                                            | BinaryOp::BitXor
                                            | BinaryOp::BitOr
                                            | BinaryOp::Shl
                                            | BinaryOp::Shr
                                            | BinaryOp::Eq
                                            | BinaryOp::Ne
                                            | BinaryOp::Lt
                                            | BinaryOp::Le
                                            | BinaryOp::Gt
                                            | BinaryOp::Ge
                                    )
                                }
                                _ => false,
                            }
                    }
                    MirRvalue::Shift { left, right, left_ty, right_ty, .. } => {
                        op_supported(left)
                            && op_supported(right)
                            && left_ty.is_int()
                            && right_ty.is_int()
                    }
                    MirRvalue::StrAppendOwned { left, right } => {
                        op_supported(left)
                            && op_supported(right)
                            && operand_ty(left) == Some(Ty::Str)
                            && operand_ty(right) == Some(Ty::Str)
                    }
                    MirRvalue::StructInit {
                        type_name, fields, ..
                    } => struct_supported(type_name, fields),
                    MirRvalue::TupleInit(items) => {
                        binding_ty(place).is_some_and(|ty| match ty {
                            Ty::Tuple(elems) => {
                                native_tuple(meta, &Ty::Tuple(elems.clone()))
                                    && elems.len() == items.len()
                                    && items.iter().zip(&elems).all(|(op, ty)| {
                                        op_supported(op)
                                            && (operand_ty(op).as_ref() == Some(ty)
                                                || narrow_int(ty)
                                                    && operand_ty(op) == Some(Ty::I64)
                                                // `none` is a null optional element.
                                                || matches!(op, MirOperand::ConstNone)
                                                    && matches!(ty, Ty::Optional(_)))
                                    })
                            }
                            _ => false,
                        })
                    }
                    MirRvalue::StackStructInit {
                        type_name, fields, ..
                    } => {
                        allow_stack
                            && struct_variant(meta, type_name).is_none()
                            && struct_supported(type_name, fields)
                    }
                    MirRvalue::MapInit(entries) => entries.iter().all(|(k, v)| op_supported(k) && op_supported(v)),
                    MirRvalue::ListInit(items) => items.iter().all(op_supported),
                    MirRvalue::StackListInit(items) => {
                        allow_stack && items.iter().all(op_supported)
                    }
                    MirRvalue::StringInterp {
                        parts,
                        has_format_spec: false,
                    } => parts.iter().all(|op| {
                        op_supported(op)
                            && matches!(
                                operand_ty(op),
                                Some(Ty::Str | Ty::I64 | Ty::F64 | Ty::F32 | Ty::Bool)
                            )
                    }),
                    _ => false,
                }
            }
            MirInst::Eval {
                rvalue: MirRvalue::Call { callee, args },
                ..
            } => call_supported(callee, args, true),
            _ => false,
        };
        if !ok__ {
            let (what, span) = describe_inst(cfg, meta, inst);
            record_rejection(cfg, what, span);
        }
        ok__ }) && match &bb.terminator {
            MirTerminator::Goto { .. } | MirTerminator::Unreachable => true,
            MirTerminator::Return { value } => value.as_ref().is_none_or(op_supported),
            MirTerminator::SwitchBool { cond, .. } => op_supported(cond),
            MirTerminator::SwitchReuse { token: tok, .. } => token(tok),
            MirTerminator::SwitchTry { scrutinee, .. } => {
                op_supported(scrutinee) && unwrapped_ty(scrutinee).is_some()
            }
            // The CFG builder lowers every well-typed pattern to explicit tests; a match it
            // could not lower still names what it is.
            MirTerminator::SwitchMatch { scrutinee, .. } => {
                let ty = match scrutinee {
                    MirOperand::Place(place) => cfg_binding_ty(cfg, place),
                    _ => None,
                }
                .map_or_else(|| "this value".to_string(), |ty| format!("'{ty}'"));
                record_rejection(cfg, format!("a match over {ty} with these patterns"), None);
                false
            }
        }
    })
}

/// What the native ownership path does not support in a body, and where: the first binding of
/// an unsupported type or the first unsupported instruction. `E4017` reports it (FN-4).
#[derive(Clone, Debug)]
pub(crate) struct Rejection {
    pub what: String,
    pub span: Option<ByteSpan>,
}

thread_local! {
    /// The latest [`Rejection`] of each body, by the address of its CFG.
    static REJECTIONS: std::cell::RefCell<HashMap<usize, Rejection>> =
        std::cell::RefCell::new(HashMap::new());
}

fn record_rejection(cfg: &avocet_mir::MirCfgBody, what: String, span: Option<ByteSpan>) {
    REJECTIONS.with(|r| {
        r.borrow_mut()
            .entry(cfg as *const _ as usize)
            .or_insert(Rejection { what, span });
    });
}

/// Why the native ownership path last rejected `cfg`, if it did.
pub(crate) fn rejection(cfg: &avocet_mir::MirCfgBody) -> Option<Rejection> {
    REJECTIONS.with(|r| r.borrow().get(&(cfg as *const _ as usize)).cloned())
}

/// The first instruction that assigns `place`.
fn assignment<'a>(
    cfg: &'a avocet_mir::MirCfgBody,
    place: &MirPlace,
) -> Option<(&'a MirRvalue, ByteSpan)> {
    cfg.blocks
        .iter()
        .flat_map(|bb| &bb.insts)
        .find_map(|inst| match inst {
            MirInst::Assign {
                place: p,
                span,
                rvalue,
            } if p == place => Some((rvalue, *span)),
            _ => None,
        })
}

/// The first parameter, binding or temporary whose type the native path does not hold.
fn map_value_rejection(meta: &ProgramMeta<'_>, key: &Ty, value: &Ty) -> Option<String> {
    if !super::jit_values::map_key(key) {
        return Some(format!("unsupported Map key type '{key}'"));
    }
    let layouts = avocet_hir::ValueLayouts::new(meta.structs);
    avocet_mir::MapValuePlanner::new(&layouts, meta.enums)
        .plan(value)
        .err()
        .map(|error| error.to_string())
}

fn unsupported_binding(
    cfg: &avocet_mir::MirCfgBody,
    meta: &ProgramMeta<'_>,
    supported_ty: &dyn Fn(&Ty) -> bool,
    reuse_tokens: &HashSet<usize>,
) -> Option<(String, Option<ByteSpan>)> {
    let reason = |ty: &Ty| match ty {
        Ty::Map { key, value } => map_value_rejection(meta, key, value)
            .map(|reason| format!(" ({reason})"))
            .unwrap_or_default(),
        _ => String::new(),
    };
    if !supported_ty(&cfg.return_type) {
        return Some((
            format!(
                "a return value of type '{}'{}",
                cfg.return_type,
                reason(&cfg.return_type)
            ),
            None,
        ));
    }
    if let Some(p) = cfg.params.iter().find(|p| !supported_ty(&p.ty)) {
        return Some((
            format!("a parameter of type '{}'{}", p.ty, reason(&p.ty)),
            None,
        ));
    }
    if let Some(l) = cfg.locals.iter().find(|l| !supported_ty(&l.ty)) {
        let place = MirPlace::Local {
            id: l.id,
            name: l.name.clone(),
        };
        return Some((
            format!(
                "the binding '{}' of type '{}'{}",
                l.name,
                l.ty,
                reason(&l.ty)
            ),
            assignment(cfg, &place).map(|(_, span)| span),
        ));
    }
    let t = cfg
        .temps
        .iter()
        .find(|t| !supported_ty(&t.ty) && !reuse_tokens.contains(&t.id.0))?;
    let assigned = assignment(cfg, &MirPlace::Temp(t.id));
    // A call without a resolved signature has no user-facing result type.
    if t.ty == Ty::Error
        && let Some((MirRvalue::Call { callee, .. }, span)) = assigned
    {
        return Some((
            format!("the call '{}'", avocet_mir::source_callee(callee)),
            Some(span),
        ));
    }
    Some((
        format!("a value of type '{}'{}", t.ty, reason(&t.ty)),
        assigned.map(|(_, span)| span),
    ))
}

/// Describes an instruction the native path rejected.
fn describe_inst(
    cfg: &avocet_mir::MirCfgBody,
    meta: &ProgramMeta<'_>,
    inst: &MirInst,
) -> (String, Option<ByteSpan>) {
    let (place, rvalue, span) = match inst {
        MirInst::Assign {
            place,
            rvalue,
            span,
        } => (Some(place), rvalue, *span),
        MirInst::Eval { rvalue, span } => (None, rvalue, *span),
        _ => return ("this statement".to_string(), None),
    };
    let what = match rvalue {
        MirRvalue::Call { callee, .. } if callee == "value.__invoke" => {
            "this call through a function value".to_string()
        }
        MirRvalue::Call { callee, .. } => match super::jit_values::closure_target(callee) {
            Some(target) if target.starts_with('$') => "this lambda".to_string(),
            Some(target) => format!("the function value '{target}'"),
            None => format!("the call '{}'", avocet_mir::source_callee(callee)),
        },
        _ => match place.and_then(|p| cfg_place_ty(cfg, meta, p)) {
            Some(ty) => format!("this operation producing '{ty}'"),
            None => "this operation".to_string(),
        },
    };
    (what, Some(span))
}

/// Splits a builtin method call into `(method, receiver, arguments)`.
///
/// A resolved method call reaches CFG MIR as callee `.method` with the receiver first.
/// A builtin method on a `str` or list binding is a dynamic callee instead: the receiver is
/// spelled inside the callee (`"s.trim"`) and the arguments omit it. The receiver is then
/// recovered only when the spelling names a binding of this body and no module function of the
/// same path exists.
pub(super) fn method_call<'a>(
    cfg: &avocet_mir::MirCfgBody,
    meta: &ProgramMeta<'_>,
    callee: &'a str,
    args: &'a [avocet_mir::MirCfgArg],
) -> Option<(&'a str, avocet_mir::MirCfgArg, &'a [avocet_mir::MirCfgArg])> {
    if let Some(method) = callee.strip_prefix('.') {
        let (receiver, rest) = args.split_first()?;
        return Some((method, receiver.clone(), rest));
    }
    let (root, rest) = callee.split_once('.')?;
    if root.is_empty()
        || rest.contains('[')
        || callee.rsplit_once('.').is_some_and(|(module, name)| {
            meta.imported_fns
                .contains_key(&(module.to_string(), name.to_string()))
        })
        || meta.foreign_fns.keys().any(|(module, _)| module == root)
    {
        return None;
    }
    receiver_path(cfg, callee, args)
}

/// A local by its CFG name, which identifies one binding, or a temp by its `_tN` spelling.
fn named_binding(cfg: &avocet_mir::MirCfgBody, name: &str) -> Option<MirPlace> {
    if let Some(local) = cfg.locals.iter().find(|l| l.name == name) {
        return Some(MirPlace::Local {
            id: local.id,
            name: local.name.clone(),
        });
    }
    let id: usize = name.strip_prefix("_t")?.parse().ok()?;
    cfg.temps.get(id)?;
    let place = MirPlace::Temp(avocet_mir::TempId(id));
    (place.to_string() == name).then_some(place)
}

/// The method and receiver of a builtin method callee that names its receiver, such as
/// `s.label.len` or `rows[i].name.len`.
fn receiver_path<'a>(
    cfg: &avocet_mir::MirCfgBody,
    callee: &'a str,
    args: &'a [avocet_mir::MirCfgArg],
) -> Option<(&'a str, avocet_mir::MirCfgArg, &'a [avocet_mir::MirCfgArg])> {
    let (root, rest) = callee.split_once('.')?;
    if root.is_empty() || rest.contains('[') {
        return None;
    }
    // `s.label.len` reads field `label` of the record in `s`, and `e.from.name.len` a path of
    // fields; Perceus keeps `s` live.
    let (fields, method) = match rest.rsplit_once('.') {
        Some((fields, method)) => (fields.split('.').collect::<Vec<_>>(), method),
        None => (Vec::new(), rest),
    };
    // `cols[1].trim` and `rows[i].name.len` index the root binding by a literal or a binding.
    let place = match root.strip_suffix(']').and_then(|r| r.split_once('[')) {
        Some((list, index)) => {
            let index = if !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()) {
                MirOperand::ConstInt(index.to_string())
            } else {
                MirOperand::Place(named_binding(cfg, index)?)
            };
            MirPlace::Index {
                site: (0, 0),
                base: Box::new(named_binding(cfg, list)?),
                index: Box::new(index),
            }
        }
        None => named_binding(cfg, root)?,
    };
    let place = fields
        .into_iter()
        .fold(place, |base, field| MirPlace::Field {
            base: Box::new(base),
            field: field.to_string(),
        });
    let receiver = avocet_mir::MirCfgArg {
        operand: MirOperand::Place(place),
        pass_by_mut: false,
    };
    Some((method, receiver, args))
}

/// Whether `callee` names a call the compiler emits itself (`value.__invoke`,
/// `value.__map_get`, `task.__await`, `task.__cancel`, the `task.is_cancelled` checkpoint,
/// or a `$`-qualified target such as `value.__closure$…`, `task.__scope$…`, `py.__call$…`)
/// or a `task`/`py` module function. A method on a local named `value`, `task` or `py`
/// (`value.__fmt`, `task.__find`, `py.len`) is neither: builtin method names never contain
/// `$`, and a local shadows the module of the same name.
fn builtin_callee(locals: &[avocet_mir::MirCfgLocal], callee: &str) -> bool {
    if matches!(
        callee,
        "value.__invoke"
            | "value.__map_get"
            | "task.__await"
            | "task.__cancel"
            | "task.is_cancelled"
    ) || ["value.__", "task.__", "py.__"].iter().any(|prefix| {
        callee
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.contains('$'))
    }) {
        return true;
    }
    let Some(root) = ["task", "py"].into_iter().find(|root| {
        callee
            .strip_prefix(root)
            .is_some_and(|r| r.starts_with('.'))
    }) else {
        return false;
    };
    !locals.iter().any(|local| local.name == root)
}

/// The callee and arguments a native call emits: builtin methods become `.method` with the
/// receiver first (see [`method_call`]); every other call is unchanged.
pub(super) fn native_call_parts(
    cfg: &avocet_mir::MirCfgBody,
    meta: &ProgramMeta<'_>,
    callee: &str,
    args: &[avocet_mir::MirCfgArg],
) -> (String, Vec<avocet_mir::MirCfgArg>) {
    if builtin_callee(&cfg.locals, callee) {
        return (callee.to_string(), args.to_vec());
    }
    if let Some(key) = user_method_key(cfg, callee, args, |k| meta.cfg_callees.contains_key(k)) {
        return (key, args.to_vec());
    }
    if !matches!(callee, "$print" | "$println")
        && !meta.cfg_callees.contains_key(callee)
        && let Some((method, receiver, rest)) = method_call(cfg, meta, callee, args)
    {
        let mut all = Vec::with_capacity(rest.len() + 1);
        let mut receiver = receiver;
        if let MirOperand::Place(place) = &receiver.operand
            && let Some(ty) = cfg_binding_ty(cfg, place)
            && pool_elem(&ty).is_some()
        {
            receiver.pass_by_mut = false;
        }
        all.push(receiver);
        all.extend_from_slice(rest);
        return (format!(".{method}"), all);
    }
    (callee.to_string(), args.to_vec())
}

/// Whether a binding of type `ty` is a heap record whose fields change in place: a struct or
/// a non-empty tuple (`t.0 = v`). Stack promotion only applies to structs.
fn record_ty(meta: &ProgramMeta<'_>, ty: &Ty) -> bool {
    meta.struct_def(ty).is_some() || matches!(ty, Ty::Tuple(elems) if !elems.is_empty())
}

/// The type of the value in `place`: a binding of `cfg` or a path of fields and elements from
/// one.
pub(super) fn cfg_place_ty(
    cfg: &avocet_mir::MirCfgBody,
    meta: &ProgramMeta<'_>,
    place: &MirPlace,
) -> Option<Ty> {
    if let MirPlace::Field { base, field } = place {
        let base_ty = cfg_place_ty(cfg, meta, base)?;
        return meta.record_slot(&base_ty, field).map(|(_, ty)| ty);
    }
    if let MirPlace::Index { base, .. } = place {
        return match cfg_place_ty(cfg, meta, base)? {
            Ty::List(elem) => Some(*elem),
            Ty::Map { value, .. } => Some(*value),
            _ => None,
        };
    }
    cfg_place_ty_with(cfg, place, &|name, field| {
        meta.struct_field_index(name, field)
            .map(|(_, ty)| ty.clone())
    })
}

pub(super) fn cfg_place_ty_with(
    cfg: &avocet_mir::MirCfgBody,
    place: &MirPlace,
    struct_field: &impl Fn(&str, &str) -> Option<Ty>,
) -> Option<Ty> {
    match place {
        MirPlace::Field { base, field } => match cfg_place_ty_with(cfg, base, struct_field)? {
            Ty::Tuple(elems) => elems.get(field.parse::<usize>().ok()?).cloned(),
            ty => struct_field(&target_type_name(&ty), field),
        },
        MirPlace::Index { base, .. } => match cfg_place_ty_with(cfg, base, struct_field)? {
            Ty::List(elem) => Some(*elem),
            Ty::Map { value, .. } => Some(*value),
            _ => None,
        },
        MirPlace::ReturnSlot => Some(cfg.return_type.clone()),
        _ => cfg_binding_ty(cfg, place),
    }
}

/// The type of a binding of `cfg`.
fn cfg_binding_ty(cfg: &avocet_mir::MirCfgBody, place: &MirPlace) -> Option<Ty> {
    match place {
        MirPlace::Local { id, .. } => cfg
            .locals
            .iter()
            .find(|l| l.id == *id)
            .map(|l| l.ty.clone()),
        MirPlace::Temp(id) => cfg.temps.get(id.0).map(|t| t.ty.clone()),
        _ => None,
    }
}

/// How a builtin `str` / list method is lowered on the native CFG path.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NativeMethod {
    StrLen,
    StrContains,
    StrStartsWith,
    ListLen,
    ListPush,
    ListInsert,
    ListPop,
    ListRemove,
    ListClear,
    /// A `std.core` runtime function (see `avocet_rt::CORE_FNS`).
    Core(&'static str),
    /// A `std.collections` runtime function returning a new list that holds the receiver's
    /// element words; heap elements then take a reference for the new list.
    CoreShared(&'static str),
    /// A `Duration` / `Instant` method (see [`SysOp`]).
    Sys(SysOp),
    /// A `std.arena.Pool` method on a pool that owns its values.
    Arena(ArenaOp),
    MapGet,
    MapRemove,
    MapKeys(usize),
}

/// `std.arena.Pool<T>` methods on the native path. The pool owns one reference to each value:
/// `insert` and `set` take a reference for it, `set` releases the value it replaces, `get`
/// returns a fresh reference in its `Some` box and `remove` moves the pool's reference out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ArenaOp {
    Insert,
    Get,
    Set,
    Remove,
    Contains,
    Len,
    IsEmpty,
    Clear,
}

impl ArenaOp {
    pub(super) fn symbol(self) -> &'static str {
        match self {
            ArenaOp::Insert => "avocet_arena_insert",
            ArenaOp::Get => "avocet_arena_get",
            ArenaOp::Set => "avocet_arena_replace",
            ArenaOp::Remove => "avocet_arena_remove",
            ArenaOp::Contains => "avocet_arena_contains",
            ArenaOp::Len | ArenaOp::IsEmpty => "avocet_arena_len",
            ArenaOp::Clear => "avocet_arena_clear",
        }
    }
}

/// `std.arena.Id<T>`: a packed `(generation << 32) | index` word.
pub(super) fn arena_id(ty: &Ty) -> bool {
    matches!(ty, Ty::Named { name, .. } if name == super::jit_core::ARENA_ID)
}

/// Machine words Perceus does not count: `std.time` values, arena handles and optional arena
/// handles, whose `none` is 0 (see `jit_ffi::is_niche_optional`).
pub(super) fn plain_word(ty: &Ty) -> bool {
    time_value(ty)
        || arena_id(ty)
        // C pointers (`none` is null) and `ffi.Callback` handles (FFI-8) are raw words.
        || matches!(
            ty.named_type_name(),
            Some(
                avocet_ffi::FFI_PTR
                    | avocet_ffi::FFI_CALLBACK
                    | avocet_ffi::FFI_VIEW
                    | avocet_ffi::FFI_PIN_GUARD
            )
        )
        || matches!(ty, Ty::Optional(inner) if inner.named_type_name() == Some(avocet_ffi::FFI_PTR))
        || matches!(ty, Ty::Optional(inner) if arena_id(inner))
        || matches!(ty.named_type_name(), Some("TaskScope" | "TaskHandle"))
}

/// The value type of a `std.arena.Pool<T>`.
pub(super) fn pool_elem(ty: &Ty) -> Option<Ty> {
    match ty {
        Ty::Named { name, args } if name == super::jit_core::ARENA_POOL => args.first().cloned(),
        _ => None,
    }
}

/// `Pool.new` (`false`) or `Pool.with_capacity` (`true`).
pub(super) fn pool_ctor(callee: &str) -> Option<bool> {
    match callee {
        "std.arena.Pool.new" => Some(false),
        "std.arena.Pool.with_capacity" => Some(true),
        _ => None,
    }
}

/// A record field the native path stores as a word or a list it releases with the record:
/// plain words and lists of numbers, strings or plain words.
pub(super) fn word_or_list_field(ty: &Ty) -> bool {
    plain_word(ty) || list_field(ty).is_some()
}

/// For a list field: whether its elements are strings.
/// An integer narrower than a word, or `u32`/`u16`/`u8`: a list stores it at its natural
/// stride (`widen_int_types` keeps such list elements).
pub(super) fn narrow_int(ty: &Ty) -> bool {
    ty.is_int() && !matches!(ty, Ty::I64 | Ty::U64)
}

pub(super) fn list_field(ty: &Ty) -> Option<bool> {
    match ty {
        Ty::List(elem) => match elem.as_ref() {
            Ty::Str => Some(true),
            Ty::I64 | Ty::U64 | Ty::F64 | Ty::F32 | Ty::Bool => Some(false),
            other if plain_word(other) || narrow_int(other) => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// The binding a field or element path starts from: `o` in `o.inner.items[0]`.
fn cow_root(place: &MirPlace) -> &MirPlace {
    match place {
        MirPlace::Field { base, .. } | MirPlace::Index { base, .. } => cow_root(base),
        other => other,
    }
}

fn place_root_local(place: &MirPlace) -> bool {
    match place {
        MirPlace::Local { .. } => true,
        MirPlace::Field { base, .. } => place_root_local(base),
        _ => false,
    }
}

impl NativeMethod {
    /// The runtime function the method calls, which the native body imports.
    pub(super) fn symbol(self) -> Option<&'static str> {
        match self {
            NativeMethod::Core(symbol) | NativeMethod::CoreShared(symbol) => Some(symbol),
            NativeMethod::Sys(op) => op.symbol(),
            NativeMethod::Arena(op) => Some(op.symbol()),
            NativeMethod::MapGet => Some("avocet_map_get_owned_v1"),
            NativeMethod::MapRemove => Some("avocet_map_remove_owned_v1"),
            NativeMethod::MapKeys(_) => Some("avocet_map_keys_v1"),
            _ => None,
        }
    }
}

const DURATION: &str = "std.time.Duration";
const INSTANT: &str = "std.time.Instant";

fn time_ty(name: &str) -> Ty {
    Ty::Named {
        name: name.to_string(),
        args: Vec::new(),
    }
}

/// `std.time.Duration` and `Instant`: signed nanosecond counts in one machine word, which
/// Perceus does not count (see `avocet_mir::needs_rc`).
pub(super) fn time_value(ty: &Ty) -> bool {
    matches!(ty, Ty::Named { name, args } if args.is_empty() && (name == DURATION || name == INSTANT))
}

/// A `std.fs`, `std.path` or `std.time` operation, as `jit_sys` lowers it for the tree path.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum SysOp {
    /// A runtime function on 64-bit words; strings and boxes it returns are fresh.
    Core(&'static str),
    /// A runtime function whose C ABI returns void.
    CoreUnit(&'static str),
    /// `time.sleep(d)`: the runtime call, then `()`.
    Sleep,
    /// `time.sec(n)`, `ms`, `us`, `ns`: `n` times the unit in nanoseconds.
    Scale(i64),
    /// `time.secs_f64(x)`: saturating `x * 1e9`.
    SecsF64,
    /// `d.as_nanos()`, `as_micros`, `as_millis`, `as_secs`: `d` divided by the unit.
    Div(i64),
    /// `d.as_secs_f64()`.
    AsSecsF64,
    /// `d.mul(n)`.
    Mul,
    /// `d.div(n)` by a constant other than 0 and -1 (see `cfg_body_supported`).
    DivBy,
    /// `d.abs()`.
    Abs,
    /// `t.elapsed()`: the clock minus `t`.
    Elapsed,
    /// `t.since(u)`.
    Since,
    /// `t.plus(d)`.
    Plus,
}

impl SysOp {
    pub(super) fn symbol(self) -> Option<&'static str> {
        match self {
            SysOp::Core(symbol) | SysOp::CoreUnit(symbol) => Some(symbol),
            SysOp::Sleep => Some("avocet_time_sleep_ns"),
            SysOp::Elapsed => Some("avocet_time_now_ns"),
            _ => None,
        }
    }
}

const NANOS_PER_SEC: i64 = 1_000_000_000;

/// The operation a `std.fs.*`, `std.path.*` or `std.time.*` call lowers to.
pub(super) fn native_sys_call(callee: &str) -> Option<SysOp> {
    let runtime = |prefix: &str, name: &str| {
        avocet_rt::core_fn_index(&format!("{prefix}{name}")).map(|idx| {
            let runtime = &avocet_rt::CORE_FNS[idx];
            if runtime.ret.is_some() {
                SysOp::Core(runtime.name)
            } else {
                SysOp::CoreUnit(runtime.name)
            }
        })
    };
    if let Some(name) = callee.strip_prefix("std.fs.") {
        return runtime("avocet_fs_", name);
    }
    for (module, prefix) in [
        ("std.url.", "avocet_url_"),
        ("std.mime.", "avocet_mime_"),
        ("std.path.", "avocet_path_"),
        ("std.env.", "avocet_env_"),
        ("std.io.", "avocet_io_"),
        ("std.process.", "avocet_process_"),
        ("std.net.", "avocet_net_"),
        ("std.http.", "avocet_http_"),
        ("std.db.", "avocet_db_"),
        ("std.tensor.", "avocet_tensor_"),
    ] {
        if let Some(name) = callee.strip_prefix(module) {
            return runtime(prefix, name);
        }
    }
    Some(match callee.strip_prefix("std.time.")? {
        "now" => SysOp::Core("avocet_time_now_ns"),
        "unix_ms" => SysOp::Core("avocet_time_unix_ms"),
        "sleep" => SysOp::Sleep,
        "secs_f64" => SysOp::SecsF64,
        "sec" => SysOp::Scale(NANOS_PER_SEC),
        "ms" => SysOp::Scale(1_000_000),
        "us" => SysOp::Scale(1_000),
        "ns" => SysOp::Scale(1),
        _ => return None,
    })
}

/// Receiver types whose runtime methods a native body may call; `compile_native_cfg_body`
/// imports the runtime symbol of each.
pub(super) static CORE_RECEIVERS: std::sync::LazyLock<Vec<Ty>> = std::sync::LazyLock::new(|| {
    vec![
        Ty::Str,
        Ty::I64,
        Ty::U64,
        Ty::F64,
        Ty::List(Box::new(Ty::I64)),
        Ty::List(Box::new(Ty::U64)),
        Ty::List(Box::new(Ty::F64)),
        Ty::List(Box::new(Ty::Str)),
        Ty::Map {
            key: Box::new(Ty::I64),
            value: Box::new(Ty::I64),
        },
        time_ty(DURATION),
        time_ty(INSTANT),
        Ty::Named {
            name: super::jit_core::ARENA_POOL.to_string(),
            args: vec![Ty::I64],
        },
    ]
});

/// Argument kinds of a builtin method after its receiver.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MethodArg {
    Str,
    Int,
    MapKey,
    Element,
    /// A `std.time.Duration`.
    Duration,
    /// An `Id<T>` of the receiver pool.
    Id,
    /// A value of the receiver's own type (`a.concat(b)`).
    Same,
}

/// Builtin methods the native CFG path lowers, with their extra arguments and result type.
/// Every runtime function borrows its arguments; the ones returning `str` allocate a fresh
/// string, so the result is owned exactly like a user function's return value. Only scalar
/// lists are supported, matching the element types the native path stores.
pub(super) fn native_method(
    recv: &Ty,
    method: &str,
) -> Option<(NativeMethod, &'static [MethodArg], Ty)> {
    use MethodArg::{Duration, Element, Id, Int, MapKey, Same, Str};
    if let Ty::Map { key, value } = recv {
        return match method {
            "contains" if super::jit_values::map_key(key) => Some((
                NativeMethod::Core("avocet_map_contains_v1"),
                &[MapKey],
                Ty::Bool,
            )),
            "get" if super::jit_values::map_key(key) => {
                Some((NativeMethod::MapGet, &[MapKey], Ty::Optional(value.clone())))
            }
            "remove" if super::jit_values::map_key(key) => Some((
                NativeMethod::MapRemove,
                &[MapKey],
                Ty::Optional(value.clone()),
            )),
            "keys" if super::jit_values::map_key(key) => {
                let stride = if **key == Ty::Bool { 1 } else { 8 };
                Some((NativeMethod::MapKeys(stride), &[], Ty::List(key.clone())))
            }
            _ => None,
        };
    }
    if let Some(elem) = pool_elem(recv) {
        let id = Ty::Named {
            name: super::jit_core::ARENA_ID.to_string(),
            args: vec![elem.clone()],
        };
        let optional = Ty::Optional(Box::new(elem));
        return Some(match method {
            "insert" => (NativeMethod::Arena(ArenaOp::Insert), &[Element], id),
            "get" => (NativeMethod::Arena(ArenaOp::Get), &[Id], optional),
            "set" => (NativeMethod::Arena(ArenaOp::Set), &[Id, Element], Ty::Bool),
            "remove" => (NativeMethod::Arena(ArenaOp::Remove), &[Id], optional),
            "contains" => (NativeMethod::Arena(ArenaOp::Contains), &[Id], Ty::Bool),
            "len" => (NativeMethod::Arena(ArenaOp::Len), &[], Ty::I64),
            "is_empty" => (NativeMethod::Arena(ArenaOp::IsEmpty), &[], Ty::Bool),
            "clear" => (NativeMethod::Arena(ArenaOp::Clear), &[], Ty::Unit),
            _ => return None,
        });
    }
    use NativeMethod::{
        Core, CoreShared, ListClear, ListInsert, ListLen, ListPop, ListPush, ListRemove,
        StrContains, StrLen, StrStartsWith, Sys,
    };
    if time_value(recv) {
        let duration = || time_ty(DURATION);
        let is_duration = matches!(recv, Ty::Named { name, .. } if name == DURATION);
        return Some(match (is_duration, method) {
            (true, "as_nanos") => (Sys(SysOp::Div(1)), &[], Ty::I64),
            (true, "as_micros") => (Sys(SysOp::Div(1_000)), &[], Ty::I64),
            (true, "as_millis") => (Sys(SysOp::Div(1_000_000)), &[], Ty::I64),
            (true, "as_secs") => (Sys(SysOp::Div(NANOS_PER_SEC)), &[], Ty::I64),
            (true, "as_secs_f64") => (Sys(SysOp::AsSecsF64), &[], Ty::F64),
            (true, "mul") => (Sys(SysOp::Mul), &[Int], duration()),
            (true, "div") => (Sys(SysOp::DivBy), &[Int], duration()),
            (true, "abs") => (Sys(SysOp::Abs), &[], duration()),
            (true, "to_str") => (Core("avocet_duration_fmt"), &[], Ty::Str),
            (false, "elapsed") => (Sys(SysOp::Elapsed), &[], duration()),
            (false, "since") => (Sys(SysOp::Since), &[Same], duration()),
            (false, "plus") => (Sys(SysOp::Plus), &[Duration], recv.clone()),
            _ => return None,
        });
    }
    let str_list = || Ty::List(Box::new(Ty::Str));
    Some(match (recv, method) {
        (Ty::Str, "len") => (StrLen, &[], Ty::I64),
        (Ty::Str, "contains") => (StrContains, &[Str], Ty::Bool),
        (Ty::Str, "starts_with") => (StrStartsWith, &[Str], Ty::Bool),
        (Ty::Str, "ends_with") => (Core("avocet_str_ends_with"), &[Str], Ty::Bool),
        (Ty::Str, "compare") => (Core("avocet_str_cmp"), &[Str], Ty::I64),
        (Ty::Str, "trim") => (Core("avocet_str_trim"), &[], Ty::Str),
        (Ty::Str, "trim_start") => (Core("avocet_str_trim_start"), &[], Ty::Str),
        (Ty::Str, "trim_end") => (Core("avocet_str_trim_end"), &[], Ty::Str),
        (Ty::Str, "to_upper") => (Core("avocet_str_to_upper"), &[], Ty::Str),
        (Ty::Str, "to_lower") => (Core("avocet_str_to_lower"), &[], Ty::Str),
        (Ty::Str, "replace") => (Core("avocet_str_replace"), &[Str, Str], Ty::Str),
        (Ty::Str, "repeat") => (Core("avocet_str_repeat"), &[Int], Ty::Str),
        (Ty::Str, "slice") => (Core("avocet_str_slice"), &[Int, Int], Ty::Str),
        (Ty::Str, "pad_left") => (Core("avocet_str_pad_left"), &[Int, Str], Ty::Str),
        (Ty::Str, "pad_right") => (Core("avocet_str_pad_right"), &[Int, Str], Ty::Str),
        (Ty::Str, "chars") => (Core("avocet_str_chars"), &[], str_list()),
        (Ty::Str, "__utf8_byte") => (Core("avocet_str_utf8_byte"), &[Int], Ty::I64),
        (Ty::Str, "__utf8_char") => (Core("avocet_str_utf8_char"), &[Int], Ty::Str),
        (Ty::Str, "split") => (Core("avocet_str_split"), &[Str], str_list()),
        (Ty::Str, "lines") => (Core("avocet_str_lines"), &[], str_list()),
        (Ty::Str, "__find") => (Core("avocet_str_find"), &[Str], Ty::I64),
        (Ty::Str, "__is_int") => (Core("avocet_str_is_int"), &[], Ty::Bool),
        (Ty::Str, "__to_int") => (Core("avocet_str_to_int"), &[], Ty::I64),
        (Ty::Str, "__is_float") => (Core("avocet_str_is_float"), &[], Ty::Bool),
        (Ty::Str, "__to_float") => (Core("avocet_str_to_float"), &[], Ty::F64),
        (Ty::Str, "__fmt") => (Core("avocet_fmt_str"), &[Str], Ty::Str),
        (Ty::I64, "__fmt") => (Core("avocet_fmt_i64"), &[Str], Ty::Str),
        (Ty::U64, "__fmt") => (Core("avocet_fmt_u64"), &[Str], Ty::Str),
        (Ty::F64, "__fmt") => (Core("avocet_fmt_f64"), &[Str], Ty::Str),
        (Ty::F64, "__to_fixed") => (Core("avocet_f64_to_fixed"), &[Int], Ty::Str),
        (Ty::List(elem), "__join") if **elem == Ty::Str => {
            (Core("avocet_str_join"), &[Str], Ty::Str)
        }
        (Ty::List(_), "__reversed") => (CoreShared("avocet_list_reversed"), &[], recv.clone()),
        (Ty::List(_), "__slice") => (CoreShared("avocet_list_slice"), &[Int, Int], recv.clone()),
        (Ty::List(_), "__concat") => (CoreShared("avocet_list_concat"), &[Same], recv.clone()),
        (Ty::List(elem), "__sorted_i64") if **elem == Ty::I64 => {
            (Core("avocet_list_sorted_i64"), &[], recv.clone())
        }
        (Ty::List(elem), "__sorted_u64") if **elem == Ty::U64 => {
            (Core("avocet_list_sorted_u64"), &[], recv.clone())
        }
        (Ty::List(elem), "__sorted_f64") if **elem == Ty::F64 => {
            (Core("avocet_list_sorted_f64"), &[], recv.clone())
        }
        (Ty::List(elem), "__sorted_str") if **elem == Ty::Str => {
            (CoreShared("avocet_list_sorted_str"), &[], recv.clone())
        }
        // The receiver's element type is one `cfg_body_supported` accepts.
        (Ty::List(_), "len") => (ListLen, &[], Ty::I64),
        // `f64` elements travel through the list runtime as their bit pattern; a heap element
        // is duplicated, so the list holds its own reference.
        (Ty::List(_), "push") => (ListPush, &[Element], Ty::Unit),
        (Ty::List(_), "insert") => (ListInsert, &[Int, Element], Ty::Unit),
        (Ty::List(elem), "__pop") => (ListPop, &[], Ty::Optional(elem.clone())),
        (Ty::List(elem), "__remove") => (ListRemove, &[Int], Ty::Optional(elem.clone())),
        (Ty::List(_), "clear") => (ListClear, &[], Ty::Unit),
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Root {
    Local(usize),
    Temp(usize),
}

fn place_roots(place: &MirPlace, out: &mut Vec<Root>) {
    match place {
        MirPlace::Local { id, .. } => out.push(Root::Local(id.0)),
        MirPlace::Temp(id) => out.push(Root::Temp(id.0)),
        MirPlace::Field { base, .. } => place_roots(base, out),
        MirPlace::Index { base, index, .. } => {
            place_roots(base, out);
            operand_roots(index, out);
        }
        _ => {}
    }
}

fn operand_roots(op: &MirOperand, out: &mut Vec<Root>) {
    if let MirOperand::Place(place) = op {
        place_roots(place, out);
    }
}

/// Every binding the instruction names, including its destination.
/// Only the operations that [`use_owned_cfg_path`] accepts need to be covered.
fn inst_roots(inst: &MirInst) -> Vec<Root> {
    let mut out = Vec::new();
    match inst {
        MirInst::Drop { place, .. }
        | MirInst::Dup { place, .. }
        | MirInst::MakeUnique { place, .. } => place_roots(place, &mut out),
        MirInst::CompoundAssign { place, operand, .. } => {
            place_roots(place, &mut out);
            operand_roots(operand, &mut out);
        }
        MirInst::Assign { place, rvalue, .. } => {
            place_roots(place, &mut out);
            rvalue_roots(rvalue, &mut out);
        }
        MirInst::Eval { rvalue, .. } => rvalue_roots(rvalue, &mut out),
        _ => {}
    }
    out
}

fn rvalue_roots(rvalue: &MirRvalue, out: &mut Vec<Root>) {
    match rvalue {
        MirRvalue::Use(op) => operand_roots(op, out),
        MirRvalue::Call { args, .. } => args.iter().for_each(|a| operand_roots(&a.operand, out)),
        MirRvalue::Binary { left, right, .. } | MirRvalue::StrAppendOwned { left, right } => {
            operand_roots(left, out);
            operand_roots(right, out);
        }
        MirRvalue::StructInit { fields, .. } | MirRvalue::StackStructInit { fields, .. } => {
            fields.iter().for_each(|(_, op)| operand_roots(op, out));
        }
        MirRvalue::ListInit(items)
        | MirRvalue::StackListInit(items)
        | MirRvalue::TupleInit(items) => {
            items.iter().for_each(|op| operand_roots(op, out));
        }
        MirRvalue::StringInterp { parts, .. } => parts.iter().for_each(|op| operand_roots(op, out)),
        MirRvalue::UnwrapTry(op)
        | MirRvalue::PropagateTry(op)
        | MirRvalue::VariantTag(op)
        | MirRvalue::VariantField { operand: op, .. } => operand_roots(op, out),
        _ => {}
    }
}

/// Whether every stack-allocated value, and each local it is moved into, is created, used and
/// dead inside one basic block. Then no binding can observe the slot from an earlier iteration
/// after a loop overwrites it, so the same frame slot can be reused.
fn stack_values_stay_in_block(cfg: &avocet_mir::MirCfgBody) -> bool {
    cfg.blocks.iter().enumerate().all(|(bb_idx, bb)| {
        // A block outside every cycle runs at most once, so its slots are never reused.
        if !on_cycle(cfg, bb_idx) {
            return true;
        }
        bb.insts.iter().enumerate().all(|(def_idx, inst)| {
            let MirInst::Assign {
                place,
                rvalue: MirRvalue::StackStructInit { .. } | MirRvalue::StackListInit(_),
                ..
            } = inst
            else {
                return true;
            };
            let mut bound = Vec::new();
            place_roots(place, &mut bound);
            let [definition] = bound[..] else {
                return false;
            };
            // Follow moves of the whole value into further bindings within this block.
            let mut aliases = HashSet::from([definition]);
            for later in &bb.insts[def_idx + 1..] {
                if let MirInst::Assign {
                    place: target @ (MirPlace::Local { .. } | MirPlace::Temp(_)),
                    rvalue: MirRvalue::Use(MirOperand::Place(source)),
                    ..
                } = later
                {
                    let mut source_root = Vec::new();
                    place_roots(source, &mut source_root);
                    if matches!(source, MirPlace::Local { .. } | MirPlace::Temp(_))
                        && aliases.contains(&source_root[0])
                    {
                        let mut target_root = Vec::new();
                        place_roots(target, &mut target_root);
                        aliases.insert(target_root[0]);
                    }
                }
            }
            // A builtin method spells its receiver inside the callee (see `method_call`).
            let alias_names: HashSet<String> = aliases
                .iter()
                .map(|root| match *root {
                    Root::Temp(id) => MirPlace::Temp(avocet_mir::TempId(id)).to_string(),
                    Root::Local(id) => cfg
                        .locals
                        .iter()
                        .find(|l| l.id.0 == id)
                        .map_or_else(String::new, |l| l.name.clone()),
                })
                .collect();
            let mentions = |inst: &MirInst| {
                let spelled_receiver = match inst {
                    MirInst::Assign {
                        rvalue: MirRvalue::Call { callee, .. },
                        ..
                    }
                    | MirInst::Eval {
                        rvalue: MirRvalue::Call { callee, .. },
                        ..
                    } => callee
                        .split(['.', '['])
                        .next()
                        .is_some_and(|root| alias_names.contains(root)),
                    _ => false,
                };
                spelled_receiver || inst_roots(inst).iter().any(|r| aliases.contains(r))
            };
            let term_mentions = |term: &MirTerminator| {
                let mut roots = Vec::new();
                match term {
                    MirTerminator::Return { value: Some(op) }
                    | MirTerminator::SwitchBool { cond: op, .. } => operand_roots(op, &mut roots),
                    _ => {}
                }
                roots.iter().any(|r| aliases.contains(r))
            };
            !bb.insts[..def_idx].iter().any(mentions)
                && !term_mentions(&bb.terminator)
                && cfg.blocks.iter().enumerate().all(|(other_idx, other)| {
                    other_idx == bb_idx
                        || (!other.insts.iter().any(mentions) && !term_mentions(&other.terminator))
                })
        })
    })
}

/// Whether block `start` can reach itself again.
fn on_cycle(cfg: &avocet_mir::MirCfgBody, start: usize) -> bool {
    let mut seen = vec![false; cfg.blocks.len()];
    let mut stack: Vec<usize> = cfg.blocks[start]
        .terminator
        .successors()
        .iter()
        .map(|b| b.0)
        .collect();
    while let Some(bb) = stack.pop() {
        if bb == start {
            return true;
        }
        if bb >= seen.len() || std::mem::replace(&mut seen[bb], true) {
            continue;
        }
        stack.extend(cfg.blocks[bb].terminator.successors().iter().map(|b| b.0));
    }
    false
}

pub(super) fn optional_inner(ty: &Ty) -> &Ty {
    match ty {
        Ty::Optional(inner) => inner,
        _ => ty,
    }
}

fn is_recursive_field(ty: &Ty, name: &str) -> bool {
    matches!(ty, Ty::Optional(inner) if matches!(inner.as_ref(), Ty::Named { name: field_name, args } if field_name == name && args.is_empty()))
}

pub(super) fn stack_object(builder: &mut FunctionBuilder<'_>, ptr_ty: Type, size: usize) -> Value {
    let slot = builder.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (size + 8) as u32,
        3,
    ));
    let header = avocet_rt::ObjHeader::new_static_const().load_raw() as i64;
    let header = builder.ins().iconst(types::I64, header);
    builder.ins().stack_store(header, slot, 0);
    builder.ins().stack_addr(ptr_ty, slot, 8)
}

/// How a box releases an enum it holds: the enum's tagged scanner (`None`: no heap
/// payloads) and the layout of its variants, which gives the size of each box.
type EnumRelease = (Option<FuncId>, Vec<(i64, Vec<Payload>)>);

/// A non-empty tuple the native path builds and releases at its `ValueLayouts` offsets.
pub(super) fn native_tuple(meta: &ProgramMeta<'_>, ty: &Ty) -> bool {
    matches!(ty, Ty::Tuple(elems) if !elems.is_empty()
    && elems.iter().all(|e| {
        matches!(e, Ty::I64 | Ty::U64 | Ty::F64 | Ty::F32 | Ty::Bool | Ty::Str) || narrow_int(e) || list_field(e).is_some() || super::jit_values::is_str_pair_list(e) || managed_field(e) || tagged_box(meta, e) || enum_field(meta, e) || tuple_record(meta, e).is_some() || optional_record(meta, e).is_some() || native_tuple(meta, e)
    }))
}

/// A native record element of a tuple (`(Pt, i64)`), held by pointer like a record field.
fn tuple_record<'a>(meta: &ProgramMeta<'a>, ty: &Ty) -> Option<&'a HirStruct> {
    match ty {
        Ty::Named { args, .. } if args.is_empty() => {
            meta.struct_def(ty).filter(|s| native_record(meta, s, 0))
        }
        _ => None,
    }
}

/// An optional native record (`Item?`), held as null (`none`) or a 16-byte `Some` box released
/// through the second scanner of [`compile_record_scanners`].
pub(super) fn optional_record<'a>(meta: &ProgramMeta<'a>, ty: &Ty) -> Option<&'a HirStruct> {
    match ty {
        Ty::Optional(inner) => tuple_record(meta, inner),
        _ => None,
    }
}

/// A `T?` or `Result<T, E>` held in a record field, tuple element or payload slot as a pointer
/// to its own 16-byte tagged box (`none` is null): `(i64, u8?)`, `r: Result<i64, str>`,
/// `Ok(Some(x))`. Its owner releases it with [`enqueue_tagged_box`]. A `str?`, an optional
/// record and a niche optional keep their own representations.
pub(super) fn tagged_box(meta: &ProgramMeta<'_>, ty: &Ty) -> bool {
    if !matches!(ty, Ty::Optional(_) | Ty::Result { .. })
        || super::jit_ffi::is_niche_optional(ty)
        || managed_drop(ty).is_some()
    {
        return false;
    }
    // A record payload classifies its fields again (`struct S { r: Result<S, str> }`), so a
    // type already being classified ends the search, as in `leaf_enum`.
    let key = ty.to_string();
    if TAGGED_BOX_STACK.with(|stack| stack.borrow().contains(&key)) {
        return false;
    }
    TAGGED_BOX_STACK.with(|stack| stack.borrow_mut().push(key));
    let boxed = optional_record(meta, ty).is_none() && tagged_variants(meta, ty).is_some();
    TAGGED_BOX_STACK.with(|stack| stack.borrow_mut().pop());
    boxed
}

/// Byte size of a non-niche `Optional` or `Result` tagged box (`16` for 0..=8 byte payloads,
/// `24` for 9..=16 byte payloads), or `None` for enums (sized per active variant) and non-boxes.
pub(super) fn tagged_box_size(meta: &ProgramMeta<'_>, ty: &Ty) -> Option<i64> {
    avocet_hir::ValueLayouts::new(meta.structs)
        .tagged_box_size(ty)
        .ok()
        .map(|size| size as i64)
}

/// Releases the [`tagged_box`] word `child` that its owner held: the tagged box goes to the
/// deferred free list, and `scan` (its tagged scanner, if any payload is on the heap) releases
/// the payload when the box is freed.
pub(super) fn enqueue_tagged_box(
    builder: &mut FunctionBuilder<'_>,
    enqueue: cranelift_codegen::ir::FuncRef,
    child: Value,
    box_size: i64,
    scan: Option<cranelift_codegen::ir::FuncRef>,
    ptr_ty: Type,
) {
    let size = builder.ins().iconst(types::I64, box_size);
    let align = builder.ins().iconst(types::I64, 8);
    let scan = match scan {
        Some(scan) => builder.ins().func_addr(ptr_ty, scan),
        None => builder.ins().iconst(ptr_ty, 0),
    };
    builder.ins().call(enqueue, &[child, size, align, scan]);
}

/// A list element that `avocet_list_drop_boxed` releases one fixed-size box at a time: a
/// tuple, or a `T?`/`Result<T, E>` box (also `str?`). Records and leaf enums keep their own
/// list paths.
pub(super) fn boxed_list_elem(meta: &ProgramMeta<'_>, elem: &Ty) -> bool {
    matches!(elem, Ty::Tuple(_)) && native_tuple(meta, elem)
        || matches!(elem, Ty::Optional(_) | Ty::Result { .. })
            && !super::jit_ffi::is_niche_optional(elem)
            && tagged_variants(meta, elem).is_some()
}

/// The box size and child scanner of a [`boxed_list_elem`], as `avocet_list_drop_boxed` and
/// `avocet_enqueue_deferred_child` take them.
pub(super) fn compile_boxed_list_elem<M: Module>(
    module: &mut M,
    rt: &RtFuncs,
    meta: &ProgramMeta<'_>,
    elem: &Ty,
    ptr_ty: Type,
) -> Result<(i64, Option<FuncId>), String> {
    match elem {
        Ty::Tuple(tys) => {
            let scan = if tuple_needs_scanner(tys) {
                Some(compile_tuple_scanner(module, rt, meta, tys, ptr_ty)?)
            } else {
                None
            };
            Ok(((tys.len() * 8) as i64, scan))
        }
        // `Some`/`Ok`/`Err` boxes are an 8-byte tag plus a 1- or 2-word payload slot.
        _ => Ok((
            tagged_box_size(meta, elem).unwrap_or(16),
            compile_tagged_scanner(module, rt, meta, elem, ptr_ty)?,
        )),
    }
}

/// Whether a native tuple holds a heap element its box scanner releases.
pub(super) fn tuple_needs_scanner(elems: &[Ty]) -> bool {
    elems.iter().any(avocet_mir::needs_rc)
}

/// Compiles the child scanner that releases heap elements when the tuple box is freed.
pub(super) fn compile_tuple_scanner<M: Module>(
    module: &mut M,
    rt: &RtFuncs,
    meta: &ProgramMeta<'_>,
    elems: &[Ty],
    ptr_ty: Type,
) -> Result<FuncId, String> {
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(ptr_ty));
    let id = module
        .declare_anonymous_function(&sig)
        .map_err(|e| e.to_string())?;
    let mut ctx = module.make_context();
    ctx.func.signature = sig;
    let drop_str = module.declare_func_in_func(rt.str_drop, &mut ctx.func);
    let drop_list = module.declare_func_in_func(rt.list_drop, &mut ctx.func);
    let drop_str_list = module.declare_func_in_func(rt.list_drop_str, &mut ctx.func);
    let drop_str_pairs = if elems.iter().any(super::jit_values::is_str_pair_list) {
        let mut sig = module.make_signature();
        sig.params.push(AbiParam::new(ptr_ty));
        let id = module
            .declare_function(
                "avocet_list_drop_str_pairs",
                cranelift_module::Linkage::Import,
                &sig,
            )
            .map_err(|e| e.to_string())?;
        Some(module.declare_func_in_func(id, &mut ctx.func))
    } else {
        None
    };
    // Enum elements (`(Node<Msg>, i64)`): the tagged scanner and variant layout of each.
    let mut enum_elems: BTreeMap<usize, EnumRelease> = BTreeMap::new();
    for (index, elem) in elems.iter().enumerate() {
        if enum_field(meta, elem) {
            let variants = tagged_variants(meta, elem)
                .ok_or_else(|| format!("unsupported enum element type {elem}"))?;
            let scanner = compile_tagged_scanner(module, rt, meta, elem, ptr_ty)?;
            enum_elems.insert(index, (scanner, variants));
        }
    }
    // Fixed-size record, nested tuple and tagged box elements, with their own child scanners.
    let mut boxed_elems: BTreeMap<usize, (i64, Option<FuncId>)> = BTreeMap::new();
    for (index, elem) in elems.iter().enumerate() {
        if tagged_box(meta, elem) {
            let scanner = compile_tagged_scanner(module, rt, meta, elem, ptr_ty)?;
            boxed_elems.insert(index, (tagged_box_size(meta, elem).unwrap_or(16), scanner));
        } else if let Ty::Tuple(children) = elem {
            let scanner = if tuple_needs_scanner(children) {
                Some(compile_tuple_scanner(module, rt, meta, children, ptr_ty)?)
            } else {
                None
            };
            let size = avocet_hir::ValueLayouts::new(meta.structs)
                .record_layout(elem)?
                .size;
            boxed_elems.insert(index, (size as i64, scanner));
        } else if let Some(def) = tuple_record(meta, elem) {
            let scanner = if def.fields.iter().any(|f| avocet_mir::needs_rc(&f.ty)) {
                Some(compile_record_scanners(module, rt, meta, def, ptr_ty)?.0)
            } else {
                None
            };
            boxed_elems.insert(index, (meta.struct_payload_size(&def.name) as i64, scanner));
        } else if let Some(def) = optional_record(meta, elem) {
            let scanner = Some(compile_record_scanners(module, rt, meta, def, ptr_ty)?.1);
            boxed_elems.insert(index, (16, scanner));
        }
    }
    let elem_tys: Vec<&Ty> = elems.iter().collect();
    let managed = managed_drop_refs(module, &mut ctx.func, &elem_tys, ptr_ty)?;
    let boxed_refs: HashMap<usize, (i64, Option<cranelift_codegen::ir::FuncRef>)> = boxed_elems
        .iter()
        .map(|(&index, &(size, scanner))| {
            let scanner = scanner.map(|id| module.declare_func_in_func(id, &mut ctx.func));
            (index, (size, scanner))
        })
        .collect();
    let enum_refs: HashMap<usize, Option<cranelift_codegen::ir::FuncRef>> = enum_elems
        .iter()
        .map(|(&index, (scanner, _))| {
            (
                index,
                scanner.map(|id| module.declare_func_in_func(id, &mut ctx.func)),
            )
        })
        .collect();
    let mut builder_ctx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut ctx.func, &mut builder_ctx);
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    let payload = builder.block_params(entry)[0];
    let enqueue = module.declare_func_in_func(rt.enqueue_deferred_child, builder.func);
    for (index, elem) in elems.iter().enumerate() {
        if let Some(&(size, scan)) = boxed_refs.get(&index) {
            let tuple_ty = Ty::Tuple(elems.to_vec());
            let offset = avocet_hir::ValueLayouts::new(&[])
                .field_offset(&tuple_ty, index)
                .unwrap_or(index * 8) as i32;
            let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
            let size = builder.ins().iconst(types::I64, size);
            let align = builder.ins().iconst(types::I64, 8);
            let scan = match scan {
                Some(scan) => builder.ins().func_addr(ptr_ty, scan),
                None => builder.ins().iconst(ptr_ty, 0),
            };
            builder.ins().call(enqueue, &[child, size, align, scan]);
            continue;
        }
        if let Some((_, variants)) = enum_elems.get(&index) {
            let tuple_ty = Ty::Tuple(elems.to_vec());
            let offset = avocet_hir::ValueLayouts::new(&[])
                .field_offset(&tuple_ty, index)
                .unwrap_or(index * 8) as i32;
            let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
            let size = emit_tagged_size(&mut builder, variants, None, child);
            let align = builder.ins().iconst(types::I64, 8);
            let scan = match enum_refs[&index] {
                Some(scan) => builder.ins().func_addr(ptr_ty, scan),
                None => builder.ins().iconst(ptr_ty, 0),
            };
            builder.ins().call(enqueue, &[child, size, align, scan]);
            continue;
        }
        let drop = match elem {
            Ty::Str => drop_str,
            ty if managed_field(ty) => managed[managed_drop(ty).unwrap()],
            Ty::List(e) if **e == Ty::Str => drop_str_list,
            ty if super::jit_values::is_str_pair_list(ty) => drop_str_pairs.unwrap(),
            Ty::List(_) => drop_list,
            _ => continue,
        };
        let tuple_ty = Ty::Tuple(elems.to_vec());
        let offset = avocet_hir::ValueLayouts::new(&[])
            .field_offset(&tuple_ty, index)
            .unwrap_or(index * 8) as i32;
        let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
        builder.ins().call(drop, &[child]);
    }
    builder.ins().return_(&[]);
    builder.seal_all_blocks();
    builder.finalize();
    module
        .define_function(id, &mut ctx)
        .map_err(|e| e.to_string())?;
    Ok(id)
}

/// A record field that holds another record by value-less reference: a non-generic struct
/// other than the record itself.
fn nested_record<'a>(meta: &ProgramMeta<'a>, ty: &Ty, owner: &str) -> Option<&'a HirStruct> {
    match ty {
        Ty::Named { name, args } if args.is_empty() && name != owner => meta.struct_def(ty),
        _ => None,
    }
}

/// A record field that holds an optional reference to another record (`selected: Item?`).
fn optional_nested_record<'a>(
    meta: &ProgramMeta<'a>,
    ty: &Ty,
    owner: &str,
) -> Option<&'a HirStruct> {
    match ty {
        Ty::Optional(inner) => nested_record(meta, inner, owner),
        _ => None,
    }
}

/// A record the native path builds, reads and releases: no type parameters, and every field a
/// value, a `str`, an optional reference to the record itself, or another such record.
/// `depth` bounds the nesting so mutually nested records are rejected.
pub(super) fn native_record(meta: &ProgramMeta<'_>, def: &HirStruct, depth: usize) -> bool {
    depth < 8
        && def.generic_params.is_empty()
        && def.fields.iter().all(|f| {
            // Integers of every width: a field keeps its declared width in memory, and the layout
            // loads and stores extend or narrow it to the word its binding holds.
            matches!(f.ty, Ty::F64 | Ty::F32 | Ty::Bool | Ty::Unit | Ty::Str)
                || f.ty.is_int()
                || word_or_list_field(&f.ty)
                || managed_field(&f.ty)
                || is_recursive_field(&f.ty, &def.name)
                || nested_record(meta, &f.ty, &def.name)
                    .is_some_and(|child| native_record(meta, child, depth + 1))
                || optional_nested_record(meta, &f.ty, &def.name)
                    .is_some_and(|child| native_record(meta, child, depth + 1))
                || enum_field(meta, &f.ty)
                || tagged_box(meta, &f.ty)
                || native_tuple(meta, &widened(&f.ty))
                || matches!(&f.ty, Ty::List(elem) if boxed_list_elem(meta, &widened(elem))
                || list_field(elem).is_some())
                || matches!(&f.ty, Ty::List(elem) if enum_field(meta, elem)
                || nested_record(meta, elem, &def.name)
                    .is_some_and(|child| native_record(meta, child, depth + 1))
                || optional_nested_record(meta, elem, &def.name)
                    .is_some_and(|child| native_record(meta, child, depth + 1)))
        })
}

/// A record field holding a leaf enum box (`m: Msg`, `root: Node<Msg>`), released through
/// the enum's tagged scanner.
pub(super) fn enum_field(meta: &ProgramMeta<'_>, ty: &Ty) -> bool {
    matches!(ty, Ty::Named { .. })
        && meta.struct_def(ty).is_none()
        && leaf_enum_instance(meta, ty).is_some()
}

/// A record field, tuple element or enum payload holding a function value or a list of them:
/// a reference its owner's scanner releases with the returned runtime function.
pub(super) fn managed_drop(ty: &Ty) -> Option<&'static str> {
    match ty {
        Ty::Fn { .. } if super::jit_values::value_kind(ty).is_some() => Some("avocet_closure_drop"),
        Ty::List(elem) if managed_drop(elem) == Some("avocet_closure_drop") => {
            Some("avocet_list_drop_closures")
        }
        Ty::Optional(inner) if **inner == Ty::Str => Some("avocet_optional_str_drop"),
        _ => None,
    }
}

pub(super) fn managed_field(ty: &Ty) -> bool {
    managed_drop(ty).is_some()
}

/// Imports the release function of each managed field type in `tys` (see [`managed_drop`]).
fn managed_drop_refs<M: Module>(
    module: &mut M,
    func: &mut cranelift_codegen::ir::Function,
    tys: &[&Ty],
    ptr_ty: Type,
) -> Result<HashMap<&'static str, cranelift_codegen::ir::FuncRef>, String> {
    let mut refs = HashMap::new();
    for symbol in tys.iter().filter_map(|ty| managed_drop(ty)) {
        if refs.contains_key(symbol) {
            continue;
        }
        let mut sig = module.make_signature();
        sig.params.push(AbiParam::new(ptr_ty));
        let id = module
            .declare_function(symbol, cranelift_module::Linkage::Import, &sig)
            .map_err(|e| e.to_string())?;
        refs.insert(symbol, module.declare_func_in_func(id, func));
    }
    Ok(refs)
}

pub(super) fn compile_record_scanners<M: Module>(
    module: &mut M,
    rt: &RtFuncs,
    meta: &ProgramMeta<'_>,
    def: &HirStruct,
    ptr_ty: Type,
) -> Result<(FuncId, FuncId), String> {
    // Nested records release their own children: their scanners are compiled first.
    // Ordered maps: the function references below are declared in key order, so the
    // scanner's CLIF does not depend on hash order (DESIGN-CG-007).
    let mut nested: BTreeMap<String, (i64, Option<FuncId>)> = BTreeMap::new();
    let mut optional_nested: BTreeMap<String, FuncId> = BTreeMap::new();
    for field in &def.fields {
        if let Some(child) = nested_record(meta, &field.ty, &def.name)
            && !nested.contains_key(&child.name)
        {
            let scan = if child.fields.iter().any(|f| avocet_mir::needs_rc(&f.ty)) {
                Some(compile_record_scanners(module, rt, meta, child, ptr_ty)?.0)
            } else {
                None
            };
            let child_ty = Ty::Named {
                name: child.name.clone(),
                args: Vec::new(),
            };
            let size = avocet_hir::ValueLayouts::new(meta.structs)
                .record_layout(&child_ty)
                .map_or(child.fields.len().max(1) * 8, |layout| layout.size)
                as i64;
            nested.insert(child.name.clone(), (size, scan));
        } else if let Some(child) = optional_nested_record(meta, &field.ty, &def.name)
            && !optional_nested.contains_key(&child.name)
        {
            let opt_scan = compile_record_scanners(module, rt, meta, child, ptr_ty)?.1;
            optional_nested.insert(child.name.clone(), opt_scan);
        }
    }
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(ptr_ty));
    let record = module
        .declare_anonymous_function(&sig)
        .map_err(|e| e.to_string())?;
    let optional = module
        .declare_anonymous_function(&sig)
        .map_err(|e| e.to_string())?;
    let optional_str_drop = if def
        .fields
        .iter()
        .any(|field| matches!(&field.ty, Ty::Optional(inner) if **inner == Ty::Str))
    {
        Some(
            module
                .declare_function(
                    "avocet_optional_str_drop",
                    cranelift_module::Linkage::Import,
                    &sig,
                )
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };
    let field_tys: Vec<&Ty> = def.fields.iter().map(|f| &f.ty).collect();
    // Tuple fields (`p: (i64, str)`), held as the widened tuple their binding built: the box
    // size and scanner of each.
    let mut tuple_fields: BTreeMap<String, (i64, Option<FuncId>)> = BTreeMap::new();
    for field in &def.fields {
        let ty = widened(&field.ty);
        if let Ty::Tuple(elems) = &ty
            && native_tuple(meta, &ty)
            && !tuple_fields.contains_key(&field.ty.to_string())
        {
            let scan = if tuple_needs_scanner(elems) {
                Some(compile_tuple_scanner(module, rt, meta, elems, ptr_ty)?)
            } else {
                None
            };
            let size = avocet_hir::ValueLayouts::new(meta.structs)
                .record_layout(&ty)
                .map_or(elems.len() * 8, |layout| layout.size) as i64;
            tuple_fields.insert(field.ty.to_string(), (size, scan));
        }
    }
    // Tagged box fields (`v: u8?`, `r: Result<i64, str>`, `id: Id<Item>??`): size and scanner.
    let mut box_scanners: BTreeMap<String, (i64, Option<FuncId>)> = BTreeMap::new();
    for field in &def.fields {
        if !is_recursive_field(&field.ty, &def.name)
            && optional_nested_record(meta, &field.ty, &def.name).is_none()
            && tagged_box(meta, &field.ty)
            && !box_scanners.contains_key(&field.ty.to_string())
        {
            let size = tagged_box_size(meta, &field.ty).unwrap_or(16);
            let scanner = compile_tagged_scanner(module, rt, meta, &field.ty, ptr_ty)?;
            box_scanners.insert(field.ty.to_string(), (size, scanner));
        }
    }
    // Enum fields: the tagged scanner and variant layout of each enum type.
    let mut enum_scanners: BTreeMap<String, EnumRelease> = BTreeMap::new();
    for field in &def.fields {
        if enum_field(meta, &field.ty) && !enum_scanners.contains_key(&field.ty.to_string()) {
            let variants = tagged_variants(meta, &field.ty)
                .ok_or_else(|| format!("unsupported enum field type {}", field.ty))?;
            let scanner = compile_tagged_scanner(module, rt, meta, &field.ty, ptr_ty)?;
            enum_scanners.insert(field.ty.to_string(), (scanner, variants));
        }
    }
    // Lists of enum boxes (`[Node<Msg>]`): the sizer and scanner of each element type; lists
    // of records (`[Item]`): the record size and scanner.
    let mut enum_lists: BTreeMap<String, (FuncId, Option<FuncId>)> = BTreeMap::new();
    let mut record_lists: BTreeMap<String, (i64, Option<FuncId>)> = BTreeMap::new();
    for field in &def.fields {
        let Ty::List(elem) = &field.ty else {
            continue;
        };
        let key = elem.to_string();
        if enum_field(meta, elem) && !enum_lists.contains_key(&key) {
            let sizer = compile_tagged_sizer(module, meta, elem, ptr_ty)?;
            let scan = compile_tagged_scanner(module, rt, meta, elem, ptr_ty)?;
            enum_lists.insert(key, (sizer, scan));
        } else if let Some(child) = nested_record(meta, elem, &def.name)
            && !record_lists.contains_key(&key)
        {
            let scan = if child.fields.iter().any(|f| avocet_mir::needs_rc(&f.ty)) {
                Some(compile_record_scanners(module, rt, meta, child, ptr_ty)?.0)
            } else {
                None
            };
            let size = avocet_hir::ValueLayouts::new(meta.structs)
                .record_layout(elem)
                .map_or(child.fields.len().max(1) * 8, |layout| layout.size)
                as i64;
            record_lists.insert(key, (size, scan));
        } else if let Some(child) = optional_nested_record(meta, elem, &def.name)
            && !record_lists.contains_key(&key)
        {
            let scan = Some(compile_record_scanners(module, rt, meta, child, ptr_ty)?.1);
            record_lists.insert(key, (16, scan));
        } else if boxed_list_elem(meta, &widened(elem)) && !record_lists.contains_key(&key) {
            // Tuples and `T?`/`Result` boxes (`[(i64, str)]`, `[u8?]`): fixed-size boxes.
            let release = compile_boxed_list_elem(module, rt, meta, &widened(elem), ptr_ty)?;
            record_lists.insert(key, release);
        }
    }
    for (id, is_optional) in [(record, false), (optional, true)] {
        let mut ctx = module.make_context();
        let managed = managed_drop_refs(module, &mut ctx.func, &field_tys, ptr_ty)?;
        let list_drop_sized = if enum_lists.is_empty() {
            None
        } else {
            let index =
                avocet_rt::core_fn_index("avocet_list_drop_sized").expect("sized list drop ABI");
            Some(module.declare_func_in_func(rt.core[index], &mut ctx.func))
        };
        let list_drop_boxed = module.declare_func_in_func(rt.list_drop_boxed, &mut ctx.func);
        let enum_list_refs: HashMap<
            String,
            (
                cranelift_codegen::ir::FuncRef,
                Option<cranelift_codegen::ir::FuncRef>,
            ),
        > = enum_lists
            .iter()
            .map(|(key, (sizer, scan))| {
                (
                    key.clone(),
                    (
                        module.declare_func_in_func(*sizer, &mut ctx.func),
                        scan.map(|id| module.declare_func_in_func(id, &mut ctx.func)),
                    ),
                )
            })
            .collect();
        let record_list_refs: HashMap<String, (i64, Option<cranelift_codegen::ir::FuncRef>)> =
            record_lists
                .iter()
                .map(|(key, (size, scan))| {
                    (
                        key.clone(),
                        (
                            *size,
                            scan.map(|id| module.declare_func_in_func(id, &mut ctx.func)),
                        ),
                    )
                })
                .collect();
        let box_refs: HashMap<String, (i64, Option<cranelift_codegen::ir::FuncRef>)> = box_scanners
            .iter()
            .map(|(key, (size, scan))| {
                (
                    key.clone(),
                    (
                        *size,
                        scan.map(|id| module.declare_func_in_func(id, &mut ctx.func)),
                    ),
                )
            })
            .collect();
        let enum_refs: HashMap<String, Option<cranelift_codegen::ir::FuncRef>> = enum_scanners
            .iter()
            .map(|(key, (scan, _))| {
                (
                    key.clone(),
                    scan.map(|id| module.declare_func_in_func(id, &mut ctx.func)),
                )
            })
            .collect();
        ctx.func.signature = sig.clone();
        let drop_str = module.declare_func_in_func(rt.str_drop, &mut ctx.func);
        let drop_list = module.declare_func_in_func(rt.list_drop, &mut ctx.func);
        let drop_str_list = module.declare_func_in_func(rt.list_drop_str, &mut ctx.func);
        let drop_list_lists = module.declare_func_in_func(rt.list_drop_lists, &mut ctx.func);
        let enqueue = module.declare_func_in_func(rt.enqueue_deferred_child, &mut ctx.func);
        let tuple_refs: HashMap<String, (i64, Option<cranelift_codegen::ir::FuncRef>)> =
            tuple_fields
                .iter()
                .map(|(key, (size, scan))| {
                    (
                        key.clone(),
                        (
                            *size,
                            scan.map(|id| module.declare_func_in_func(id, &mut ctx.func)),
                        ),
                    )
                })
                .collect();
        let optional_str_drop =
            optional_str_drop.map(|id| module.declare_func_in_func(id, &mut ctx.func));
        let child_scan =
            module.declare_func_in_func(if is_optional { record } else { optional }, &mut ctx.func);
        let record_ty = Ty::Named {
            name: def.name.clone(),
            args: Vec::new(),
        };
        let layouts = avocet_hir::ValueLayouts::new(meta.structs);
        let nested_refs: HashMap<String, (i64, Option<cranelift_codegen::ir::FuncRef>)> = nested
            .iter()
            .map(|(name, &(size, scan))| {
                let scan = scan.map(|id| module.declare_func_in_func(id, &mut ctx.func));
                (name.clone(), (size, scan))
            })
            .collect();
        let optional_nested_refs: HashMap<String, cranelift_codegen::ir::FuncRef> = optional_nested
            .iter()
            .map(|(name, &scan)| {
                (
                    name.clone(),
                    module.declare_func_in_func(scan, &mut ctx.func),
                )
            })
            .collect();
        let mut builder_ctx = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut ctx.func, &mut builder_ctx);
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        let payload = builder.block_params(entry)[0];
        let queue_child = |builder: &mut FunctionBuilder<'_>, offset, size| {
            let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
            let size = builder.ins().iconst(types::I64, size);
            let align = builder.ins().iconst(types::I64, 8);
            let scan = builder.ins().func_addr(ptr_ty, child_scan);
            builder.ins().call(enqueue, &[child, size, align, scan]);
        };
        if is_optional {
            let size = layouts
                .record_layout(&record_ty)
                .map_or(def.fields.len().max(1) * 8, |layout| layout.size)
                as i64;
            queue_child(&mut builder, 8, size);
        } else {
            for (index, field) in def.fields.iter().enumerate() {
                let offset = layouts.field_offset(&record_ty, index).unwrap_or(index * 8) as i32;
                if field.ty == Ty::Str {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    builder.ins().call(drop_str, &[child]);
                } else if let Some(symbol) = managed_drop(&field.ty) {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    builder.ins().call(managed[symbol], &[child]);
                } else if let Ty::List(elem) = &field.ty
                    && let Some(&(sizer, scan)) = enum_list_refs.get(&elem.to_string())
                {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let sizer = builder.ins().func_addr(ptr_ty, sizer);
                    let scan = match scan {
                        Some(scan) => builder.ins().func_addr(ptr_ty, scan),
                        None => builder.ins().iconst(ptr_ty, 0),
                    };
                    builder
                        .ins()
                        .call(list_drop_sized.unwrap(), &[child, sizer, scan]);
                } else if let Ty::List(elem) = &field.ty
                    && let Some(&(size, scan)) = record_list_refs.get(&elem.to_string())
                {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let size = builder.ins().iconst(types::I64, size);
                    let scan = match scan {
                        Some(scan) => builder.ins().func_addr(ptr_ty, scan),
                        None => builder.ins().iconst(ptr_ty, 0),
                    };
                    builder.ins().call(list_drop_boxed, &[child, size, scan]);
                } else if enum_field(meta, &field.ty) {
                    let key = field.ty.to_string();
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let size = emit_tagged_size(&mut builder, &enum_scanners[&key].1, None, child);
                    let align = builder.ins().iconst(types::I64, 8);
                    let scan = match enum_refs[&key] {
                        Some(scan) => builder.ins().func_addr(ptr_ty, scan),
                        None => builder.ins().iconst(ptr_ty, 0),
                    };
                    builder.ins().call(enqueue, &[child, size, align, scan]);
                } else if let Some(strings) = list_field(&field.ty) {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let drop = if strings { drop_str_list } else { drop_list };
                    builder.ins().call(drop, &[child]);
                } else if let Ty::List(elem) = &field.ty
                    && let Some(strings) = list_field(elem)
                {
                    // `[[i64]]`, `[[str]]`: each inner list loses the outer list's reference.
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let strings = builder.ins().iconst(types::I8, i64::from(strings));
                    builder.ins().call(drop_list_lists, &[child, strings]);
                } else if let Some(&(size, scan)) = tuple_refs.get(&field.ty.to_string()) {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let size = builder.ins().iconst(types::I64, size);
                    let align = builder.ins().iconst(types::I64, 8);
                    let scan = match scan {
                        Some(scan) => builder.ins().func_addr(ptr_ty, scan),
                        None => builder.ins().iconst(ptr_ty, 0),
                    };
                    builder.ins().call(enqueue, &[child, size, align, scan]);
                } else if matches!(&field.ty, Ty::Optional(inner) if **inner == Ty::Str) {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    builder.ins().call(optional_str_drop.unwrap(), &[child]);
                } else if let Some(&(size, scan)) = box_refs.get(&field.ty.to_string()) {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    enqueue_tagged_box(&mut builder, enqueue, child, size, scan, ptr_ty);
                } else if is_recursive_field(&field.ty, &def.name) {
                    queue_child(&mut builder, offset, 16);
                } else if let Some(child_def) = nested_record(meta, &field.ty, &def.name) {
                    let (size, scan) = nested_refs[&child_def.name];
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let size = builder.ins().iconst(types::I64, size);
                    let align = builder.ins().iconst(types::I64, 8);
                    let scan = match scan {
                        Some(func) => builder.ins().func_addr(ptr_ty, func),
                        None => builder.ins().iconst(ptr_ty, 0),
                    };
                    builder.ins().call(enqueue, &[child, size, align, scan]);
                } else if let Some(child_def) = optional_nested_record(meta, &field.ty, &def.name) {
                    let scan = optional_nested_refs[&child_def.name];
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let size = builder.ins().iconst(types::I64, 16);
                    let align = builder.ins().iconst(types::I64, 8);
                    let scan = builder.ins().func_addr(ptr_ty, scan);
                    builder.ins().call(enqueue, &[child, size, align, scan]);
                }
            }
        }
        builder.ins().return_(&[]);
        builder.seal_all_blocks();
        builder.finalize();
        module
            .define_function(id, &mut ctx)
            .map_err(|e| e.to_string())?;
    }
    Ok((record, optional))
}

fn compile_planned_variant_sizer<M: Module>(
    module: &mut M,
    variants: &[Vec<usize>],
    ptr_ty: Type,
) -> Result<FuncId, String> {
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(ptr_ty));
    sig.returns.push(AbiParam::new(types::I64));
    let id = module
        .declare_anonymous_function(&sig)
        .map_err(|e| e.to_string())?;
    let mut ctx = module.make_context();
    ctx.func.signature = sig;
    let mut builder_ctx = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut builder_ctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let value = b.block_params(entry)[0];
    let tag = b.ins().load(types::I64, MemFlags::new(), value, 0);
    let mut size = b.ins().iconst(
        types::I64,
        variants.first().map_or(8, |v| (1 + v.len()) * 8) as i64,
    );
    for (tag_value, fields) in variants.iter().enumerate().skip(1) {
        let matches = b.ins().icmp_imm(IntCC::Equal, tag, tag_value as i64);
        let variant_size = b.ins().iconst(types::I64, ((1 + fields.len()) * 8) as i64);
        size = b.ins().select(matches, variant_size, size);
    }
    b.ins().return_(&[size]);
    b.seal_all_blocks();
    b.finalize();
    module
        .define_function(id, &mut ctx)
        .map_err(|e| e.to_string())?;
    Ok(id)
}

/// Generate release functions and child scanners for a finite plan graph. Declare every
/// function first so a recursive record can refer back to its own scanner without expanding it.
fn compile_planned_release<M: Module>(
    module: &mut M,
    rt: &RtFuncs,
    layouts: &avocet_hir::ValueLayouts<'_>,
    plan: &avocet_mir::MapValuePlan,
    ptr_ty: Type,
) -> Result<FuncId, String> {
    use avocet_mir::{ReleaseClass, RuntimeRelease};
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(ptr_ty));
    let mut releases = Vec::with_capacity(plan.nodes.len());
    let mut scanners = Vec::with_capacity(plan.nodes.len());
    for node in &plan.nodes {
        releases.push(
            module
                .declare_anonymous_function(&sig)
                .map_err(|e| e.to_string())?,
        );
        scanners.push(
            if matches!(
                node.release,
                ReleaseClass::Product { .. } | ReleaseClass::Variant { .. }
            ) {
                Some(
                    module
                        .declare_anonymous_function(&sig)
                        .map_err(|e| e.to_string())?,
                )
            } else {
                None
            },
        );
    }
    for (index, node) in plan.nodes.iter().enumerate() {
        if let Some(scanner) = scanners[index] {
            let mut ctx = module.make_context();
            ctx.func.signature = sig.clone();
            let refs: Vec<_> = releases
                .iter()
                .map(|id| module.declare_func_in_func(*id, &mut ctx.func))
                .collect();
            let mut builder_ctx = FunctionBuilderContext::new();
            let mut b = FunctionBuilder::new(&mut ctx.func, &mut builder_ctx);
            let entry = b.create_block();
            b.append_block_params_for_function_params(entry);
            b.switch_to_block(entry);
            let payload = b.block_params(entry)[0];
            let emit_fields = |b: &mut FunctionBuilder<'_>, fields: &[(usize, usize)]| {
                for &(offset, child) in fields {
                    if !matches!(plan.nodes[child].release, ReleaseClass::Trivial) {
                        let value = b
                            .ins()
                            .load(ptr_ty, MemFlags::new(), payload, offset as i32);
                        b.ins().call(refs[child], &[value]);
                    }
                }
            };
            match &node.release {
                ReleaseClass::Product { fields } => emit_fields(&mut b, fields),
                ReleaseClass::Variant { variants } => {
                    let tag = b.ins().load(types::I64, MemFlags::new(), payload, 0);
                    let done = b.create_block();
                    for (variant, children) in variants.iter().enumerate() {
                        let selected = b.create_block();
                        let next = b.create_block();
                        let equal = b.ins().icmp_imm(IntCC::Equal, tag, variant as i64);
                        b.ins().brif(equal, selected, &[], next, &[]);
                        b.switch_to_block(selected);
                        let fields: Vec<_> = children
                            .iter()
                            .enumerate()
                            .map(|(i, child)| (8 + i * 8, *child))
                            .collect();
                        emit_fields(&mut b, &fields);
                        b.ins().jump(done, &[]);
                        b.switch_to_block(next);
                    }
                    b.ins().jump(done, &[]);
                    b.switch_to_block(done);
                }
                _ => unreachable!(),
            }
            b.ins().return_(&[]);
            b.seal_all_blocks();
            b.finalize();
            module
                .define_function(scanner, &mut ctx)
                .map_err(|e| e.to_string())?;
        }

        let mut ctx = module.make_context();
        ctx.func.signature = sig.clone();
        let drop_str = module.declare_func_in_func(rt.str_drop, &mut ctx.func);
        let drop_list = module.declare_func_in_func(rt.list_drop, &mut ctx.func);
        let drop_str_list = module.declare_func_in_func(rt.list_drop_str, &mut ctx.func);
        let drop_lists = module.declare_func_in_func(rt.list_drop_lists, &mut ctx.func);
        let drop_boxed = module.declare_func_in_func(rt.list_drop_boxed, &mut ctx.func);
        let drop_deferred = module.declare_func_in_func(rt.drop_deferred, &mut ctx.func);
        let scan = scanners[index].map(|id| module.declare_func_in_func(id, &mut ctx.func));
        let mut builder_ctx = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut builder_ctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let value = b.block_params(entry)[0];
        match &node.release {
            ReleaseClass::Trivial => {}
            ReleaseClass::Runtime(RuntimeRelease::String) => {
                b.ins().call(drop_str, &[value]);
            }
            ReleaseClass::Runtime(kind) => {
                let symbol = match kind {
                    RuntimeRelease::String => unreachable!(),
                    RuntimeRelease::Map => "avocet_map_drop_v1",
                    RuntimeRelease::Closure => "avocet_closure_drop",
                    RuntimeRelease::Pool => "avocet_arena_drop",
                    RuntimeRelease::PythonObject => "avocet_py_object_drop",
                    RuntimeRelease::PythonError => "avocet_py_error_drop",
                    RuntimeRelease::Tensor => "avocet_tensor_drop",
                    RuntimeRelease::Database => "avocet_db_drop",
                    RuntimeRelease::Network => "avocet_net_drop",
                };
                let core = avocet_rt::core_fn_index(symbol)
                    .ok_or_else(|| format!("missing runtime release {symbol}"))?;
                let drop = module.declare_func_in_func(rt.core[core], b.func);
                b.ins().call(drop, &[value]);
            }
            ReleaseClass::List(child) => match plan.nodes[*child].release {
                ReleaseClass::Trivial => {
                    b.ins().call(drop_list, &[value]);
                }
                ReleaseClass::Runtime(RuntimeRelease::String) => {
                    b.ins().call(drop_str_list, &[value]);
                }
                ReleaseClass::Runtime(RuntimeRelease::Closure) => {
                    let core = avocet_rt::core_fn_index("avocet_list_drop_closures")
                        .ok_or("missing runtime release avocet_list_drop_closures")?;
                    let drop = module.declare_func_in_func(rt.core[core], b.func);
                    b.ins().call(drop, &[value]);
                }
                ReleaseClass::List(inner) => {
                    let strings = matches!(
                        plan.nodes[inner].release,
                        ReleaseClass::Runtime(RuntimeRelease::String)
                    );
                    let strings = b.ins().iconst(types::I8, i64::from(strings));
                    b.ins().call(drop_lists, &[value, strings]);
                }
                ReleaseClass::Product { .. } | ReleaseClass::Variant { .. } => {
                    let elem = &plan.nodes[*child];
                    let scan = module
                        .declare_func_in_func(scanners[*child].expect("element scanner"), b.func);
                    let scan = b.ins().func_addr(ptr_ty, scan);
                    let fixed_size = match &elem.release {
                        ReleaseClass::Product { .. } => Some(layouts.record_layout(&elem.ty)?.size),
                        ReleaseClass::Variant { .. }
                            if matches!(elem.ty, Ty::Optional(_) | Ty::Result { .. }) =>
                        {
                            Some(layouts.tagged_box_size(&elem.ty)?)
                        }
                        ReleaseClass::Variant { variants }
                            if variants
                                .iter()
                                .all(|v| v.len() == variants.first().map_or(0, Vec::len)) =>
                        {
                            Some((1 + variants.first().map_or(0, Vec::len)) * 8)
                        }
                        _ => None,
                    };
                    if let Some(size) = fixed_size {
                        let size = b.ins().iconst(types::I64, size as i64);
                        b.ins().call(drop_boxed, &[value, size, scan]);
                    } else {
                        let ReleaseClass::Variant { variants } = &elem.release else {
                            unreachable!()
                        };
                        let sizer = compile_planned_variant_sizer(module, variants, ptr_ty)?;
                        let sizer = module.declare_func_in_func(sizer, b.func);
                        let sizer = b.ins().func_addr(ptr_ty, sizer);
                        let core = avocet_rt::core_fn_index("avocet_list_drop_sized")
                            .ok_or("missing runtime release avocet_list_drop_sized")?;
                        let drop = module.declare_func_in_func(rt.core[core], b.func);
                        b.ins().call(drop, &[value, sizer, scan]);
                    }
                }
                _ => return Err(format!("unsupported planned list release for {}", node.ty)),
            },
            ReleaseClass::Product { .. } | ReleaseClass::Variant { .. } => {
                // An enum's size depends on its active tag, so do not inspect a null optional.
                let live = b.create_block();
                let done = b.create_block();
                let non_null = b.ins().icmp_imm(IntCC::NotEqual, value, 0);
                b.ins().brif(non_null, live, &[], done, &[]);
                b.switch_to_block(live);
                let size = match &node.release {
                    ReleaseClass::Product { .. } => {
                        let layout = layouts.record_layout(&node.ty)?;
                        b.ins().iconst(types::I64, layout.size as i64)
                    }
                    ReleaseClass::Variant { .. }
                        if matches!(node.ty, Ty::Optional(_) | Ty::Result { .. }) =>
                    {
                        b.ins()
                            .iconst(types::I64, layouts.tagged_box_size(&node.ty)? as i64)
                    }
                    ReleaseClass::Variant { variants } => {
                        let tag = b.ins().load(types::I64, MemFlags::new(), value, 0);
                        let mut size = b.ins().iconst(
                            types::I64,
                            variants.first().map_or(8, |v| (1 + v.len()) * 8) as i64,
                        );
                        for (tag_value, fields) in variants.iter().enumerate().skip(1) {
                            let matches = b.ins().icmp_imm(IntCC::Equal, tag, tag_value as i64);
                            let variant_size =
                                b.ins().iconst(types::I64, ((1 + fields.len()) * 8) as i64);
                            size = b.ins().select(matches, variant_size, size);
                        }
                        size
                    }
                    _ => unreachable!(),
                };
                let align = b.ins().iconst(types::I64, 8);
                let scan = b.ins().func_addr(ptr_ty, scan.expect("box scanner"));
                b.ins().call(drop_deferred, &[value, size, align, scan]);
                b.ins().jump(done, &[]);
                b.switch_to_block(done);
            }
        }
        b.ins().return_(&[]);
        b.seal_all_blocks();
        b.finalize();
        module
            .define_function(releases[index], &mut ctx)
            .map_err(|e| e.to_string())?;
    }
    Ok(releases[plan.root])
}

/// Builds pointer-slot Map callbacks from the concrete shared ownership plan.
pub(crate) const MAP_DESCRIPTOR_ABI_V1: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapDescriptorSummary {
    pub abi_version: u32,
    pub flags: u32,
    pub size: usize,
    pub align: usize,
    pub has_clone: bool,
    pub has_drop: bool,
}

/// Computes the Cranelift `ValueDescriptorV1` contract for a concrete Map value type from the
/// shared MIR `MapValuePlan`.
pub fn map_descriptor_summary(
    layouts: &avocet_hir::ValueLayouts<'_>,
    enums: &[avocet_hir::HirEnum],
    ty: &Ty,
) -> Result<MapDescriptorSummary, String> {
    let plan = avocet_mir::MapValuePlanner::new(layouts, enums)
        .plan(ty)
        .map_err(|error| format!("unsupported Map value {error}"))?;
    let root = plan.root();
    let managed = !matches!(root.release, avocet_mir::ReleaseClass::Trivial);
    Ok(MapDescriptorSummary {
        abi_version: MAP_DESCRIPTOR_ABI_V1,
        flags: 0,
        size: root.layout.size,
        align: root.layout.align,
        has_clone: managed,
        has_drop: managed,
    })
}

/// Module-lifetime cache of read-only `ValueDescriptorV1` constants and typed callbacks,
/// keyed by `(concrete_type, abi_version)`.
#[derive(Default)]
pub(crate) struct MapDescriptorCache {
    descriptors: HashMap<(Ty, u32), cranelift_module::DataId>,
    clone_ptr_callback: Option<FuncId>,
    drop_callbacks: HashMap<(Ty, u32), FuncId>,
}

impl MapDescriptorCache {
    #[cfg(test)]
    pub(crate) fn descriptor_count(&self) -> usize {
        self.descriptors.len()
    }

    #[cfg(test)]
    pub(crate) fn callback_count(&self) -> usize {
        usize::from(self.clone_ptr_callback.is_some()) + self.drop_callbacks.len()
    }

    /// Returns the module-lifetime `DataId` for `ty`'s `ValueDescriptorV1` and its validated
    /// `MapValuePlan`, defining the descriptor and any required callbacks at most once per
    /// `(concrete type, ABI version)` in the module.
    pub(crate) fn get_or_define<M: Module>(
        &mut self,
        module: &mut M,
        rt: &RtFuncs,
        meta: &ProgramMeta<'_>,
        ty: &Ty,
        ptr_ty: Type,
    ) -> Result<(cranelift_module::DataId, avocet_mir::MapValuePlan), String> {
        let layouts = avocet_hir::ValueLayouts::new(meta.structs);
        let plan = avocet_mir::MapValuePlanner::new(&layouts, meta.enums)
            .plan(ty)
            .map_err(|error| format!("unsupported Map value {error}"))?;
        let key = (ty.clone(), MAP_DESCRIPTOR_ABI_V1);
        if let Some(&data_id) = self.descriptors.get(&key) {
            return Ok((data_id, plan));
        }
        let layout = &plan.root().layout;
        let callbacks = if matches!(plan.root().release, avocet_mir::ReleaseClass::Trivial) {
            None
        } else {
            if layout.size != 8 || layout.align != 8 {
                return Err(format!(
                    "managed Map value '{ty}' must have 8-byte pointer layout, got {}/{}",
                    layout.size, layout.align
                ));
            }
            let clone_id = match self.clone_ptr_callback {
                Some(id) => id,
                None => {
                    let id = compile_map_ptr_clone_callback(module, rt, ptr_ty)?;
                    self.clone_ptr_callback = Some(id);
                    id
                }
            };
            let drop_id = compile_map_value_drop_callback(module, rt, &layouts, &plan, ptr_ty)?;
            self.drop_callbacks.insert(key.clone(), drop_id);
            Some((clone_id, drop_id))
        };

        let mut bytes = [0u8; 40];
        bytes[0..4].copy_from_slice(&MAP_DESCRIPTOR_ABI_V1.to_ne_bytes());
        bytes[4..8].copy_from_slice(&0u32.to_ne_bytes());
        bytes[8..16].copy_from_slice(&(layout.size as u64).to_ne_bytes());
        bytes[16..24].copy_from_slice(&(layout.align as u64).to_ne_bytes());
        let mut desc = cranelift_module::DataDescription::new();
        desc.set_align(8);
        desc.define(bytes.into());
        if let Some((clone_id, drop_id)) = callbacks {
            let clone_ref = module.declare_func_in_data(clone_id, &mut desc);
            let drop_ref = module.declare_func_in_data(drop_id, &mut desc);
            desc.write_function_addr(24, clone_ref);
            desc.write_function_addr(32, drop_ref);
        }
        let data_id = module
            .declare_anonymous_data(false, false)
            .map_err(|e| e.to_string())?;
        module
            .define_data(data_id, &desc)
            .map_err(|e| e.to_string())?;
        self.descriptors.insert(key, data_id);
        Ok((data_id, plan))
    }
}

fn compile_map_ptr_clone_callback<M: Module>(
    module: &mut M,
    rt: &RtFuncs,
    ptr_ty: Type,
) -> Result<FuncId, String> {
    let mut clone_sig = module.make_signature();
    clone_sig
        .params
        .extend([AbiParam::new(ptr_ty), AbiParam::new(ptr_ty)]);
    clone_sig.returns.push(AbiParam::new(types::I32));
    let clone_id = module
        .declare_anonymous_function(&clone_sig)
        .map_err(|e| e.to_string())?;
    let mut clone_ctx = module.make_context();
    clone_ctx.func.signature = clone_sig;
    let dup = module.declare_func_in_func(rt.dup, &mut clone_ctx.func);
    let mut clone_builder_ctx = FunctionBuilderContext::new();
    let mut clone_builder = FunctionBuilder::new(&mut clone_ctx.func, &mut clone_builder_ctx);
    let clone_entry = clone_builder.create_block();
    clone_builder.append_block_params_for_function_params(clone_entry);
    clone_builder.switch_to_block(clone_entry);
    let params = clone_builder.block_params(clone_entry).to_vec();
    let value = clone_builder
        .ins()
        .load(ptr_ty, MemFlags::new(), params[1], 0);
    clone_builder.ins().call(dup, &[value]);
    clone_builder
        .ins()
        .store(MemFlags::new(), value, params[0], 0);
    let ok = clone_builder.ins().iconst(types::I32, 0);
    clone_builder.ins().return_(&[ok]);
    clone_builder.seal_all_blocks();
    clone_builder.finalize();
    module
        .define_function(clone_id, &mut clone_ctx)
        .map_err(|e| e.to_string())?;
    Ok(clone_id)
}

fn compile_map_value_drop_callback<M: Module>(
    module: &mut M,
    rt: &RtFuncs,
    layouts: &avocet_hir::ValueLayouts<'_>,
    plan: &avocet_mir::MapValuePlan,
    ptr_ty: Type,
) -> Result<FuncId, String> {
    let release = compile_planned_release(module, rt, layouts, plan, ptr_ty)?;
    let mut drop_sig = module.make_signature();
    drop_sig.params.push(AbiParam::new(ptr_ty));
    let drop_id = module
        .declare_anonymous_function(&drop_sig)
        .map_err(|e| e.to_string())?;
    let mut drop_ctx = module.make_context();
    drop_ctx.func.signature = drop_sig;
    let release = module.declare_func_in_func(release, &mut drop_ctx.func);
    let mut drop_builder_ctx = FunctionBuilderContext::new();
    let mut drop_builder = FunctionBuilder::new(&mut drop_ctx.func, &mut drop_builder_ctx);
    let drop_entry = drop_builder.create_block();
    drop_builder.append_block_params_for_function_params(drop_entry);
    drop_builder.switch_to_block(drop_entry);
    let slot = drop_builder.block_params(drop_entry)[0];
    let value = drop_builder.ins().load(ptr_ty, MemFlags::new(), slot, 0);
    drop_builder.ins().call(release, &[value]);
    drop_builder.ins().return_(&[]);
    drop_builder.seal_all_blocks();
    drop_builder.finalize();
    module
        .define_function(drop_id, &mut drop_ctx)
        .map_err(|e| e.to_string())?;
    Ok(drop_id)
}

/// What a tagged box stores in one payload slot, as far as releasing it is concerned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Payload {
    Scalar,
    Managed(&'static str),
    Str,
    /// A native record (see [`native_record`]), by struct name.
    Record(String),
    /// An optional native record (`Item?`), released through its optional scanner.
    OptionalRecord(String),
    /// A leaf enum (see [`leaf_enum`]), by its type (`Msg`, `Node<Msg>`).
    Enum(Ty),
    /// A list of values (`false`) or of strings (`true`).
    List(bool),
    /// A List of scalar or string Lists, released by `avocet_list_drop_lists`.
    ListLists(bool),
    /// A tuple using the native word layout.
    Tuple(Vec<Ty>),
    /// A list of leaf enum boxes of this type, such as the children of a tree node, released by
    /// `avocet_list_drop_sized`.
    EnumList(Ty),
    /// A list of native records (`[Stop]`), released by `avocet_list_drop_boxed`.
    RecordList(String),
    /// A nested `T?` or `Result<T, E>` box (see [`tagged_box`]): `Ok(Some(x))`, `Some(Ok(x))`.
    Tagged(Ty),
}

/// A payload a native enum box holds in one slot and its scanner releases: a scalar, a `str`,
/// a list of values or strings, or a native record (`Shape.Circle(In)`).
pub(super) fn boxed_payload(meta: &ProgramMeta<'_>, ty: &Ty) -> bool {
    leaf_payload(ty)
        || list_field(ty).is_some()
        || managed_field(ty)
        || native_tuple(meta, ty)
        || optional_record(meta, ty).is_some()
        || matches!(ty, Ty::Named { args, .. } if args.is_empty())
            && meta
                .struct_def(ty)
                .is_some_and(|s| native_record(meta, s, 0))
        // A leaf enum payload (P12): `Wrap.One(Msg.Set(4))`, `Node<Msg>.Button("go", m)`, also
        // of a generic enum (`Wrap.One(Node<Msg>)`), or a list of another leaf enum or record.
        || enum_field(meta, ty)
        // An optional or `Result` payload in its own box: `Ev.Key(i64?)`, `Job.Done(Result<..>)`.
        || tagged_box(meta, ty)
        || matches!(ty, Ty::List(elem) if list_field(elem).is_some()
            || enum_field(meta, elem) || tuple_record(meta, elem).is_some())
}

thread_local! {
    /// The enums [`leaf_enum`] is classifying, so a self-referential payload ends the search.
    static LEAF_ENUM_STACK: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The enum instances [`leaf_enum_instance`] is classifying (`Node<Msg>`).
    static LEAF_INSTANCE_STACK: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The optional and `Result` types [`tagged_box`] is classifying.
    static TAGGED_BOX_STACK: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A payload a native enum box holds in one slot: a scalar or a `str`.
pub(super) fn leaf_payload(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::I64 | Ty::U64 | Ty::F64 | Ty::F32 | Ty::Bool | Ty::Unit | Ty::Str
    ) || narrow_int(ty)
}

/// Whether `ty` is one of the type parameters of `def` (`T` in `Maybe<T>`).
pub(super) fn enum_type_param(def: &avocet_hir::HirEnum, ty: &Ty) -> bool {
    matches!(ty, Ty::Named { name, args } if args.is_empty() && def.generic_params.contains(name))
}

/// An enum whose variants are unit, tuple or struct variants of scalars, `str` and its own
/// type parameters. A struct variant's box stores its fields in declaration order, as a tuple
/// variant stores its elements. A generic one is native only in instances that bind each parameter to a
/// scalar or `str` (see [`leaf_enum_instance`]).
pub(super) fn leaf_enum<'a>(meta: &ProgramMeta<'a>, name: &str) -> Option<&'a avocet_hir::HirEnum> {
    let def = meta.enums.get(*meta.enum_by_name.get(name)?)?;
    // An enum that holds itself (`E.A(E)`) is not a leaf: its box is released recursively.
    if LEAF_ENUM_STACK.with(|stack| stack.borrow().iter().any(|n| n == name)) {
        return None;
    }
    LEAF_ENUM_STACK.with(|stack| stack.borrow_mut().push(name.to_string()));
    let leaf = def.variants.iter().all(|v| match &v.kind {
        avocet_hir::HirEnumVariantKind::Unit => true,
        avocet_hir::HirEnumVariantKind::Tuple(tys) => tys.iter().all(|t| {
            boxed_payload(meta, t)
                || enum_type_param(def, t)
                || self_list(def, t)
                || generic_enum_payload(meta, def, t)
                || mentions_type_param(def, t)
        }),
        avocet_hir::HirEnumVariantKind::Struct(fields) => fields.iter().all(|f| {
            boxed_payload(meta, &f.ty)
                || enum_type_param(def, &f.ty)
                || self_list(def, &f.ty)
                || generic_enum_payload(meta, def, &f.ty)
                || mentions_type_param(def, &f.ty)
        }),
    });
    LEAF_ENUM_STACK.with(|stack| stack.borrow_mut().pop());
    leaf.then_some(def)
}

/// A payload built from the enum's own type parameters, such as `Tabs([Msg])` or `Pick(Msg?)`
/// in `enum Node<Msg>`. The definition cannot classify it; each instance checks the
/// substituted type (`[Ev]`, `Ev?`) in [`leaf_enum_instance`], as it does a bare `Msg`.
fn mentions_type_param(def: &avocet_hir::HirEnum, ty: &Ty) -> bool {
    match ty {
        Ty::Named { args, .. } => {
            enum_type_param(def, ty) || args.iter().any(|arg| mentions_type_param(def, arg))
        }
        Ty::List(elem) | Ty::Optional(elem) => mentions_type_param(def, elem),
        Ty::Tuple(elems) => elems.iter().any(|elem| mentions_type_param(def, elem)),
        Ty::Result { ok, err } => mentions_type_param(def, ok) || mentions_type_param(def, err),
        Ty::Map { key, value } => mentions_type_param(def, key) || mentions_type_param(def, value),
        Ty::Fn { params, ret } => {
            params.iter().any(|p| mentions_type_param(def, p)) || mentions_type_param(def, ret)
        }
        _ => false,
    }
}

/// A payload of another leaf enum applied to this enum's parameters: `Node<A>` in
/// `enum Pair<A>`. Each instance checks the substituted type (see [`leaf_enum_instance`]).
fn generic_enum_payload(meta: &ProgramMeta<'_>, def: &avocet_hir::HirEnum, ty: &Ty) -> bool {
    matches!(ty, Ty::Named { name, args } if !args.is_empty()
        && meta.struct_def(ty).is_none()
        && args.iter().all(|arg| enum_type_param(def, arg) || boxed_payload(meta, arg))
        && leaf_enum(meta, name).is_some())
}

/// A payload holding a list of the enum itself: `Row([Node<M>])` in `enum Node<M>`. Its list
/// is released with the enum's own sizer and scanner (see [`Payload::EnumList`]).
pub(super) fn self_list(def: &avocet_hir::HirEnum, ty: &Ty) -> bool {
    matches!(ty, Ty::List(elem) if matches!(elem.as_ref(), Ty::Named { name, args }
        if *name == def.name
            && args.len() == def.generic_params.len()
            && args.iter().zip(&def.generic_params).all(|(arg, param)| enum_type_param(def, arg) && arg.named_type_name() == Some(param.as_str()))))
}

/// The payload types of each variant of the enum type `ty` (`Maybe<str>`: `[str]` and `[]`),
/// with its type arguments substituted, if every payload is a scalar or a `str`.
/// The tag and fields of the struct variant `Enum.Variant` of a leaf enum (see [`leaf_enum`]).
pub(super) fn struct_variant<'a>(
    meta: &ProgramMeta<'a>,
    type_name: &str,
) -> Option<(
    i64,
    &'a avocet_hir::HirEnum,
    &'a [avocet_hir::HirStructField],
)> {
    let (enum_name, variant) = type_name.rsplit_once('.')?;
    let def = leaf_enum(meta, enum_name)?;
    def.variants
        .iter()
        .enumerate()
        .find_map(|(tag, v)| match &v.kind {
            avocet_hir::HirEnumVariantKind::Struct(fields) if v.name == variant => {
                Some((tag as i64, def, fields.as_slice()))
            }
            _ => None,
        })
}

pub(super) fn leaf_enum_instance(meta: &ProgramMeta<'_>, ty: &Ty) -> Option<Vec<Vec<Ty>>> {
    let Ty::Named { name, args } = ty else {
        return None;
    };
    let def = leaf_enum(meta, name)?;
    if args.len() != def.generic_params.len() {
        return None;
    }
    // An instance that holds a list of another instance holding it back is not a leaf.
    let key = ty.to_string();
    if LEAF_INSTANCE_STACK.with(|stack| stack.borrow().contains(&key)) {
        return None;
    }
    LEAF_INSTANCE_STACK.with(|stack| stack.borrow_mut().push(key));
    let self_list = |t: &Ty| matches!(t, Ty::List(elem) if **elem == *ty);
    let subst: HashMap<String, Ty> = def
        .generic_params
        .iter()
        .cloned()
        .zip(args.iter().cloned())
        .collect();
    let variants = def
        .variants
        .iter()
        .map(|v| match &v.kind {
            avocet_hir::HirEnumVariantKind::Tuple(tys) => {
                let tys: Vec<Ty> = tys.iter().map(|t| t.substitute(&subst)).collect();
                tys.iter()
                    .all(|t| self_list(t) || boxed_payload(meta, t))
                    .then_some(tys)
            }
            avocet_hir::HirEnumVariantKind::Struct(fields) => {
                let tys: Vec<Ty> = fields.iter().map(|f| f.ty.substitute(&subst)).collect();
                tys.iter()
                    .all(|t| self_list(t) || boxed_payload(meta, t))
                    .then_some(tys)
            }
            avocet_hir::HirEnumVariantKind::Unit => Some(Vec::new()),
        })
        .collect();
    LEAF_INSTANCE_STACK.with(|stack| stack.borrow_mut().pop());
    variants
}

pub(super) fn payload_kind(meta: &ProgramMeta<'_>, ty: &Ty) -> Option<Payload> {
    if let Some(symbol) = super::jit_values::drop_symbol(ty) {
        return Some(Payload::Managed(symbol));
    }
    if let Some(strings) = list_field(ty) {
        return Some(Payload::List(strings));
    }
    match ty {
        Ty::I64 | Ty::U64 | Ty::F64 | Ty::F32 | Ty::Bool | Ty::Unit => Some(Payload::Scalar),
        // One word Perceus does not count. The other `plain_word`s stay out: an `Id<T>` takes two
        // words, and FFI and task handles are capabilities a box would let escape their scope.
        ty if time_value(ty) => Some(Payload::Scalar),
        other if narrow_int(other) => Some(Payload::Scalar),
        Ty::Str => Some(Payload::Str),
        Ty::Optional(inner) if **inner == Ty::Str => {
            Some(Payload::Managed("avocet_optional_str_drop"))
        }
        Ty::Optional(inner) if tuple_record(meta, inner).is_some() => {
            Some(Payload::OptionalRecord(target_type_name(inner)))
        }
        Ty::Tuple(elems) if native_tuple(meta, ty) => Some(Payload::Tuple(elems.clone())),
        Ty::Optional(_) | Ty::Result { .. } if tagged_box(meta, ty) => {
            Some(Payload::Tagged(ty.clone()))
        }
        Ty::List(elem) => match elem.as_ref() {
            elem if let Some(strings) = list_field(elem) => Some(Payload::ListLists(strings)),
            Ty::Named { .. } if meta.struct_def(elem).is_none() => {
                leaf_enum_instance(meta, elem).map(|_| Payload::EnumList(elem.as_ref().clone()))
            }
            elem if tuple_record(meta, elem).is_some() => {
                Some(Payload::RecordList(target_type_name(elem)))
            }
            _ => None,
        },
        Ty::Named { name, args }
            if args.is_empty()
                && meta
                    .struct_def(ty)
                    .is_some_and(|s| native_record(meta, s, 0)) =>
        {
            Some(Payload::Record(name.clone()))
        }
        Ty::Named { .. } if meta.struct_def(ty).is_none() => {
            leaf_enum_instance(meta, ty).map(|_| Payload::Enum(ty.clone()))
        }
        _ => None,
    }
}

fn tagged_box_payload_kind(meta: &ProgramMeta<'_>, ty: &Ty) -> Option<Payload> {
    // Two-word trivial arena handles (`Id<T>`, niche `Id<T>?`) are stored inline inside
    // 24-byte `Optional`/`Result` boxes (RFC-0025 §2; enum payloads remain 1-word).
    if ty.named_type_name() == Some("std.arena.Id")
        || matches!(ty, Ty::Optional(inner) if inner.named_type_name() == Some("std.arena.Id"))
    {
        return Some(Payload::Scalar);
    }
    payload_kind(meta, ty)
}

/// Tags and payloads of a tagged box type the native path supports: `T?` (`none` is null,
/// `Some` is tag 1), `Result<T, E>` (`Ok` tag 0, `Err` tag 1) and leaf enums (tag = variant
/// index). An optional record keeps its own iterative release path, so it is not listed here.
pub(super) fn tagged_variants(meta: &ProgramMeta<'_>, ty: &Ty) -> Option<Vec<(i64, Vec<Payload>)>> {
    match ty {
        Ty::Optional(_) if super::jit_ffi::is_niche_optional(ty) => None,
        Ty::Optional(inner) => match tagged_box_payload_kind(meta, inner)? {
            Payload::Record(_) => None,
            kind => Some(vec![(1, vec![kind])]),
        },
        Ty::Result { ok, err } => Some(vec![
            (0, vec![tagged_box_payload_kind(meta, ok)?]),
            (1, vec![tagged_box_payload_kind(meta, err)?]),
        ]),
        Ty::Named { .. } if meta.struct_def(ty).is_none() => {
            let variants = leaf_enum_instance(meta, ty)?
                .into_iter()
                .enumerate()
                .map(|(tag, tys)| {
                    let payloads = tys
                        .iter()
                        .map(|t| payload_kind(meta, t))
                        .collect::<Option<Vec<_>>>()?;
                    Some((tag as i64, payloads))
                })
                .collect::<Option<Vec<_>>>()?;
            Some(variants)
        }
        _ => None,
    }
}

/// Byte size of the tagged box `value`, as allocated: `Some`/`Ok`/`Err` have a fixed box size
/// (`16` for 1-word payloads, `24` for 2-word payloads), while an enum variant allocates one
/// slot per payload (`avocet_tagged_alloc`). `value` must be non-null when `fixed_size` is
/// `None` and the variants differ in size.
pub(super) fn emit_tagged_size(
    builder: &mut FunctionBuilder<'_>,
    variants: &[(i64, Vec<Payload>)],
    fixed_size: Option<i64>,
    value: Value,
) -> Value {
    let size_of = |payloads: &[Payload]| ((1 + payloads.len()) * 8) as i64;
    if let Some(size) = fixed_size {
        return builder.ins().iconst(types::I64, size);
    }
    let first = variants.first().map_or(8, |(_, p)| size_of(p));
    if variants.iter().all(|(_, p)| size_of(p) == first) {
        return builder.ins().iconst(types::I64, first);
    }
    let tag = builder.ins().load(types::I64, MemFlags::new(), value, 0);
    let mut size = builder.ins().iconst(types::I64, first);
    for (variant_tag, payloads) in &variants[1..] {
        let is_variant = builder.ins().icmp_imm(IntCC::Equal, tag, *variant_tag);
        let variant_size = builder.ins().iconst(types::I64, size_of(payloads));
        size = builder.ins().select(is_variant, variant_size, size);
    }
    size
}

/// A boxed value a closure captures and releases through a compiled function (see
/// [`compile_value_release`]): a native record, tuple, leaf enum, `T?` or `Result<T, E>` box,
/// or a list of them.
pub(super) fn released_capture(meta: &ProgramMeta<'_>, ty: &Ty) -> bool {
    let boxed = |ty: &Ty| {
        native_tuple(meta, ty)
            || !super::jit_ffi::is_niche_optional(ty) && tagged_variants(meta, ty).is_some()
            || optional_record(meta, ty).is_some()
            || matches!(ty, Ty::Named { args, .. } if args.is_empty())
                && meta
                    .struct_def(ty)
                    .is_some_and(|s| native_record(meta, s, 0))
    };
    match ty {
        Ty::List(elem) => boxed(elem),
        _ => boxed(ty),
    }
}

/// Compiles `fn(value)`, which releases one reference to `value` of the
/// [`released_capture`] type `ty` as a `drop` of it would.
pub(super) fn compile_value_release<M: Module>(
    module: &mut M,
    rt: &RtFuncs,
    meta: &ProgramMeta<'_>,
    ty: &Ty,
    ptr_ty: Type,
) -> Result<FuncId, String> {
    // The box size, `None` for an enum measured per value, and its child scanner.
    let layout = |module: &mut M, ty: &Ty| -> Result<(Option<i64>, Option<FuncId>), String> {
        if let Ty::Tuple(tys) = ty {
            let scan = if tuple_needs_scanner(tys) {
                Some(compile_tuple_scanner(module, rt, meta, tys, ptr_ty)?)
            } else {
                None
            };
            let size = avocet_hir::ValueLayouts::new(meta.structs)
                .record_layout(ty)
                .map_or(tys.len() * 8, |layout| layout.size);
            return Ok((Some(size as i64), scan));
        }
        if tagged_variants(meta, ty).is_some() {
            let scan = compile_tagged_scanner(module, rt, meta, ty, ptr_ty)?;
            let size = tagged_box_size(meta, ty);
            return Ok((size, scan));
        }
        if let Some(def) = optional_record(meta, ty) {
            let scan = compile_record_scanners(module, rt, meta, def, ptr_ty)?.1;
            return Ok((Some(16), Some(scan)));
        }
        let def = meta
            .struct_def(ty)
            .ok_or_else(|| format!("unsupported captured value {ty}"))?;
        let scan = if def.fields.iter().any(|f| avocet_mir::needs_rc(&f.ty)) {
            Some(compile_record_scanners(module, rt, meta, def, ptr_ty)?.0)
        } else {
            None
        };
        Ok((Some(meta.struct_payload_size(&def.name) as i64), scan))
    };
    let (elem, (size, scan)) = match ty {
        Ty::List(elem) => (Some(elem.as_ref()), layout(module, elem)?),
        _ => (None, layout(module, ty)?),
    };
    let sizer = match (elem, size) {
        (Some(elem), None) => Some(compile_tagged_sizer(module, meta, elem, ptr_ty)?),
        _ => None,
    };
    let variants = tagged_variants(meta, ty);

    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(ptr_ty));
    let id = module
        .declare_anonymous_function(&sig)
        .map_err(|e| e.to_string())?;
    let mut ctx = module.make_context();
    ctx.func.signature = sig;
    let scan = scan.map(|id| module.declare_func_in_func(id, &mut ctx.func));
    let sizer = sizer.map(|id| module.declare_func_in_func(id, &mut ctx.func));
    let list_drop_boxed = module.declare_func_in_func(rt.list_drop_boxed, &mut ctx.func);
    let list_drop_sized = avocet_rt::core_fn_index("avocet_list_drop_sized")
        .map(|index| module.declare_func_in_func(rt.core[index], &mut ctx.func))
        .ok_or("runtime symbol 'avocet_list_drop_sized' is not in CORE_FNS")?;
    let drop = module.declare_func_in_func(rt.drop, &mut ctx.func);
    let drop_deferred = module.declare_func_in_func(rt.drop_deferred, &mut ctx.func);
    let mut builder_ctx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut ctx.func, &mut builder_ctx);
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    let value = builder.block_params(entry)[0];
    let scan_addr = |builder: &mut FunctionBuilder<'_>| match scan {
        Some(scan) => builder.ins().func_addr(ptr_ty, scan),
        None => builder.ins().iconst(ptr_ty, 0),
    };
    if elem.is_some() {
        let scan = scan_addr(&mut builder);
        match (sizer, size) {
            (Some(sizer), _) => {
                let sizer = builder.ins().func_addr(ptr_ty, sizer);
                builder.ins().call(list_drop_sized, &[value, sizer, scan]);
            }
            (None, size) => {
                let size = builder.ins().iconst(types::I64, size.unwrap_or(16));
                builder.ins().call(list_drop_boxed, &[value, size, scan]);
            }
        }
    } else {
        let size = match (size, &variants) {
            (Some(size), _) => builder.ins().iconst(types::I64, size),
            (None, Some(variants)) => emit_tagged_size(&mut builder, variants, None, value),
            (None, None) => return Err(format!("unsized captured value {ty}")),
        };
        let align = builder.ins().iconst(types::I64, 8);
        if scan.is_some() {
            let scan = scan_addr(&mut builder);
            builder
                .ins()
                .call(drop_deferred, &[value, size, align, scan]);
        } else {
            builder.ins().call(drop, &[value, size, align]);
        }
    }
    builder.ins().return_(&[]);
    builder.seal_all_blocks();
    builder.finalize();
    module
        .define_function(id, &mut ctx)
        .map_err(|e| e.to_string())?;
    Ok(id)
}

/// Compiles `fn(box) -> size` for the boxes of the leaf enum `ty`, whose sizes differ by
/// variant: `avocet_list_drop_sized` measures each element of a `[ty]` with it.
pub(super) fn compile_tagged_sizer<M: Module>(
    module: &mut M,
    meta: &ProgramMeta<'_>,
    ty: &Ty,
    ptr_ty: Type,
) -> Result<FuncId, String> {
    let variants =
        tagged_variants(meta, ty).ok_or_else(|| format!("unsupported tagged type {ty}"))?;
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(ptr_ty));
    sig.returns.push(AbiParam::new(types::I64));
    let id = module
        .declare_anonymous_function(&sig)
        .map_err(|e| e.to_string())?;
    let mut ctx = module.make_context();
    ctx.func.signature = sig;
    let mut builder_ctx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut ctx.func, &mut builder_ctx);
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    let value = builder.block_params(entry)[0];
    let size = emit_tagged_size(&mut builder, &variants, None, value);
    builder.ins().return_(&[size]);
    builder.seal_all_blocks();
    builder.finalize();
    module
        .define_function(id, &mut ctx)
        .map_err(|e| e.to_string())?;
    Ok(id)
}

/// Compiles the child scanner that releases the heap payloads of a tagged box of type `ty`
/// when the box itself is freed, or returns `None` if no variant stores a heap payload.
pub(super) fn compile_tagged_scanner<M: Module>(
    module: &mut M,
    rt: &RtFuncs,
    meta: &ProgramMeta<'_>,
    ty: &Ty,
    ptr_ty: Type,
) -> Result<Option<FuncId>, String> {
    let variants =
        tagged_variants(meta, ty).ok_or_else(|| format!("unsupported tagged type {ty}"))?;
    if variants
        .iter()
        .all(|(_, payloads)| payloads.iter().all(|p| *p == Payload::Scalar))
    {
        return Ok(None);
    }
    // Scanners for record and enum payloads are compiled first, so this one can refer to them.
    // Their references are declared in key order (DESIGN-CG-007).
    let mut child_scanners: BTreeMap<String, Option<FuncId>> = BTreeMap::new();
    let mut tuple_scanners: HashMap<Vec<Ty>, Option<FuncId>> = HashMap::new();
    enum EnumListScan {
        This,
        Child(FuncId),
        None,
    }
    let mut enum_lists: BTreeMap<String, (FuncId, EnumListScan)> = BTreeMap::new();
    for payload in variants.iter().flat_map(|(_, p)| p) {
        match payload {
            Payload::Record(name) | Payload::RecordList(name)
                if !child_scanners.contains_key(name) =>
            {
                let def = &meta.structs[meta.struct_by_name[name]];
                let scanner = if def.fields.iter().any(|f| avocet_mir::needs_rc(&f.ty)) {
                    Some(compile_record_scanners(module, rt, meta, def, ptr_ty)?.0)
                } else {
                    None
                };
                child_scanners.insert(name.clone(), scanner);
            }
            Payload::OptionalRecord(name) => {
                let key = format!("{name}?");
                if let std::collections::btree_map::Entry::Vacant(entry) = child_scanners.entry(key)
                {
                    let def = &meta.structs[meta.struct_by_name[name]];
                    let scanner = Some(compile_record_scanners(module, rt, meta, def, ptr_ty)?.1);
                    entry.insert(scanner);
                }
            }
            Payload::Enum(enum_ty) | Payload::Tagged(enum_ty)
                if !child_scanners.contains_key(&enum_ty.to_string()) =>
            {
                let scanner = compile_tagged_scanner(module, rt, meta, enum_ty, ptr_ty)?;
                child_scanners.insert(enum_ty.to_string(), scanner);
            }
            Payload::Tuple(elems) if !tuple_scanners.contains_key(elems) => {
                let scanner = if tuple_needs_scanner(elems) {
                    Some(compile_tuple_scanner(module, rt, meta, elems, ptr_ty)?)
                } else {
                    None
                };
                tuple_scanners.insert(elems.clone(), scanner);
            }
            Payload::EnumList(elem) if !enum_lists.contains_key(&elem.to_string()) => {
                let sizer = compile_tagged_sizer(module, meta, elem, ptr_ty)?;
                // A list of the enum itself uses this scanner, declared below.
                let scanner = if elem == ty {
                    EnumListScan::This
                } else {
                    match compile_tagged_scanner(module, rt, meta, elem, ptr_ty)? {
                        Some(id) => EnumListScan::Child(id),
                        None => EnumListScan::None,
                    }
                };
                enum_lists.insert(elem.to_string(), (sizer, scanner));
            }
            _ => {}
        }
    }

    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(ptr_ty));
    let id = module
        .declare_anonymous_function(&sig)
        .map_err(|e| e.to_string())?;
    let mut ctx = module.make_context();
    ctx.func.signature = sig;
    let drop_str = module.declare_func_in_func(rt.str_drop, &mut ctx.func);
    let drop_list = module.declare_func_in_func(rt.list_drop, &mut ctx.func);
    let drop_str_list = module.declare_func_in_func(rt.list_drop_str, &mut ctx.func);
    let drop_list_lists = module.declare_func_in_func(rt.list_drop_lists, &mut ctx.func);
    let list_drop_boxed = module.declare_func_in_func(rt.list_drop_boxed, &mut ctx.func);
    let enqueue = module.declare_func_in_func(rt.enqueue_deferred_child, &mut ctx.func);
    let mut scanner_refs = HashMap::new();
    let mut managed_refs = HashMap::new();
    for (_, payloads) in &variants {
        for payload in payloads {
            if let Payload::Managed(symbol) = payload {
                let index = avocet_rt::core_fn_index(symbol).expect("managed value drop ABI");
                managed_refs.insert(
                    *symbol,
                    module.declare_func_in_func(rt.core[index], &mut ctx.func),
                );
            }
        }
    }
    for (name, scanner) in &child_scanners {
        let scanner = scanner.map(|id| module.declare_func_in_func(id, &mut ctx.func));
        scanner_refs.insert(name.clone(), scanner);
    }
    let list_drop_sized = if enum_lists.is_empty() {
        None
    } else {
        let index =
            avocet_rt::core_fn_index("avocet_list_drop_sized").expect("sized list drop ABI");
        Some(module.declare_func_in_func(rt.core[index], &mut ctx.func))
    };
    let enum_list_refs: HashMap<
        String,
        (
            cranelift_codegen::ir::FuncRef,
            Option<cranelift_codegen::ir::FuncRef>,
        ),
    > = enum_lists
        .into_iter()
        .map(|(key, (sizer, scan))| {
            let scan = match scan {
                EnumListScan::This => Some(id),
                EnumListScan::Child(child) => Some(child),
                EnumListScan::None => None,
            };
            (
                key,
                (
                    module.declare_func_in_func(sizer, &mut ctx.func),
                    scan.map(|scan| module.declare_func_in_func(scan, &mut ctx.func)),
                ),
            )
        })
        .collect();
    let mut tuple_scanners: Vec<_> = tuple_scanners.into_iter().collect();
    tuple_scanners.sort_by_cached_key(|(elems, _)| format!("{elems:?}"));
    let tuple_refs: HashMap<_, _> = tuple_scanners
        .into_iter()
        .map(|(elems, scanner)| {
            (
                elems,
                scanner.map(|id| module.declare_func_in_func(id, &mut ctx.func)),
            )
        })
        .collect();
    let mut builder_ctx = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut ctx.func, &mut builder_ctx);
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    let payload = builder.block_params(entry)[0];
    let tag = builder.ins().load(types::I64, MemFlags::new(), payload, 0);
    let done = builder.create_block();
    for (variant_tag, payloads) in &variants {
        if payloads.iter().all(|p| *p == Payload::Scalar) {
            continue;
        }
        let body = builder.create_block();
        let next = builder.create_block();
        let is_variant = builder.ins().icmp_imm(IntCC::Equal, tag, *variant_tag);
        builder.ins().brif(is_variant, body, &[], next, &[]);
        builder.switch_to_block(body);
        for (slot, kind) in payloads.iter().enumerate() {
            let offset = ((1 + slot) * 8) as i32;
            let (name, size) = match kind {
                Payload::Scalar => continue,
                Payload::Managed(symbol) => {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    builder.ins().call(managed_refs[symbol], &[child]);
                    continue;
                }
                Payload::Str => {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    builder.ins().call(drop_str, &[child]);
                    continue;
                }
                Payload::List(strings) => {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let drop = if *strings { drop_str_list } else { drop_list };
                    builder.ins().call(drop, &[child]);
                    continue;
                }
                Payload::ListLists(strings) => {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let strings = builder.ins().iconst(types::I8, i64::from(*strings));
                    builder.ins().call(drop_list_lists, &[child, strings]);
                    continue;
                }
                Payload::Tuple(elems) => {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let tuple_ty = Ty::Tuple(elems.clone());
                    let size = avocet_hir::ValueLayouts::new(meta.structs)
                        .record_layout(&tuple_ty)
                        .map_or(elems.len() * 8, |layout| layout.size);
                    let size = builder.ins().iconst(types::I64, size as i64);
                    let align = builder.ins().iconst(types::I64, 8);
                    let scan = match tuple_refs[elems] {
                        Some(scanner) => builder.ins().func_addr(ptr_ty, scanner),
                        None => builder.ins().iconst(ptr_ty, 0),
                    };
                    builder.ins().call(enqueue, &[child, size, align, scan]);
                    continue;
                }
                Payload::EnumList(elem) => {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let (sizer, scan) = enum_list_refs[&elem.to_string()];
                    let sizer = builder.ins().func_addr(ptr_ty, sizer);
                    let scan = match scan {
                        Some(scan) => builder.ins().func_addr(ptr_ty, scan),
                        None => builder.ins().iconst(ptr_ty, 0),
                    };
                    builder
                        .ins()
                        .call(list_drop_sized.unwrap(), &[child, sizer, scan]);
                    continue;
                }
                Payload::RecordList(name) => {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let size = builder
                        .ins()
                        .iconst(types::I64, meta.struct_payload_size(name) as i64);
                    let scan = match scanner_refs[name] {
                        Some(scanner) => builder.ins().func_addr(ptr_ty, scanner),
                        None => builder.ins().iconst(ptr_ty, 0),
                    };
                    builder.ins().call(list_drop_boxed, &[child, size, scan]);
                    continue;
                }
                Payload::Record(name) => (name.clone(), None),
                Payload::Tagged(box_ty) => {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let scan = scanner_refs[&box_ty.to_string()];
                    let size = tagged_box_size(meta, box_ty).unwrap_or(16);
                    enqueue_tagged_box(&mut builder, enqueue, child, size, scan, ptr_ty);
                    continue;
                }
                Payload::OptionalRecord(name) => {
                    let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
                    let size = builder.ins().iconst(types::I64, 16);
                    let align = builder.ins().iconst(types::I64, 8);
                    let scan = builder
                        .ins()
                        .func_addr(ptr_ty, scanner_refs[&format!("{name}?")].unwrap());
                    builder.ins().call(enqueue, &[child, size, align, scan]);
                    continue;
                }
                Payload::Enum(enum_ty) => {
                    let child_variants = tagged_variants(meta, enum_ty)
                        .ok_or_else(|| format!("unsupported enum payload {enum_ty}"))?;
                    (enum_ty.to_string(), Some(child_variants))
                }
            };
            let child = builder.ins().load(ptr_ty, MemFlags::new(), payload, offset);
            let size = match size {
                Some(child_variants) => {
                    emit_tagged_size(&mut builder, &child_variants, None, child)
                }
                None => builder
                    .ins()
                    .iconst(types::I64, meta.struct_payload_size(&name) as i64),
            };
            let align = builder.ins().iconst(types::I64, 8);
            let scan = match scanner_refs[&name] {
                Some(scanner) => builder.ins().func_addr(ptr_ty, scanner),
                None => builder.ins().iconst(ptr_ty, 0),
            };
            builder.ins().call(enqueue, &[child, size, align, scan]);
        }
        builder.ins().jump(done, &[]);
        builder.switch_to_block(next);
    }
    builder.ins().jump(done, &[]);
    builder.switch_to_block(done);
    builder.ins().return_(&[]);
    builder.seal_all_blocks();
    builder.finalize();
    module
        .define_function(id, &mut ctx)
        .map_err(|e| e.to_string())?;
    Ok(Some(id))
}

#[cfg(test)]
mod map_descriptor_cache_tests {
    use super::*;
    use avocet_diag::SourceFile;
    use cranelift_codegen::settings::{self, Configurable};
    use cranelift_object::{ObjectBuilder, ObjectModule};

    #[test]
    fn map_descriptor_cache_reuses_descriptors_and_callbacks_per_concrete_type() {
        let mut flag_builder = settings::builder();
        flag_builder.set("use_colocated_libcalls", "false").unwrap();
        flag_builder.set("is_pic", "false").unwrap();
        let isa_builder = cranelift_native::builder().unwrap();
        let isa = isa_builder
            .finish(settings::Flags::new(flag_builder))
            .unwrap();
        let ptr_ty = isa.pointer_type();
        let obj_builder = ObjectBuilder::new(
            isa,
            "map_descriptor_cache_test",
            cranelift_module::default_libcall_names(),
        )
        .unwrap();
        let mut module = ObjectModule::new(obj_builder);
        let rt = super::super::declare_runtime_funcs(&mut module, true, false, false).unwrap();
        let src = SourceFile::new("cache_test.avo", "struct Item { id: i64, name: str }\n");
        let parsed = avocet_parser::parse(&src);
        assert!(parsed.diagnostics.is_empty());
        let hir = avocet_hir::lower_and_check(&src, &parsed.program);
        assert!(hir.diagnostics.is_empty());
        let owned_imports = std::collections::BTreeSet::new();
        let mut struct_by_name = HashMap::new();
        struct_by_name.insert("Item".into(), 0);
        let meta = ProgramMeta {
            gpu_sites: HashMap::new(),
            structs: &hir.program.structs,
            struct_by_name,
            enums: &hir.program.enums,
            enum_by_name: HashMap::new(),
            methods: HashMap::new(),
            imported_fns: HashMap::new(),
            fn_ids: vec![],
            foreign_fns: Default::default(),
            owned_cfg_fns: HashSet::new(),
            cfg_callees: HashMap::new(),
            owned_params: vec![],
            owned_method_params: HashMap::new(),
            imported_native: HashMap::new(),
            owned_imports: &owned_imports,
        };
        let mut cache = MapDescriptorCache::default();

        // Trivial types allocate one descriptor each and zero callbacks.
        let trivial_types = [
            Ty::Unit,
            Ty::Bool,
            Ty::F32,
            Ty::I64,
            Ty::Named {
                name: "std.arena.Id".into(),
                args: vec![Ty::Named {
                    name: "Item".into(),
                    args: vec![],
                }],
            },
        ];
        for ty in &trivial_types {
            let (first, _) = cache
                .get_or_define(&mut module, &rt, &meta, ty, ptr_ty)
                .unwrap();
            let (second, _) = cache
                .get_or_define(&mut module, &rt, &meta, ty, ptr_ty)
                .unwrap();
            assert_eq!(first, second, "descriptor should be reused for {ty}");
        }
        assert_eq!(cache.descriptor_count(), trivial_types.len());
        assert_eq!(cache.callback_count(), 0);

        // Managed types share one clone callback and compile one drop callback per concrete type.
        let item_ty = Ty::Named {
            name: "Item".into(),
            args: vec![],
        };
        let managed_types = [
            Ty::Str,
            Ty::Optional(Box::new(item_ty.clone())),
            Ty::Map {
                key: Box::new(Ty::I64),
                value: Box::new(Ty::Str),
            },
        ];
        for ty in &managed_types {
            let (first, _) = cache
                .get_or_define(&mut module, &rt, &meta, ty, ptr_ty)
                .unwrap();
            for _ in 0..3 {
                let (again, _) = cache
                    .get_or_define(&mut module, &rt, &meta, ty, ptr_ty)
                    .unwrap();
                assert_eq!(first, again, "managed descriptor should be reused for {ty}");
            }
        }
        assert_eq!(
            cache.descriptor_count(),
            trivial_types.len() + managed_types.len()
        );
        // 1 shared pointer-clone callback + 1 drop callback per distinct managed type.
        assert_eq!(cache.callback_count(), 1 + managed_types.len());
    }
}
